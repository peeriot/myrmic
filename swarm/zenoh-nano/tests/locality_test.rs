//! Tests for the delivery of publications and queries to the session that sends them, and for the
//! [`Locality`] settings that restrict it.
//!
//! Two in-process sessions, A and B, are wired together over in-memory
//! [`PipeLink`](zenoh_nano::link::PipeLink)s. A is the session under test; B stands in for the
//! remote side.
//!
//! Run with: `cargo nextest run -p zenoh-nano --test locality_test`.

use core::time::Duration as StdDuration;

use embassy_futures::join::{join, join3};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use futures::StreamExt;

use zenoh_nano::buffers::ZBuf;
use zenoh_nano::dispatch::{DEFAULT_SLOTS, SubscriberPool};
use zenoh_nano::ops::Locality;
use zenoh_nano::ops::get::{Get, GetResult};
use zenoh_nano::ops::publish::Publisher;
use zenoh_nano::ops::queryable::Queryable;
use zenoh_nano::ops::subscribe::Subscriber;

use self::common::{bytes, with_session_pair, with_session_pair_on};

mod common;

#[test]
fn locality_defaults_to_any() {
    assert_eq!(Locality::default(), Locality::Any);
}

#[test]
fn subscriber_receives_publications_of_its_own_session() {
    with_session_pair(async |sess_a, sess_b| {
        let mut local = Subscriber::declare(sess_a, "foo/*").await.unwrap();
        let mut remote = Subscriber::declare(sess_b, "foo/*").await.unwrap();
        settle().await;

        let mut publisher = Publisher::declare(sess_a, "foo/1").await.unwrap();
        publisher.publish(payload(b"hello")).await.unwrap();

        assert_eq!(receive(&mut local).await, Some(b"hello".to_vec()));
        assert_eq!(receive(&mut remote).await, Some(b"hello".to_vec()));
    });
}

#[test]
fn publisher_destination_restricts_delivery() {
    with_session_pair(async |sess_a, sess_b| {
        let mut local = Subscriber::declare(sess_a, "foo").await.unwrap();
        let mut remote = Subscriber::declare(sess_b, "foo").await.unwrap();
        settle().await;

        let mut to_remote =
            Publisher::declare_with_allowed_destination(sess_a, "foo", Locality::Remote)
                .await
                .unwrap();
        to_remote.publish(payload(b"remote")).await.unwrap();

        assert_eq!(receive(&mut remote).await, Some(b"remote".to_vec()));
        assert_eq!(receive(&mut local).await, None);

        let mut to_local =
            Publisher::declare_with_allowed_destination(sess_a, "foo", Locality::SessionLocal)
                .await
                .unwrap();
        to_local.publish(payload(b"local")).await.unwrap();

        assert_eq!(receive(&mut local).await, Some(b"local".to_vec()));
        assert_eq!(receive(&mut remote).await, None);
    });
}

#[test]
fn subscriber_origin_restricts_delivery() {
    with_session_pair(async |sess_a, sess_b| {
        let mut only_remote =
            Subscriber::declare_with_allowed_origin(sess_a, "foo", Locality::Remote)
                .await
                .unwrap();
        let mut only_local =
            Subscriber::declare_with_allowed_origin(sess_a, "foo", Locality::SessionLocal)
                .await
                .unwrap();
        settle().await;

        let mut publisher_a = Publisher::declare(sess_a, "foo").await.unwrap();
        publisher_a.publish(payload(b"from a")).await.unwrap();

        assert_eq!(receive(&mut only_local).await, Some(b"from a".to_vec()));
        assert_eq!(receive(&mut only_remote).await, None);

        let mut publisher_b = Publisher::declare(sess_b, "foo").await.unwrap();
        publisher_b.publish(payload(b"from b")).await.unwrap();

        assert_eq!(receive(&mut only_remote).await, Some(b"from b".to_vec()));
        assert_eq!(receive(&mut only_local).await, None);
    });
}

#[test]
fn get_receives_reply_and_final_of_a_queryable_of_its_own_session() {
    with_session_pair(async |sess_a, _sess_b| {
        let mut queryable = Queryable::declare(sess_a, "q/x").await.unwrap();

        // SessionLocal so the get does not also wait for a final from the network: session B has no
        // matching queryable, so it sends none and the get would only end on its timeout.
        let get = Get::new(sess_a, "q/x")
            .allowed_destination(Locality::SessionLocal)
            .timeout(GET_TIMEOUT);

        let (result, ()) = join(timed(get), serve(&mut queryable, b"local", 1)).await;
        let (result, elapsed) = result;

        assert_eq!(reply(result.unwrap()), Some(b"local".to_vec()));
        assert_ended_before_timeout(elapsed);
    });
}

#[test]
fn get_ends_on_the_final_of_a_local_queryable_without_a_reply() {
    with_session_pair(async |sess_a, _sess_b| {
        let queryable = Queryable::declare(sess_a, "q/x").await.unwrap();

        let get = Get::new(sess_a, "q/x")
            .allowed_destination(Locality::SessionLocal)
            .timeout(GET_TIMEOUT);

        let finish = async {
            let mut queryable = queryable;
            let query = queryable.wait_for_query().await.unwrap();
            queryable.finish_query(query).await.unwrap();
        };
        let ((result, elapsed), ()) = join(timed(get), finish).await;

        assert!(matches!(result.unwrap(), GetResult::NoReply));
        assert_ended_before_timeout(elapsed);
    });
}

#[test]
fn local_get_without_queryables_completes_immediately() {
    with_session_pair(async |sess_a, _sess_b| {
        let get = Get::new(sess_a, "q/x")
            .allowed_destination(Locality::SessionLocal)
            .timeout(GET_TIMEOUT);

        let (result, elapsed) = timed(get).await;

        assert!(matches!(result.unwrap(), GetResult::NoReply));
        assert_ended_before_timeout(elapsed);
    });
}

#[test]
fn get_receives_replies_of_local_and_remote_queryables() {
    with_session_pair(async |sess_a, sess_b| {
        let mut local = Queryable::declare(sess_a, "q/*").await.unwrap();
        let mut remote = Queryable::declare(sess_b, "q/*").await.unwrap();
        settle().await;

        let collect = async {
            let start = Instant::now();
            let stream = Get::new(sess_a, "q/x")
                .timeout(GET_TIMEOUT)
                .stream()
                .await
                .unwrap();
            let mut replies: Vec<Vec<u8>> = stream
                .map(|result| reply(result).expect("expected a reply"))
                .collect()
                .await;
            replies.sort();

            (replies, start.elapsed())
        };

        let ((replies, elapsed), ((), ())) = join(
            collect,
            join(
                serve(&mut local, b"local", 1),
                serve(&mut remote, b"remote", 1),
            ),
        )
        .await;

        assert_eq!(replies, vec![b"local".to_vec(), b"remote".to_vec()]);
        assert_ended_before_timeout(elapsed);
    });
}

#[test]
fn get_receives_replies_of_as_many_local_queryables_as_its_slot_depth_holds() {
    // Three local queryables answer with a reply and a final each before the get runs again, so
    // their six responses only all fit in a slot channel at least six deep.
    let pool_a: &'static SubscriberPool<NoopRawMutex, DEFAULT_SLOTS, 6> =
        Box::leak(Box::new(SubscriberPool::new()));
    let pool_b: &'static SubscriberPool = Box::leak(Box::new(SubscriberPool::new()));

    with_session_pair_on(pool_a, pool_b, async |sess_a, _sess_b| {
        let mut q1 = Queryable::declare(sess_a, "q/*").await.unwrap();
        let mut q2 = Queryable::declare(sess_a, "q/*").await.unwrap();
        let mut q3 = Queryable::declare(sess_a, "q/x").await.unwrap();

        let collect = async {
            let start = Instant::now();
            let stream = Get::new(sess_a, "q/x")
                .allowed_destination(Locality::SessionLocal)
                .timeout(GET_TIMEOUT)
                .stream()
                .await
                .unwrap();
            let mut replies: Vec<Vec<u8>> = stream
                .map(|result| reply(result).expect("expected a reply"))
                .collect()
                .await;
            replies.sort();

            (replies, start.elapsed())
        };

        let ((replies, elapsed), ((), (), ())) = join(
            collect,
            join3(
                serve(&mut q1, b"1", 1),
                serve(&mut q2, b"2", 1),
                serve(&mut q3, b"3", 1),
            ),
        )
        .await;

        assert_eq!(replies, vec![b"1".to_vec(), b"2".to_vec(), b"3".to_vec()]);
        assert_ended_before_timeout(elapsed);
    });
}

#[test]
fn single_shot_get_waits_for_the_finals_of_local_and_remote_queryables() {
    with_session_pair(async |sess_a, sess_b| {
        let mut local = Queryable::declare(sess_a, "q/*").await.unwrap();
        let mut remote = Queryable::declare(sess_b, "q/*").await.unwrap();
        settle().await;

        let get = Get::new(sess_a, "q/x").timeout(GET_TIMEOUT);
        let ((result, elapsed), ((), ())) = join(
            timed(get),
            join(
                serve(&mut local, b"local", 1),
                serve(&mut remote, b"remote", 1),
            ),
        )
        .await;

        let answer = reply(result.unwrap()).expect("expected a reply");
        assert!(
            answer == b"local" || answer == b"remote",
            "unexpected reply {answer:?}"
        );
        assert_ended_before_timeout(elapsed);
    });
}

#[test]
fn single_shot_get_keeps_waiting_for_a_remote_reply_after_a_local_final() {
    with_session_pair(async |sess_a, sess_b| {
        let local = Queryable::declare(sess_a, "q/*").await.unwrap();
        let mut remote = Queryable::declare(sess_b, "q/*").await.unwrap();
        settle().await;

        let get = Get::new(sess_a, "q/x").timeout(GET_TIMEOUT);

        // The local queryable ends its query without replying.
        let finish_local = async {
            let mut local = local;
            let query = local.wait_for_query().await.unwrap();
            local.finish_query(query).await.unwrap();
        };
        // The remote queryable replies only after the local final has reached the get.
        let serve_remote = async {
            let query = with_timeout(Duration::from_secs(5), remote.wait_for_query())
                .await
                .expect("timed out waiting for a query")
                .unwrap();
            Timer::after(Duration::from_millis(200)).await;
            remote
                .reply_to_query(query, Ok(payload(b"remote")))
                .await
                .unwrap();
        };
        let ((result, elapsed), ((), ())) =
            join(timed(get), join(finish_local, serve_remote)).await;

        assert_eq!(reply(result.unwrap()), Some(b"remote".to_vec()));
        assert_ended_before_timeout(elapsed);
    });
}

#[test]
fn get_destination_restricts_delivery() {
    with_session_pair(async |sess_a, sess_b| {
        let mut local = Queryable::declare(sess_a, "q/x").await.unwrap();
        let mut remote = Queryable::declare(sess_b, "q/x").await.unwrap();
        settle().await;

        let to_remote = Get::new(sess_a, "q/x")
            .allowed_destination(Locality::Remote)
            .timeout(GET_TIMEOUT);
        let ((result, elapsed), ()) =
            join(timed(to_remote), serve(&mut remote, b"remote", 1)).await;

        assert_eq!(reply(result.unwrap()), Some(b"remote".to_vec()));
        assert_ended_before_timeout(elapsed);
        assert!(
            with_timeout(SILENCE, local.wait_for_query()).await.is_err(),
            "a Remote get reached a queryable of its own session"
        );

        let to_local = Get::new(sess_a, "q/x")
            .allowed_destination(Locality::SessionLocal)
            .timeout(GET_TIMEOUT);
        let ((result, elapsed), ()) = join(timed(to_local), serve(&mut local, b"local", 1)).await;

        assert_eq!(reply(result.unwrap()), Some(b"local".to_vec()));
        assert_ended_before_timeout(elapsed);
        assert!(
            with_timeout(SILENCE, remote.wait_for_query())
                .await
                .is_err(),
            "a SessionLocal get reached a remote queryable"
        );
    });
}

#[test]
fn queryable_origin_restricts_delivery() {
    with_session_pair(async |sess_a, sess_b| {
        let mut only_remote =
            Queryable::declare_with_allowed_origin(sess_a, "q/x", Locality::Remote)
                .await
                .unwrap();
        let mut only_local =
            Queryable::declare_with_allowed_origin(sess_a, "q/x", Locality::SessionLocal)
                .await
                .unwrap();
        settle().await;

        // A local get only reaches the queryable that admits local queries.
        let local_get = Get::new(sess_a, "q/x")
            .allowed_destination(Locality::SessionLocal)
            .timeout(GET_TIMEOUT);
        let ((result, elapsed), ()) =
            join(timed(local_get), serve(&mut only_local, b"local", 1)).await;

        assert_eq!(reply(result.unwrap()), Some(b"local".to_vec()));
        assert_ended_before_timeout(elapsed);
        assert!(
            with_timeout(SILENCE, only_remote.wait_for_query())
                .await
                .is_err(),
            "a Remote queryable took a query of its own session"
        );

        // A remote get only reaches the queryable that admits remote queries.
        let remote_get = Get::new(sess_b, "q/x").timeout(GET_TIMEOUT);
        let ((result, elapsed), ()) =
            join(timed(remote_get), serve(&mut only_remote, b"remote", 1)).await;

        assert_eq!(reply(result.unwrap()), Some(b"remote".to_vec()));
        assert_ended_before_timeout(elapsed);
        assert!(
            with_timeout(SILENCE, only_local.wait_for_query())
                .await
                .is_err(),
            "a SessionLocal queryable took a remote query"
        );
    });
}

/// Generous upper bound for a get; the tests assert that gets end well before it.
const GET_TIMEOUT: StdDuration = StdDuration::from_secs(5);

/// How long to wait for a message before concluding it is not coming.
const SILENCE: Duration = Duration::from_millis(300);

/// Give the declares time to reach the other session before anything is sent.
async fn settle() {
    Timer::after(Duration::from_millis(300)).await;
}

/// Answer `count` queries with `answer`, each with one reply and its final.
async fn serve(queryable: &mut Queryable<'static>, answer: &[u8], count: usize) {
    for _ in 0..count {
        let query = with_timeout(Duration::from_secs(5), queryable.wait_for_query())
            .await
            .expect("timed out waiting for a query")
            .unwrap();
        queryable
            .reply_to_query(query, Ok(payload(answer)))
            .await
            .unwrap();
    }
}

/// Await `get`, returning its result and how long it took.
async fn timed<S: AsRef<str> + 'static>(
    get: Get<'static, embassy_sync::blocking_mutex::raw::NoopRawMutex, S>,
) -> (
    Result<GetResult, zenoh_nano::session::SessionError>,
    Duration,
) {
    let start = Instant::now();
    let result = get.await;

    (result, start.elapsed())
}

/// The next publication `subscriber` receives, or `None` if nothing arrives within [`SILENCE`].
async fn receive<S: AsRef<str>>(subscriber: &mut Subscriber<'static, S>) -> Option<Vec<u8>> {
    let received = with_timeout(SILENCE, subscriber.receive()).await.ok()?;

    Some(bytes(&received.unwrap()))
}

fn assert_ended_before_timeout(elapsed: Duration) {
    assert!(
        elapsed < Duration::from_secs(2),
        "the get waited {elapsed:?}, so it ended on its timeout instead of the finals"
    );
}

fn reply(result: GetResult) -> Option<Vec<u8>> {
    match result {
        GetResult::Ok(payload) => Some(bytes(&payload)),
        GetResult::Err(_) | GetResult::Timeout | GetResult::NoReply => None,
    }
}

fn payload(data: &[u8]) -> ZBuf {
    data.to_vec().into()
}
