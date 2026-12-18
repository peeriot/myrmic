//! End-to-end tests for the central message dispatcher.
//!
//! Two in-process sessions are wired together over in-memory [`PipeLink`]s (no router, no
//! hardware), mirroring the `ping_pong` example. The tests exercise the dispatcher through the real
//! publish/subscribe/query paths: per-subscriber isolation, wildcard matching with `receive_keyed`,
//! overlapping subscriptions, queryable/get routing, and pool exhaustion.
//!
//! Run with: `cargo nextest run -p zenoh-nano` or
//! `cargo test -p zenoh-nano --test dispatch_test`.

use core::time::Duration as StdDuration;

use embassy_futures::block_on;
use embassy_futures::join::join;
use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Timer, with_timeout};
use zenoh_protocol::core::ZenohIdProto;
use zenoh_protocol::network::{DeclareBody, NetworkBody, NetworkMessage};

use zenoh_nano::dispatch::{Dispatch, SubscriberPool};
use zenoh_nano::link::{PipeLink, PipeLinkReceive, PipeLinkSend, PipeRead, PipeWrite};
use zenoh_nano::network::Network;
use zenoh_nano::ops::get::{Get, GetResult};
use zenoh_nano::ops::publish::Publisher;
use zenoh_nano::ops::queryable::Queryable;
use zenoh_nano::ops::subscribe::Subscriber;
use zenoh_nano::rng::{RandomSource, RngCore};
use zenoh_nano::session::{Session, SessionError, SessionResources};

struct TestRng;

impl RngCore for TestRng {
    fn next_u32(&mut self) -> u32 {
        rand::rng().next_u32()
    }
    fn next_u64(&mut self) -> u64 {
        rand::rng().next_u64()
    }
    fn fill_bytes(&mut self, dst: &mut [u8]) {
        rand::rng().fill_bytes(dst);
    }
}

fn bytes(buf: &zenoh_nano::buffers::ZBuf) -> Vec<u8> {
    buf.to_zslice().as_slice().to_vec()
}

/// Runs `test`, a test with no session runner, and fails it rather than hang if it sends more
/// outgoing messages than their queue holds
fn block_on_without_runner<T>(test: impl Future<Output = T>) -> T {
    block_on(with_timeout(NO_RUNNER_PATIENCE, test))
        .expect("the test waits for room in the queue of outgoing messages, which nothing drains")
}

/// The kind and the key of the consumer that `redeclare` declares
fn declared(redeclare: &NetworkMessage) -> (&'static str, String) {
    let NetworkBody::Declare(declare) = &redeclare.body else {
        panic!("not a declaration: {redeclare:?}");
    };

    match &declare.body {
        DeclareBody::DeclareSubscriber(subscriber) => {
            ("subscriber", subscriber.wire_expr.suffix.to_string())
        }
        DeclareBody::DeclareQueryable(queryable) => {
            ("queryable", queryable.wire_expr.suffix.to_string())
        }
        other => panic!("not the declaration of a consumer: {other:?}"),
    }
}

/// The kinds and the keys of the consumers re-declared on `pool`, sorted
fn redeclared(pool: &SubscriberPool) -> Vec<(&'static str, String)> {
    let mut redeclares = Vec::new();
    pool.collect_redeclares(&mut redeclares);
    let mut consumers: Vec<_> = redeclares.iter().map(declared).collect();
    consumers.sort();

    consumers
}

/// `RandomSource` is a process-wide singleton that panics on double-init, so tests that build a
/// transport must not create one concurrently. Serialize them (nextest already isolates by process;
/// this also makes `cargo test`'s threaded runner safe). Held until the caller's `RandomSource` is
/// dropped.
fn rng_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Exhaustively exercise the dispatcher end-to-end over a pipe-connected session pair.
///
/// Everything runs inside a single `block_on` so the global `RandomSource` is created and dropped
/// exactly once (it is a process-wide singleton).
#[test]
fn dispatcher_end_to_end() {
    let _ = env_logger::builder().is_test(true).try_init();
    let _rng_guard = rng_guard();

    let mut rng_impl = TestRng;
    let rng = RandomSource::new(&mut rng_impl);

    // A publishes / answers queries; B subscribes / queries.
    let res_a: SessionResources = SessionResources::new();
    let res_b: SessionResources = SessionResources::new();
    let pool_a: SubscriberPool = SubscriberPool::new();
    let pool_b: SubscriberPool = SubscriberPool::new();

    let mut pipe1: PipeLink = PipeLink::new();
    let mut pipe2: PipeLink = PipeLink::new();
    let (pipe1_read, pipe1_write) = pipe1.split();
    let (pipe2_read, pipe2_write) = pipe2.split();

    block_on(async {
        let connect = Network::connect(
            PipeLinkReceive::new(PipeRead::new(pipe1_read), 100),
            PipeLinkSend::new(PipeWrite::new(pipe2_write), 100),
            Duration::from_secs(30),
            rng.clone(),
            ZenohIdProto::rand(),
        );
        let accept = Network::accept(
            PipeLinkReceive::new(PipeRead::new(pipe2_read), 100),
            PipeLinkSend::new(PipeWrite::new(pipe1_write), 100),
            Duration::from_secs(30),
            rng,
            ZenohIdProto::rand(),
        );
        let (net_a, net_b) = join(connect, accept).await;
        let net_a = net_a.unwrap();
        let net_b = net_b.unwrap();

        let (sess_a, mut run_a) = Session::new(&res_a, &pool_a);
        let (sess_b, mut run_b) = Session::new(&res_b, &pool_b);

        // Keep both session transports pumping for the duration of the test logic.
        let run_a_f = async { run_a.run(net_a).await.expect("session runner A failed") };
        let run_b_f = async { run_b.run(net_b).await.expect("session runner B failed") };
        let runners = join(run_a_f, run_b_f);

        let a_side = async {
            let mut publisher = Publisher::declare(sess_a, "foo/1").await.unwrap();
            let mut queryable = Queryable::declare(sess_a, "q/x").await.unwrap();

            // Give B a moment to register its subscribers before publishing.
            Timer::after(Duration::from_millis(300)).await;
            publisher.publish(vec![1u8, 2, 3].into()).await.unwrap();

            // Answer exactly one query.
            let query = queryable.wait_for_query().await.unwrap();
            queryable
                .reply_to_query(query, Ok(b"pong".to_vec().into()))
                .await
                .unwrap();
        };

        let b_side = async {
            let mut sub_wild = Subscriber::declare(sess_b, "foo/*").await.unwrap();
            let mut sub_exact = Subscriber::declare(sess_b, "foo/1").await.unwrap();
            let mut sub_other = Subscriber::declare(sess_b, "bar").await.unwrap();

            // Wildcard subscription reports the concrete key that fired.
            let (key, payload) = with_timeout(Duration::from_secs(5), sub_wild.receive_keyed())
                .await
                .expect("timed out waiting for wildcard push")
                .unwrap();
            assert_eq!(key, "foo/1");
            assert_eq!(bytes(&payload), vec![1u8, 2, 3]);

            // An overlapping subscription on the same key also receives it.
            let payload = with_timeout(Duration::from_secs(5), sub_exact.receive())
                .await
                .expect("timed out waiting for overlapping push")
                .unwrap();
            assert_eq!(bytes(&payload), vec![1u8, 2, 3]);

            // A non-matching subscription receives nothing (times out).
            assert!(
                with_timeout(Duration::from_millis(500), sub_other.receive())
                    .await
                    .is_err(),
                "non-matching subscriber unexpectedly received a message"
            );

            // Query routing: the get is matched to the queryable and its reply comes back to us.
            let result = Get::new(sess_b, "q/x")
                .timeout(StdDuration::from_secs(5))
                .await
                .unwrap();
            match result {
                GetResult::Ok(payload) => assert_eq!(bytes(&payload), b"pong".to_vec()),
                GetResult::Err(_) => panic!("query returned an error reply"),
                GetResult::Timeout => panic!("query timed out"),
                GetResult::NoReply => panic!("query completed with no reply"),
            }

            // Pool exhaustion: declaring past the pool size yields NoSubscribeCapacity.
            let mut held = Vec::new();
            let mut exhausted = false;
            for _ in 0..64 {
                match Subscriber::declare(sess_b, "spam").await {
                    Ok(sub) => held.push(sub),
                    Err(SessionError::NoDispatcherCapacity) => {
                        exhausted = true;
                        break;
                    }
                    Err(other) => panic!("unexpected error declaring subscriber: {other:?}"),
                }
            }
            assert!(exhausted, "subscriber pool never reported exhaustion");
        };

        // The test logic finishes; the runners loop forever, so select drops them once we're done.
        match select(join(a_side, b_side), runners).await {
            Either::First(((), ())) => {}
            Either::Second(_) => panic!("a session runner exited before the test finished"),
        }
    });
}

/// The re-declaration set the session runner drains on (re)connect is built from the routing table
/// by `collect_redeclares`. Assert it covers every registered subscriber and queryable (and shrinks
/// when a consumer is dropped). No transport is needed, so this is fully deterministic.
#[test]
fn collect_redeclares_covers_registered_consumers() {
    let res: SessionResources = SessionResources::new();
    let pool: SubscriberPool = SubscriberPool::new();

    block_on_without_runner(async {
        let (sess, _runner) = Session::new(&res, &pool);

        let sub_a = Subscriber::declare(sess, "a/*").await.unwrap();
        let _sub_b = Subscriber::declare(sess, "b").await.unwrap();
        let _queryable = Queryable::declare(sess, "q/x").await.unwrap();

        // Two subscribers + one queryable must all be re-declared; the get path is not persistent
        // and never appears here.
        let mut redeclares = Vec::new();
        pool.collect_redeclares(&mut redeclares);
        assert_eq!(redeclares.len(), 3, "expected 2 subscribers + 1 queryable");

        // Dropping a subscriber frees its slot and removes it from the re-declare set.
        drop(sub_a);
        let mut redeclares = Vec::new();
        pool.collect_redeclares(&mut redeclares);
        assert_eq!(redeclares.len(), 2);
    });
}

/// The session runner publishes the re-declares it collected after awaiting, so after each one it
/// checks with `is_declared` whether the consumer is still registered. A consumer that claims the
/// freed slot afterwards is declared with another id, so it does not count. No transport is
/// needed, so this is fully deterministic.
#[test]
fn is_declared_tells_apart_a_consumer_that_took_the_slot_over() {
    let res: SessionResources = SessionResources::new();
    let pool: SubscriberPool = SubscriberPool::new();

    block_on_without_runner(async {
        let (sess, _runner) = Session::new(&res, &pool);

        // With no runner, nothing drains the 5 outgoing messages this test queues
        let subscriber = Subscriber::declare(sess, "a").await.unwrap();
        let queryable = Queryable::declare(sess, "q").await.unwrap();
        let mut old = Vec::new();
        pool.collect_redeclares(&mut old);
        assert!(old.iter().all(|redeclare| pool.is_declared(redeclare)));

        drop(subscriber);
        drop(queryable);
        assert!(!old.iter().any(|redeclare| pool.is_declared(redeclare)));

        // Same key, in the slot the first subscriber freed
        let _subscriber = Subscriber::declare(sess, "a").await.unwrap();
        let mut new = Vec::new();
        pool.collect_redeclares(&mut new);
        assert!(new.iter().all(|redeclare| pool.is_declared(redeclare)));
        assert!(
            !old.iter().any(|redeclare| pool.is_declared(redeclare)),
            "a consumer in a reused slot counts as the one undeclared"
        );
    });
}

/// Undeclaring a subscriber or a queryable frees its dispatcher slot, so that it is not
/// re-declared on a session that opens afterwards. No transport is needed, so this is fully
/// deterministic.
#[test]
fn undeclaring_frees_the_slot_and_the_redeclare() {
    let res: SessionResources = SessionResources::new();
    let pool: SubscriberPool = SubscriberPool::new();

    block_on_without_runner(async {
        let (sess, _runner) = Session::new(&res, &pool);

        // 4 of the 5 outgoing messages the queue holds
        let subscriber = Subscriber::declare(sess, "a/*").await.unwrap();
        let queryable = Queryable::declare(sess, "q/x").await.unwrap();

        subscriber.undeclare(sess).await.unwrap();
        assert_eq!(
            redeclared(&pool),
            [("queryable", "q/x".to_string())],
            "the undeclared subscriber is declared again"
        );

        queryable.undeclare().await;
        assert!(
            redeclared(&pool).is_empty(),
            "the undeclared queryable is declared again"
        );
    });
}

/// Dropping a subscriber or a queryable when the queue of outgoing messages is full neither waits
/// for room nor panics, and still frees its dispatcher slot, so that a session that opens
/// afterwards does not declare it again. Neither does dropping the future of an undeclaration
/// that waits for room. No transport is needed, so this is fully deterministic.
#[test]
fn dropping_with_a_full_outgoing_queue_frees_the_slot() {
    let res: SessionResources = SessionResources::new();
    let pool: SubscriberPool = SubscriberPool::new();

    block_on_without_runner(async {
        let (sess, _runner) = Session::new(&res, &pool);

        // The 5 outgoing messages the queue holds
        let dropped = Subscriber::declare(sess, "a").await.unwrap();
        let _b = Subscriber::declare(sess, "b").await.unwrap();
        let _c = Subscriber::declare(sess, "c").await.unwrap();
        let _d = Subscriber::declare(sess, "d").await.unwrap();
        let queryable = Queryable::declare(sess, "q").await.unwrap();
        let mut old = Vec::new();
        pool.collect_redeclares(&mut old);

        let undeclared = with_timeout(Duration::from_millis(100), queryable.undeclare()).await;
        assert!(
            undeclared.is_err(),
            "the queue of outgoing messages has room for the undeclaration"
        );
        drop(dropped);

        assert_eq!(
            redeclared(&pool),
            [
                ("subscriber", "b".to_string()),
                ("subscriber", "c".to_string()),
                ("subscriber", "d".to_string()),
            ],
            "a consumer dropped with a full queue is declared again"
        );
        let mut still_declared: Vec<_> = old
            .iter()
            .filter(|redeclare| pool.is_declared(redeclare))
            .map(declared)
            .collect();
        still_declared.sort();
        assert_eq!(
            still_declared,
            [
                ("subscriber", "b".to_string()),
                ("subscriber", "c".to_string()),
                ("subscriber", "d".to_string()),
            ],
            "a consumer dropped with a full queue counts as declared"
        );
    });
}

/// Dropping the future of a declaration that waits for room in a full queue of outgoing messages
/// frees the dispatcher slot it claimed, so that a session that opens afterwards does not declare
/// the consumer. No transport is needed, so this is fully deterministic.
#[test]
fn dropping_a_declaration_with_a_full_outgoing_queue_frees_the_slot() {
    let res: SessionResources = SessionResources::new();
    let pool: SubscriberPool = SubscriberPool::new();

    block_on_without_runner(async {
        let (sess, _runner) = Session::new(&res, &pool);

        // The 5 outgoing messages the queue holds
        let _a = Subscriber::declare(sess, "a").await.unwrap();
        let _b = Subscriber::declare(sess, "b").await.unwrap();
        let _c = Subscriber::declare(sess, "c").await.unwrap();
        let _d = Subscriber::declare(sess, "d").await.unwrap();
        let _e = Subscriber::declare(sess, "e").await.unwrap();

        let subscriber = with_timeout(
            Duration::from_millis(100),
            Subscriber::declare(sess, "late/subscriber"),
        )
        .await;
        assert!(
            subscriber.is_err(),
            "the queue has room for the declaration"
        );
        let queryable = with_timeout(
            Duration::from_millis(100),
            Queryable::declare(sess, "late/queryable"),
        )
        .await;
        assert!(queryable.is_err(), "the queue has room for the declaration");

        assert_eq!(
            redeclared(&pool),
            [
                ("subscriber", "a".to_string()),
                ("subscriber", "b".to_string()),
                ("subscriber", "c".to_string()),
                ("subscriber", "d".to_string()),
                ("subscriber", "e".to_string()),
            ],
            "a consumer whose declaration was dropped is declared again"
        );
    });
}

/// Undeclaring a subscriber on a session other than the one it was declared on would free its
/// slot on one dispatcher and queue the undeclaration on the other session, so debug builds
/// reject it. Nothing waits on the outgoing queues, so this cannot hang.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "not declared on")]
fn undeclaring_on_another_session_panics() {
    let res: SessionResources = SessionResources::new();
    let pool: SubscriberPool = SubscriberPool::new();
    let other_res: SessionResources = SessionResources::new();
    let other_pool: SubscriberPool = SubscriberPool::new();

    block_on_without_runner(async {
        let (sess, _runner) = Session::new(&res, &pool);
        let (other_sess, _other_runner) = Session::new(&other_res, &other_pool);

        let subscriber = Subscriber::declare(sess, "a").await.unwrap();
        let _ = subscriber.undeclare(other_sess).await;
    });
}

/// A single-shot `Get` (`.await`) must not hang forever if no response (or a dropped `Final`) ever
/// arrives — it bounds its wait with the configured timeout and returns an empty `Ok`. No responder
/// is registered here, so the get can only complete via the local timeout backstop. No transport is
/// needed (the request is just queued), so this is fully deterministic.
#[test]
fn single_shot_get_times_out_without_a_responder() {
    let res: SessionResources = SessionResources::new();
    let pool: SubscriberPool = SubscriberPool::new();

    block_on_without_runner(async {
        let (sess, _runner) = Session::new(&res, &pool);

        let result = Get::new(sess, "nowhere")
            .timeout(StdDuration::from_millis(200))
            .await
            .unwrap();

        match result {
            // Nothing answers, so the local timeout fires. That is a timeout,
            // not a successful empty payload — conflating the two is what let a
            // dead peer read as "queried fine, found nothing".
            GetResult::Timeout => {}
            GetResult::Ok(_) => panic!("a get with no responder must not report a reply"),
            GetResult::Err(_) => panic!("unexpected error reply for a get with no responder"),
            GetResult::NoReply => panic!("expected a timeout, not a final without a reply"),
        }
    });
}

/// A subscription must survive a transport reconnect: the session runner re-declares every
/// registered consumer at the top of each `run()`. This drives B's session over two independent
/// transports (an original connection and a reconnect) with the subscriber declared *before* the
/// first `run()`, so the re-declare drain is non-empty on both rounds. It guards against the
/// reconnect re-declare deadlock and against losing a slot across sessions.
#[test]
fn subscription_survives_reconnect() {
    let _ = env_logger::builder().is_test(true).try_init();
    let _rng_guard = rng_guard();

    let mut rng_impl = TestRng;
    let rng = RandomSource::new(&mut rng_impl);

    // B is the long-lived side; its resources/pool/runner persist across both connections.
    let res_b: SessionResources = SessionResources::new();
    let pool_b: SubscriberPool = SubscriberPool::new();
    let (sess_b, mut run_b) = Session::new(&res_b, &pool_b);

    block_on(async {
        // Declared before any transport is up, so every run()'s re-declare drain is non-empty.
        let mut sub = Subscriber::declare(sess_b, "foo/*").await.unwrap();

        for round in 0u8..2 {
            // Fresh peer A and fresh pipes each round, as if the router restarted.
            let res_a: SessionResources = SessionResources::new();
            let pool_a: SubscriberPool = SubscriberPool::new();
            let mut pipe1: PipeLink = PipeLink::new();
            let mut pipe2: PipeLink = PipeLink::new();
            let (p1r, p1w) = pipe1.split();
            let (p2r, p2w) = pipe2.split();

            let connect = Network::connect(
                PipeLinkReceive::new(PipeRead::new(p1r), 100),
                PipeLinkSend::new(PipeWrite::new(p2w), 100),
                Duration::from_secs(30),
                rng.clone(),
                ZenohIdProto::rand(),
            );
            let accept = Network::accept(
                PipeLinkReceive::new(PipeRead::new(p2r), 100),
                PipeLinkSend::new(PipeWrite::new(p1w), 100),
                Duration::from_secs(30),
                rng.clone(),
                ZenohIdProto::rand(),
            );
            let (net_a, net_b) = join(connect, accept).await;
            let net_a = net_a.unwrap();
            let net_b = net_b.unwrap();

            let (sess_a, mut run_a) = Session::new(&res_a, &pool_a);

            let round_logic = async {
                let mut publisher = Publisher::declare(sess_a, "foo/1").await.unwrap();
                // Let B's session (re)establish and re-declare before publishing.
                Timer::after(Duration::from_millis(300)).await;
                publisher.publish(vec![round].into()).await.unwrap();

                let payload = with_timeout(Duration::from_secs(5), sub.receive())
                    .await
                    .expect("subscription did not survive reconnect")
                    .unwrap();
                assert_eq!(
                    bytes(&payload),
                    vec![round],
                    "wrong payload in round {round}"
                );
            };

            // Dropping the runner futures at the end of the round releases the &mut borrow on
            // `run_b`, so it can be re-run on the next round (the reconnect).
            match select(round_logic, join(run_a.run(net_a), run_b.run(net_b))).await {
                Either::First(()) => {}
                Either::Second(_) => panic!("a session runner exited early in round {round}"),
            }
        }
    });
}

/// How long a test with no session runner may take
///
/// Nothing drains the queue of outgoing messages without a runner, so it holds the first 5 a test
/// queues, and sending one more waits forever. Each declaration and each undeclaration queues
/// one, so these tests count them against the capacity of the queue.
const NO_RUNNER_PATIENCE: Duration = Duration::from_secs(5);
