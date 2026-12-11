//! Undeclaring `zenoh-nano` subscribers and queryables to a Zenoh router, explicitly and on drop
//!
//! A Zenoh router and a `zenoh-nano` client run in this process and talk over loopback TCP. The
//! tests read what the router routes to the nano client from the matching status of a publisher or
//! a querier the router declares.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use edge_nal::{TcpConnect, TcpSplit};
use edge_nal_std::{Stack, TcpSocket};
use embassy_futures::select::{Either, select};
use zenoh::config::Config;

use zenoh_nano::buffers::ZBuf;
use zenoh_nano::dispatch::SubscriberPool;
use zenoh_nano::link::{StreamingLinkReceive, StreamingLinkSend};
use zenoh_nano::network::Network;
use zenoh_nano::ops::queryable::Queryable;
use zenoh_nano::ops::subscribe::Subscriber;
use zenoh_nano::rng::{RandomSource, RngCore};
use zenoh_nano::scout::ZenohIdProto;
use zenoh_nano::session::{Session, SessionError, SessionResources};

/// Draws from the thread-local `rand` generator
struct LocalRng;

impl RngCore for LocalRng {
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_router_stops_routing_publications_to_an_undeclared_subscriber() {
    let (zenoh, port) = zenoh_router().await;
    let (session, runner) = nano_client(port).await;
    while_connected(runner, async {
        let subscriber = Subscriber::declare(session, "demo/s/**").await.unwrap();
        let declared = eventually(async || subscribed(&zenoh, "demo/s/x").await).await;
        assert!(declared, "the router does not know the nano subscriber");

        subscriber.undeclare(session).await.unwrap();

        let undeclared = eventually(async || !subscribed(&zenoh, "demo/s/x").await).await;
        assert!(
            undeclared,
            "the router still routes publications to the undeclared nano subscriber"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_router_keeps_routing_to_the_subscribers_that_remain() {
    let (zenoh, port) = zenoh_router().await;
    let (session, runner) = nano_client(port).await;
    while_connected(runner, async {
        let undeclared = Subscriber::declare(session, "demo/s/**").await.unwrap();
        let mut remaining = Subscriber::declare(session, "demo/s/x").await.unwrap();
        let declared = eventually(async || subscribed(&zenoh, "demo/s/y").await).await;
        assert!(declared, "the router does not know the nano subscriber");

        undeclared.undeclare(session).await.unwrap();

        let gone = eventually(async || !subscribed(&zenoh, "demo/s/y").await).await;
        assert!(
            gone,
            "the router still knows the undeclared nano subscriber"
        );
        assert!(
            subscribed(&zenoh, "demo/s/x").await,
            "the router forgot the nano subscriber that remains"
        );
        let received = receives(&zenoh, "demo/s/x", &mut remaining).await;
        assert!(
            received,
            "the nano subscriber that remains receives nothing"
        );
    })
    .await;
}

/// The router tells the subscribers of a client on the same key apart by their ids, so undeclaring
/// one leaves it routing to the other
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_router_keeps_routing_to_a_subscriber_on_the_key_of_an_undeclared_one() {
    let (zenoh, port) = zenoh_router().await;
    let (session, runner) = nano_client(port).await;
    while_connected(runner, async {
        let undeclared = Subscriber::declare(session, "demo/s/x").await.unwrap();
        let mut remaining = Subscriber::declare(session, "demo/s/x").await.unwrap();
        let declared = eventually(async || subscribed(&zenoh, "demo/s/x").await).await;
        assert!(declared, "the router does not know the nano subscribers");

        undeclared.undeclare(session).await.unwrap();
        // The router handles the messages of the nano client in order, so once it knows this
        // queryable, it has handled the undeclaration too
        let _sentinel = Queryable::declare(session, "demo/sentinel").await.unwrap();
        let handled = eventually(async || answered(&zenoh, "demo/sentinel").await).await;
        assert!(handled, "the router does not know the nano queryable");

        assert!(
            subscribed(&zenoh, "demo/s/x").await,
            "the router forgot the nano subscriber on the key of the undeclared one"
        );
        let received = receives(&zenoh, "demo/s/x", &mut remaining).await;
        assert!(
            received,
            "the nano subscriber on the key of the undeclared one receives nothing"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_router_stops_routing_queries_to_an_undeclared_queryable() {
    let (zenoh, port) = zenoh_router().await;
    let (session, runner) = nano_client(port).await;
    while_connected(runner, async {
        let queryable = Queryable::declare(session, "demo/q/**").await.unwrap();
        let declared = eventually(async || answered(&zenoh, "demo/q/x").await).await;
        assert!(declared, "the router does not know the nano queryable");

        queryable.undeclare().await;

        let undeclared = eventually(async || !answered(&zenoh, "demo/q/x").await).await;
        assert!(
            undeclared,
            "the router still routes queries to the undeclared nano queryable"
        );
        let (replies, took) = get(&zenoh, "demo/q/x").await;
        assert!(replies.is_empty(), "an undeclared queryable answered");
        assert!(
            took < PROMPT,
            "a get on the key of the undeclared queryable took {took:?} to end"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_get_reaches_only_the_queryables_that_remain() {
    let (zenoh, port) = zenoh_router().await;
    let (session, runner) = nano_client(port).await;
    while_connected(runner, async {
        let undeclared = Queryable::declare(session, "demo/q/**").await.unwrap();
        let remaining = Queryable::declare(session, "demo/q/x").await.unwrap();
        let answering = answer_every_query(remaining);
        let test = async {
            let declared = eventually(async || answered(&zenoh, "demo/q/y").await).await;
            assert!(declared, "the router does not know the nano queryable");

            undeclared.undeclare().await;

            let gone = eventually(async || !answered(&zenoh, "demo/q/y").await).await;
            assert!(gone, "the router still knows the undeclared nano queryable");
            let (replies, took) = get(&zenoh, "demo/q/x").await;
            assert_eq!(
                replies,
                vec![ANSWER.to_vec()],
                "the get is not answered by the nano queryable that remains alone"
            );
            assert!(
                took < PROMPT,
                "a get answered by the queryable that remains took {took:?} to end"
            );
        };
        if let Either::First(()) = select(answering, test).await {
            panic!("the nano queryable that remains stopped answering");
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_router_stops_routing_publications_to_a_dropped_subscriber() {
    let (zenoh, port) = zenoh_router().await;
    let (session, runner) = nano_client(port).await;
    while_connected(runner, async {
        let subscriber = Subscriber::declare(session, "demo/s/**").await.unwrap();
        let declared = eventually(async || subscribed(&zenoh, "demo/s/x").await).await;
        assert!(declared, "the router does not know the nano subscriber");

        drop(subscriber);

        let undeclared = eventually(async || !subscribed(&zenoh, "demo/s/x").await).await;
        assert!(
            undeclared,
            "the router still routes publications to the dropped nano subscriber"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_router_stops_routing_to_a_subscriber_dropped_while_it_is_declared_again() {
    let (zenoh, port) = zenoh_router().await;
    let (session, runner) = nano_client(port).await;
    // Declared before the runner runs, so they fill the queue of outgoing messages, and the runner
    // declares them again once it drains them
    let _kept = [
        Subscriber::declare(session, "demo/s/1").await.unwrap(),
        Subscriber::declare(session, "demo/s/2").await.unwrap(),
        Subscriber::declare(session, "demo/s/3").await.unwrap(),
        Subscriber::declare(session, "demo/s/4").await.unwrap(),
    ];
    let dropped = Subscriber::declare(session, "demo/s/5").await.unwrap();
    while_connected(runner, async {
        // The runner, polled first, has collected what it declares again, and waits for room to
        // declare it, so the undeclaration, when the queue has room for it, goes before
        drop(dropped);

        // The runner has declared every subscriber again once this has passed, and the router
        // handles the messages of the nano client in order, so once it knows this queryable, it
        // has handled them all
        tokio::time::sleep(SETTLE).await;
        let _sentinel = Queryable::declare(session, "demo/sentinel").await.unwrap();
        let handled = eventually(async || answered(&zenoh, "demo/sentinel").await).await;
        assert!(handled, "the router does not know the nano queryable");

        assert!(
            !subscribed(&zenoh, "demo/s/5").await,
            "the router routes publications to the nano subscriber dropped while it was declared \
             again"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_router_stops_routing_queries_to_a_dropped_queryable() {
    let (zenoh, port) = zenoh_router().await;
    let (session, runner) = nano_client(port).await;
    while_connected(runner, async {
        let queryable = Queryable::declare(session, "demo/q/**").await.unwrap();
        let declared = eventually(async || answered(&zenoh, "demo/q/x").await).await;
        assert!(declared, "the router does not know the nano queryable");

        drop(queryable);

        let undeclared = eventually(async || !answered(&zenoh, "demo/q/x").await).await;
        assert!(
            undeclared,
            "the router still routes queries to the dropped nano queryable"
        );
        let (replies, took) = get(&zenoh, "demo/q/x").await;
        assert!(replies.is_empty(), "a dropped queryable answered");
        assert!(
            took < PROMPT,
            "a get on the key of the dropped queryable took {took:?} to end"
        );
    })
    .await;
}

/// Opens a Zenoh router, with no scouting, that listens on a loopback port the system picks, and
/// returns its session and the port
async fn zenoh_router() -> (zenoh::Session, u16) {
    let mut config = Config::default();
    config.insert_json5("mode", r#""router""#).unwrap();
    config
        .insert_json5("listen/endpoints", r#"["tcp/127.0.0.1:0"]"#)
        .unwrap();
    config
        .insert_json5("scouting/multicast/enabled", "false")
        .unwrap();
    on_zenoh(async move {
        let session = zenoh::open(config).await.unwrap();
        let locators = session.info().locators().await;
        let [locator] = locators.as_slice() else {
            panic!("the router does not listen on exactly one locator: {locators:?}");
        };
        let port = locator
            .address()
            .as_str()
            .parse::<SocketAddr>()
            .unwrap()
            .port();

        (session, port)
    })
    .await
}

/// Connects a `zenoh-nano` client to the Zenoh router on `port`, and returns its session and the
/// runner that keeps it connected, for [`while_connected`]
async fn nano_client(
    port: u16,
) -> (
    Session<'static>,
    impl Future<Output = Result<(), SessionError>>,
) {
    let resources: &'static SessionResources = Box::leak(Box::new(SessionResources::new()));
    let pool: &'static SubscriberPool = Box::leak(Box::new(SubscriberPool::new()));
    let (session, mut runner) = Session::new(resources, pool);

    let stack: &'static Stack = Box::leak(Box::new(Stack::new()));
    let socket: &'static mut TcpSocket = Box::leak(Box::new(
        stack
            .connect(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
            .await
            .unwrap(),
    ));
    let (read, write) = socket.split();
    let network = Network::connect(
        StreamingLinkReceive::new(read, LINK_BUFFER_SIZE),
        StreamingLinkSend::new(write, LINK_BUFFER_SIZE),
        LEASE,
        shared_rng(),
        ZenohIdProto::rand(),
    )
    .await
    .unwrap();

    (session, async move { runner.run(network).await })
}

/// Runs `test` while `runner` keeps the nano session connected, and fails it as soon as the
/// session ends
async fn while_connected(
    runner: impl Future<Output = Result<(), SessionError>>,
    test: impl Future<Output = ()>,
) {
    if let Either::First(ended) = select(runner, test).await {
        panic!("the nano session ended: {ended:?}");
    }
}

/// Answers every query `queryable` receives with `ANSWER`
async fn answer_every_query(mut queryable: Queryable<'static>) {
    loop {
        let query = queryable.wait_for_query().await.unwrap();
        queryable
            .reply_to_query(query, Ok(ZBuf::from(ANSWER.to_vec())))
            .await
            .unwrap();
    }
}

/// Whether the router `zenoh` routes its publications on `key` to a subscriber
async fn subscribed(zenoh: &zenoh::Session, key: &'static str) -> bool {
    let zenoh = zenoh.clone();

    on_zenoh(async move {
        let publisher = zenoh.declare_publisher(key).await.unwrap();
        publisher.matching_status().await.unwrap().matching()
    })
    .await
}

/// Whether the router `zenoh` routes its queries on `key` to a queryable
async fn answered(zenoh: &zenoh::Session, key: &'static str) -> bool {
    let zenoh = zenoh.clone();

    on_zenoh(async move {
        let querier = zenoh.declare_querier(key).await.unwrap();
        querier.matching_status().await.unwrap().matching()
    })
    .await
}

/// Whether `subscriber` eventually receives a publication of the router `zenoh` on `key`, which
/// it publishes again on every retry
async fn receives(
    zenoh: &zenoh::Session,
    key: &'static str,
    subscriber: &mut Subscriber<'static, &'static str>,
) -> bool {
    eventually(async || {
        put(zenoh, key, ANSWER.to_vec()).await;

        tokio::time::timeout(RETRY, subscriber.receive())
            .await
            .is_ok()
    })
    .await
}

/// Publishes `payload` on `key` from `zenoh`
async fn put(zenoh: &zenoh::Session, key: &'static str, payload: Vec<u8>) {
    let zenoh = zenoh.clone();
    on_zenoh(async move { zenoh.put(key, payload).await.unwrap() }).await;
}

/// Gets `key` from `zenoh`, and returns the payloads of its replies and how long it took to end
async fn get(zenoh: &zenoh::Session, key: &'static str) -> (Vec<Vec<u8>>, Duration) {
    let zenoh = zenoh.clone();

    on_zenoh(async move {
        let start = Instant::now();
        let replies = zenoh.get(key).timeout(GET_TIMEOUT).await.unwrap();
        let mut payloads = Vec::new();
        while let Ok(reply) = replies.recv_async().await {
            if let Ok(sample) = reply.result() {
                payloads.push(sample.payload().to_bytes().to_vec());
            }
        }

        (payloads, start.elapsed())
    })
    .await
}

/// Runs `work` on a worker thread of the multi-threaded runtime, which Zenoh requires, rather than
/// in the test, which also polls the nano session
async fn on_zenoh<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> T {
    tokio::spawn(work).await.unwrap()
}

/// Retries `check` until it holds or `PATIENCE` runs out, and returns whether it held
async fn eventually(mut check: impl AsyncFnMut() -> bool) -> bool {
    let deadline = Instant::now() + PATIENCE;
    while Instant::now() < deadline {
        if check().await {
            return true;
        }
        tokio::time::sleep(RETRY).await;
    }

    false
}

/// The random number generator of the nano clients, a process-wide singleton that panics on a
/// second initialization
fn shared_rng() -> RandomSource<'static> {
    static RNG: OnceLock<RandomSource<'static>> = OnceLock::new();

    RNG.get_or_init(|| RandomSource::new(Box::leak(Box::new(LocalRng))))
        .clone()
}

/// How long a test waits for the router to agree
const PATIENCE: Duration = Duration::from_secs(10);
/// How often a test retries while it waits
const RETRY: Duration = Duration::from_millis(100);
/// How long a nano client surely takes to declare its subscribers again on loopback
const SETTLE: Duration = Duration::from_secs(1);
/// How long a get from the router side waits for its replies before it times out on its own
const GET_TIMEOUT: Duration = Duration::from_secs(10);
/// How soon a get must end, well below the `GET_TIMEOUT` a get routed to a stale queryable waits
const PROMPT: Duration = Duration::from_secs(3);
/// The lease the nano client offers
const LEASE: embassy_time::Duration = embassy_time::Duration::from_secs(30);
/// The largest batch the nano link carries
const LINK_BUFFER_SIZE: u16 = 2048;
/// The payload a nano queryable answers with
const ANSWER: &[u8] = b"answer";
