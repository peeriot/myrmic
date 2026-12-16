//! A runtime a test controls, and the swarm's handle for it.
//!
//! # Two states, each a type
//!
//! A runtime is either stopped or running, and each state is a type of its own: a [`Stopped`]
//! runtime can only be started, a [`Running`] one can only be stopped. Each transition consumes
//! the value it starts from and returns the other state. So calling a transition on a runtime in
//! the wrong state doesn't compile.
//!
//! The two traits hold the transitions every kind of runtime has: start, delete, and its zid and
//! overlay membership. A runtime is of one kind, and each kind has a type per state that
//! implements them:
//!
//! - a runtime of `myrmic runtimes start`: [`crate::myrmic::StoppedRt`] and
//!   [`crate::myrmic::RunningRt`];
//! - a node in the test process: [`crate::in_process::StoppedRt`] and
//!   [`crate::in_process::RunningRt`].
//!
//! What only some kinds can do (kill, pause, read the log, ...) is a method of that kind's types,
//! not part of the traits.
//!
//! # The swarm's handle
//!
//! A runtime of a [`Swarm`] is held in an [`Rt`], the swarm's handle around the kind's handle.
//! It is one type for both states: its state is the state of the handle it wraps. So
//! `Rt<myrmic::StoppedRt<myrmic::Docker>>` is a stopped CLI runtime of a swarm, in a container,
//! and starting it returns an `Rt<myrmic::RunningRt<myrmic::Docker>>`. An `Rt` implements the
//! traits too, and dereferences to the kind's handle, so a test calls the kind's own methods on
//! it directly (`rt.pause()`, `rt.get_log()`).
//!
//! # Using a runtime
//!
//! A test gets a stopped runtime from whatever describes it, e.g.
//! [`crate::myrmic::Myrmic::runtime`] for a CLI runtime, and moves it through its states by
//! rebinding. Alone:
//!
//! ```ignore
//! use test_framework::{
//!     host,
//!     overlay::MulticastGroup,
//!     swarm::rt::{Running, Stopped},
//! };
//!
//! let group = MulticastGroup::new_local();
//! let myrmic = host::Local.myrmic_isolated(&group);
//! let rt = myrmic.runtime().tags(&["gpu"]).persistent(true).start().await?; // running
//! let zid = rt.get_zid();
//! let rt = rt.kill().await?; // stopped
//! let rt = rt.start().await?; // running again: the same runtime, so the same zid and data
//! assert_eq!(rt.get_zid(), zid);
//! ```
//!
//! In a swarm, [`Swarm::add`] takes the stopped runtime and returns the swarm's handle for it:
//!
//! ```ignore
//! let a = swarm.add(swarm.get_myrmic().runtime());
//! start_runtimes!(swarm; a); // running, and the swarm is connected
//! a.pause().await?; // the kind's own method, through `Deref`
//! let a = a.stop_with(|rt| rt.kill()).await?; // stopped, through the kind's own transition
//! let a = a.start().await?; // running again; returns once the swarm is connected again
//! ```
//!
//! - The transitions every kind has are trait methods, so a test imports the traits it calls:
//!   [`Stopped`] to start, [`Running`] to delete or to read the zid.
//! - [`Stopped::start`] returns once the runtime is ready, i.e. once cells can be placed on it.
//!   Through an [`Rt`], it also waits until the swarm, with this runtime, is connected again.
//!   [`Rt::start_without_check`] starts without that check, and [`crate::start_runtimes!`]
//!   starts several side by side and checks once.
//! - To stop a runtime of a swarm in a way only its kind supports, a test uses [`Rt::stop_with`]
//!   (`rt.stop_with(|rt| rt.kill())`).
//! - A stopped runtime is the same runtime it was while running: starting it again brings it back
//!   under the same identity. For a CLI runtime, the identity is its name. The same name gives
//!   the same zid, and with `persistent` also the same database. A test can still change a kind's
//!   stopped value before starting it again (e.g. switch it to `persistent`), but giving it
//!   another name makes it a different runtime. The swarm's stopped handle can't be changed: it
//!   hands out the kind's value only to read, and the kinds' setters consume the value they change.
//! - Dropping a running runtime deletes it, best effort, so a failing test leaves nothing running.
//!   Dropping a stopped runtime does nothing. A test only deletes a runtime explicitly when it
//!   checks what happens after the delete.
//! - Before that delete, dropping a running runtime of a swarm checks that its plugins still
//!   answer, and the test fails if one doesn't (see
//!   [the design notes](self#checking-the-plugins-on-drop)). So a test that runs a swarm uses
//!   [`crate::test`] instead of `#[tokio::test]`. A runtime the swarm's session doesn't reach
//!   isn't checked. A runtime that a test leaves frozen or behind a lifted cut (e.g. a healed host
//!   it hasn't waited for with [`Swarm::wait_until_connected`]) fails the check.
//! - A failed transition also consumes the value, so the handle is gone together with the error.
//!   A test treats every such error as a failure (`.unwrap()`, `?`), so there is nothing to
//!   continue with anyway.
//! - Calling a method that a kind doesn't have doesn't compile. A test names the concrete kinds it
//!   uses, so nothing needs to be checked at run time.
//!
//! # Design notes
//!
//! ## Why two types per kind
//!
//! Every operation is only valid in one of the states, and a running flag would turn each call in
//! the wrong state into a check at run time. With the states as types, the compiler rejects those
//! calls. [`Running::get_zid`] is the clearest case: a runtime that was never started has no zid,
//! so the getter only exists on the running state, and no caller has to handle a missing zid.
//!
//! Each kind pairs exactly one stopped type with one running type. The associated types
//! [`Stopped::Running`] and [`Running::Stopped`] tie the two together, so a round trip always
//! comes back to the type it started from.
//!
//! A stopped value holds everything that starting needs. So a running value has to hold it as
//! well, to return it when the runtime stops. For a CLI runtime, the stopped type is the set of
//! `runtimes start` options, and the running type keeps those options next to the zid.
//!
//! ## Why the traits are this small, and live here
//!
//! The traits exist so that a swarm can handle runtimes of every kind: it starts and stops them
//! through the traits, and leaves everything else to the kind's handle (through `Deref` and
//! [`Rt::stop_with`]). So they hold only what every kind can do. Anything that some kind may not
//! be able to do is a method of the kinds that can. A node in the test process
//! ([`crate::in_process`]), for example, can't be ended abruptly (closing its zenoh session always
//! says goodbye) or frozen (it has no process of its own to stop), so it has neither `kill` nor
//! `pause`.
//!
//! ## Why the swarm wraps the handles
//!
//! The swarm checks every start of its runtimes: it waits until the swarm is connected again, and
//! records the runtime's zid. It also checks every drop of a running one (see
//! [below](self#checking-the-plugins-on-drop)). Only its own handle can do that, so the swarm
//! hands out an [`Rt`] for every runtime added to it. Which runtimes the test has running is not the
//! swarm's record but the overlay's: the kind's running handle holds the guard that keeps its
//! member counted as up (`overlay::Member::come_up`).
//!
//! Every transition that consumes a running runtime ends with the runtime stopped. So one generic
//! [`Rt::stop_with`] covers all of them, whatever the kind can do, and the swarm needs to know
//! nothing about the kinds beyond the traits. `stop_with` lends out the kind's handle only for the
//! length of the transition and wraps the stopped handle it gets back, so the runtime stays the
//! swarm's. A method that doesn't consume the handle (e.g. `resume`) is reached through `Deref`,
//! so it doesn't wait for the swarm. A test that needs the swarm connected again afterwards calls
//! [`Swarm::wait_until_connected`].
//!
//! The swarm's handle is one type for both states, not a pair of its own: the kind's handle
//! already carries the state, so a second pair would only repeat it in every type name.
//!
//! ## One handle per runtime
//!
//! A runtime has exactly one handle at any time, which passes from state to state: a transition
//! consumes it and returns it in the other state. So no kind's handle is `Clone`, and the
//! [`Stopped`] trait says so for every kind (Rust can't forbid a trait's types to be `Clone`). A
//! second handle of the same runtime could start it behind the back of whatever holds the first:
//! a start through a copy of a swarm's runtime would skip the swarm's checks, and the swarm would
//! take a running runtime for a stopped one.
//!
//! That rule is also what makes it safe for an [`Rt`] to dereference to the kind's handle.
//! Through the reference a test can read and call everything that doesn't consume the handle, but
//! can't take the handle out of the swarm: it can't move out of a reference, and it can't copy
//! what isn't `Clone`.
//!
//! Handing the stopped value out of the running one, when the runtime stops, needs the running
//! type to have no `Drop` of its own: Rust doesn't let a value with a `Drop` be taken apart. So a
//! kind that deletes its runtime when the running handle is dropped keeps that in a field of its
//! own, a guard (the CLI runtime's is in [`crate::myrmic::RunningRt`]). A transition then takes the
//! running value apart: it drops the guard and the rest in the order a drop of the whole value
//! would, and returns the stopped value.
//!
//! ## Checking the plugins on drop
//!
//! A plugin that dies or hangs during a test needn't make the test fail: the test may never ask
//! that plugin anything afterwards. So when a test drops a running runtime of a swarm, the swarm
//! asks each of its plugins one query, and the test fails if one doesn't answer in time. The
//! orchestration and execution plugins answer theirs (their capabilities) in their event loops, so
//! the query also catches one that hangs. The db answers its ping in a task of its own, without
//! touching its store: the ping catches a db that is gone, or whose runtime is blocked, but not
//! one that hangs on its store or its replication. The plugins of the runtime are the ones its
//! status lists.
//!
//! A panic in the drop would hide the error a test fails with: a test returns its error only after
//! its handles are dropped. So the check records its failure, and [`crate::run_checked`], which
//! the test attribute [`crate::test`] runs every test in, returns the failures once the test has
//! returned. A test that failed with an error keeps that error, and one that passed fails with
//! the checks' failures. Code other than a test that runs a swarm, e.g. a benchmark, calls
//! `run_checked` itself, in the task that drops the runtimes. A drop outside of `run_checked`
//! panics, so a test can't skip the check by leaving out the attribute (a task that the test
//! spawns is outside, too: tokio's task-locals don't pass on to it). If the thread panics already,
//! the check only prints its failure: the test won't return, and a panic during a panic would
//! abort the test process.
//!
//! The overlay can count a runtime as reached while zenoh doesn't reach it yet: one that moved to
//! another address (or whose link went silent otherwise) keeps its dead link until the link's
//! lease runs out, and dials the session's side again only at its next scout. So a check that
//! fails is retried until that time has passed, and the last failure counts.
//!
//! A runtime the swarm's session doesn't reach, by the overlay's record, can't answer, so it isn't
//! checked: that is the same rule by which the swarm's connectivity check doesn't expect it to
//! answer. A runtime a transition stopped isn't checked either, whatever the transition was: e.g.
//! a runtime that went away on its own and was marked lost.
//!
//! One case of "doesn't reach" is a failure, not a skip: a swarm attached by a connect (e.g. to a
//! router) whose target is down when the runtime is dropped. Then the session reaches nothing, and
//! every runtime would go unchecked. A struct that holds the router and the runtimes drops its
//! fields in their order, so it declares the runtimes first.
//!
//! The check runs in a drop, which can't await, so it blocks the thread
//! (`tokio::task::block_in_place`), which only a multi-threaded tokio runtime allows. The test
//! attribute makes one; on any other runtime the check fails.
//!
//! The check is a field of the swarm's handle ([`Rt`]) with a `Drop` of its own, for the same
//! reason a kind's delete on drop is (see [above](self#one-handle-per-runtime)). The field is
//! first, so it checks before the kind's handle deletes the runtime. It holds whether the runtime
//! is running, which the type already says: a `Drop` can't depend on the type's state, so the
//! transitions set it.
//!
//! The check lives in the swarm, not in the kinds' handles: it needs a session in the overlay, and
//! a kind's handle has none of its own (a CLI runtime's handle only holds the CLI).
//!
//! ## Send, Sync and errors
//!
//! Handles are `Send + Sync`: tests hold them across awaits on a multi-threaded runtime, and the
//! swarm's handles share its state with the swarm.
//!
//! Each kind reports failures in its own error type ([`Stopped::Error`], which both states of a
//! kind share). A CLI runtime fails with what the CLI said ([`crate::myrmic::Error`]), an
//! in-process node with what its startup reported.

use std::{future::Future, ops::Deref, sync::Arc};

use zenoh::config::ZenohId;

#[cfg(doc)]
use super::Swarm;
use super::{RuntimeEntry, Shared};
use crate::{overlay, wait::Timeout};

/// A runtime that is not running: never started yet, or stopped.
///
/// A stopped handle must not be `Clone`: it is the one handle of its runtime, and a clone would be
/// a second one, which could start the runtime behind the back of whatever holds the first, e.g. a
/// swarm (see [the module docs](self#one-handle-per-runtime)).
pub trait Stopped: Sized + Send + Sync {
    /// what a failed transition of this kind of runtime reports, in either state
    type Error;

    /// the state [`Self::start`] returns
    type Running: Running<Stopped = Self, Error = Self::Error>;

    /// Start the runtime. Returns once it is ready.
    fn start(self) -> impl Future<Output = Result<Self::Running, Self::Error>> + Send;

    /// which member of its [`crate::overlay::Overlay`] the runtime is: every runtime is created as
    /// one, and takes its zenoh links from the overlay
    fn get_overlay_member(&self) -> &overlay::Member;
}

/// A running runtime.
pub trait Running: Sized + Send + Sync {
    /// the same as [`Stopped::Error`]
    type Error;

    /// the state [`Self::delete`] returns
    type Stopped: Stopped<Running = Self, Error = Self::Error>;

    /// the zenoh id the runtime runs under
    fn get_zid(&self) -> ZenohId;

    /// Shut the runtime down gracefully. Returns once it is gone.
    fn delete(self) -> impl Future<Output = Result<Self::Stopped, Self::Error>> + Send;
}

/// A stopped runtime whose kind always runs it on the test's machine: a node in the test process,
/// or a runtime of `myrmic runtimes start` there ([`crate::myrmic::Local`]).
pub trait OnTestMachine: Stopped {}

/// A runtime of a [`Swarm`]: the swarm's handle around the handle `R` of the runtime's own kind,
/// in either state. It is stopped when `R` is a [`Stopped`] handle and running when `R` is a
/// [`Running`] one, and dereferences to `R`. Dropping a running one checks the runtime's plugins,
/// then drops `R`, which deletes the runtime. See [the module docs](self).
pub struct Rt<R> {
    /// first, so that a drop checks the runtime's plugins before `inner` deletes the runtime
    swarm: SwarmPart,
    inner: R,
}

/// The swarm's part of an [`Rt`]: its record of the runtime, and the plugin check when a running
/// runtime is dropped. A field of its own rather than a `Drop` of [`Rt`], which would keep a
/// transition from taking the `Rt` apart (see
/// [the design notes](self#checking-the-plugins-on-drop)).
struct SwarmPart {
    entry: Arc<RuntimeEntry>,
    shared: Arc<Shared>,
    /// whether a drop checks the runtime's plugins: set when the runtime has started, cleared
    /// before a transition stops it
    check_on_drop: bool,
}

impl Drop for SwarmPart {
    fn drop(&mut self) {
        if self.check_on_drop {
            self.shared.check_plugins_on_drop(&self.entry);
        }
    }
}

impl<S> Rt<S>
where
    S: Stopped,
{
    /// the swarm's handle for `inner`, recorded in the swarm as `entry`
    pub(super) fn new(inner: S, entry: Arc<RuntimeEntry>, shared: Arc<Shared>) -> Self {
        Self {
            swarm: SwarmPart {
                entry,
                shared,
                check_on_drop: false,
            },
            inner,
        }
    }

    /// Start the runtime, without waiting until the swarm is connected.
    /// Returns once the runtime is ready, as its kind's start does, but without any of the swarm's
    /// guarantees about what it is linked to.
    pub async fn start_without_check(self) -> Result<Rt<S::Running>, S::Error> {
        let Rt { mut swarm, inner } = self;
        let inner = inner.start().await?;
        let zid = *swarm.entry.zid.get_or_init(|| inner.get_zid());
        assert_eq!(
            zid,
            inner.get_zid(),
            "{:?} came back under a different zid",
            swarm.entry.member
        );
        swarm.check_on_drop = true;
        Ok(Rt { swarm, inner })
    }
}

impl<S> Stopped for Rt<S>
where
    S: Stopped<Error: From<Timeout>>,
{
    type Error = S::Error;

    type Running = Rt<S::Running>;

    /// Returns once the swarm, with this runtime, is connected again.
    async fn start(self) -> Result<Rt<S::Running>, S::Error> {
        let running = self.start_without_check().await?;
        running.swarm.shared.wait_until_connected().await?;
        Ok(running)
    }

    fn get_overlay_member(&self) -> &overlay::Member {
        self.inner.get_overlay_member()
    }
}

impl<S> OnTestMachine for Rt<S> where S: OnTestMachine<Error: From<Timeout>> {}

impl<R> Rt<R>
where
    R: Running,
{
    /// Stop the runtime with `stop`, which gets the kind's running handle and returns its stopped
    /// one, e.g. `rt.stop_with(|rt| rt.kill())`, or for a runtime that went away on its own,
    /// `rt.stop_with(|rt| std::future::ready(Ok(rt.mark_lost())))`. Returns once `stop` has
    /// returned; it doesn't wait for the rest of the swarm to notice. The runtime's plugins aren't
    /// checked, not even when `stop` fails.
    pub async fn stop_with<F, Fut>(self, stop: F) -> Result<Rt<R::Stopped>, R::Error>
    where
        F: FnOnce(R) -> Fut,
        Fut: Future<Output = Result<R::Stopped, R::Error>>,
    {
        let Rt { mut swarm, inner } = self;
        swarm.check_on_drop = false;
        let stopped = stop(inner).await?;
        Ok(Rt {
            swarm,
            inner: stopped,
        })
    }
}

impl<R> Running for Rt<R>
where
    R: Running<Error: From<Timeout>>,
{
    type Error = R::Error;

    type Stopped = Rt<R::Stopped>;

    fn get_zid(&self) -> ZenohId {
        self.inner.get_zid()
    }

    async fn delete(self) -> Result<Rt<R::Stopped>, R::Error> {
        self.stop_with(|rt| rt.delete()).await
    }
}

impl<R> Deref for Rt<R> {
    type Target = R;

    fn deref(&self) -> &R {
        &self.inner
    }
}

/// Start the stopped runtimes `a`, `b`, ... of `swarm` side by side, rebind each name to its
/// running handle, and wait once until the swarm, with all of them, is connected. Returns the first
/// error with `?`. The runtimes may be of different kinds.
///
/// Starting them one by one would check the swarm after each start, against a set of runtimes that
/// is still growing.
#[macro_export]
macro_rules! start_runtimes {
    ($swarm:expr; $($runtime:ident),+ $(,)?) => {
        let ($($runtime,)+) = $crate::__futures::join!($($runtime.start_without_check()),+);
        $(let $runtime = $runtime?;)+
        $swarm.wait_until_connected().await?;
    };
}
