//! Helpers shared by the integration tests that wire in-process sessions together over in-memory
//! [`PipeLink`]s.

// Each test binary compiles its own copy of this module and uses only part of it.
#![allow(dead_code)]

use embassy_futures::block_on;
use embassy_futures::join::join;
use embassy_futures::select::{Either, select};
use embassy_time::Duration;

use zenoh_nano::buffers::ZBuf;
use zenoh_nano::dispatch::{Dispatch, SubscriberPool};
use zenoh_nano::link::{PipeLink, PipeLinkReceive, PipeLinkSend, PipeRead, PipeWrite};
use zenoh_nano::network::Network;
use zenoh_nano::rng::{RandomSource, RngCore};
use zenoh_nano::session::{Session, SessionResources};
use zenoh_protocol::core::ZenohIdProto;

/// An [`RngCore`] backed by the thread-local RNG of `rand`.
pub struct TestRng;

/// One end of a pipe-connected network.
pub type PipeNetwork<'a> = Network<'a, PipeLinkReceive<'a>, PipeLinkSend<'a>>;

/// `RandomSource` is a process-wide singleton that panics on double-init, so tests that build a
/// transport must not create one concurrently. Serialize them (nextest already isolates by process;
/// this also makes `cargo test`'s threaded runner safe). Hold the guard until the caller's
/// `RandomSource` is dropped.
pub fn rng_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Connect two networks to each other over `pipe1` and `pipe2`.
///
/// The first network connects and reads from `pipe1`; the second accepts and reads from `pipe2`.
///
/// # Panics
/// If the handshake fails on either side.
pub async fn connect_pipes<'a>(
    pipe1: &'a mut PipeLink,
    pipe2: &'a mut PipeLink,
    rng: &RandomSource<'a>,
) -> (PipeNetwork<'a>, PipeNetwork<'a>) {
    let (pipe1_read, pipe1_write) = pipe1.split();
    let (pipe2_read, pipe2_write) = pipe2.split();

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
        rng.clone(),
        ZenohIdProto::rand(),
    );
    let (net_a, net_b) = join(connect, accept).await;

    (net_a.unwrap(), net_b.unwrap())
}

/// Run `test` against two pipe-connected sessions, keeping both session runners going meanwhile.
///
/// The resources are leaked so the sessions are `'static`, which keeps the closure signature
/// simple; each test runs in its own process under nextest.
///
/// # Panics
/// If the sessions fail to connect or a session runner exits before `test` finishes.
pub fn with_session_pair(test: impl AsyncFnOnce(Session<'static>, Session<'static>)) {
    let pool_a: &'static SubscriberPool = Box::leak(Box::new(SubscriberPool::new()));
    let pool_b: &'static SubscriberPool = Box::leak(Box::new(SubscriberPool::new()));

    with_session_pair_on(pool_a, pool_b, test);
}

/// [`with_session_pair`] with the dispatchers of the two sessions given by the caller.
///
/// # Panics
/// If the sessions fail to connect or a session runner exits before `test` finishes.
pub fn with_session_pair_on(
    pool_a: &'static dyn Dispatch,
    pool_b: &'static dyn Dispatch,
    test: impl AsyncFnOnce(Session<'static>, Session<'static>),
) {
    let _ = env_logger::builder().is_test(true).try_init();
    let _rng_guard = rng_guard();

    let mut rng_impl = TestRng;
    let rng = RandomSource::new(&mut rng_impl);

    let res_a: &'static SessionResources = Box::leak(Box::new(SessionResources::new()));
    let res_b: &'static SessionResources = Box::leak(Box::new(SessionResources::new()));

    let mut pipe1: PipeLink = PipeLink::new();
    let mut pipe2: PipeLink = PipeLink::new();

    block_on(async {
        let (net_a, net_b) = connect_pipes(&mut pipe1, &mut pipe2, &rng).await;

        let (sess_a, mut run_a) = Session::new(res_a, pool_a);
        let (sess_b, mut run_b) = Session::new(res_b, pool_b);

        let run_a = async { run_a.run(net_a).await.expect("session runner A failed") };
        let run_b = async { run_b.run(net_b).await.expect("session runner B failed") };

        // The runners loop forever, so select drops them once the test is done.
        match select(test(sess_a, sess_b), join(run_a, run_b)).await {
            Either::First(()) => {}
            Either::Second(_) => panic!("a session runner exited before the test finished"),
        }
    });
}

/// The contents of `buf` as a vector.
pub fn bytes(buf: &ZBuf) -> Vec<u8> {
    buf.to_zslice().as_slice().to_vec()
}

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
