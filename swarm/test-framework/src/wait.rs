//! Waiting for a state to show up, or to hold for a while: what a test checks in a swarm usually
//! settles some time after what caused it.
//!
//! The waits are macros with a body that reads the state, polled again and again:
//!
//! - [`wait_for_value!`](crate::wait_for_value) until the body gives a value;
//! - [`wait_until!`](crate::wait_until) until the body is `true`;
//! - [`loop_for_duration!`](crate::loop_for_duration) for a whole duration, for a state that must
//!   hold throughout.
//!
//! Each poll runs the body as an async block in the caller, with no closure around it. A `?` in the
//! body ends the caller with that error, as it would outside the macro, so the macros only work in
//! a function that returns a `Result`. `return`, `break` and `continue` don't reach past the block.
//!
//! Their options come before the body, in the order the macro lists them, separated from it by a
//! `;`, e.g. `wait_until! { poll: 10 ms, timeout: 5 s; cond }`. A duration is a number with a unit,
//! `ms` or `s`, or the name of a [`Duration`] (a constant or a variable).

use std::time::Duration;

/// Default timeout for state-observation polling (runtime listed, SRI deployed, …).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default interval between condition polls.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// What [`wait_for_value!`](crate::wait_for_value) fails with: the state it waited for didn't show
/// up in time.
#[derive(Debug, thiserror::Error)]
#[error("timed out after {timeout:?} waiting for {what}")]
pub struct Timeout {
    /// what was waited for, e.g. "SRI `x` to show up in `cells status`"
    pub what: String,
    /// how long it waited
    pub timeout: Duration,
}

/// Poll the body until it gives a value, and evaluate to `Result<T, Timeout>`: `Ok` with that
/// value, or [`Timeout`] once the timeout is up.
///
/// This is for a state that has to settle before a test can read it, e.g. a node showing up in a
/// list. The body reads the state once and gives an `Option<T>`: `Some` with what the test needs
/// from it, `None` while it isn't there yet. A poll still running at the timeout is cancelled.
///
/// `what:` is required and names what is waited for, for the [`Timeout`]: anything a `String` can
/// be made from, evaluated only on a timeout. Then, optional: `poll:` (default
/// [`DEFAULT_POLL_INTERVAL`]), `timeout:` (default [`DEFAULT_TIMEOUT`]).
///
/// ```ignore
/// let marker = wait_for_value! { what: "the cell's output marker", timeout: 5 s;
///     swarm.get_db().get(scope, MARKER_KEY).await?
/// }?;
/// ```
#[macro_export]
macro_rules! wait_for_value {
    (
        what: $what:expr
        $(, poll: $poll:tt $($poll_unit:ident)?)?
        $(, timeout: $timeout:tt $($timeout_unit:ident)?)?;
        $($body:tt)*
    ) => {{
        let poll = $crate::__wait_duration!(or $crate::wait::DEFAULT_POLL_INTERVAL;
            $($poll $($poll_unit)?)?);
        let timeout = $crate::__wait_duration!(or $crate::wait::DEFAULT_TIMEOUT;
            $($timeout $($timeout_unit)?)?);
        let deadline = $crate::__tokio::time::Instant::now() + timeout;
        // `None` once the timeout is up
        let found = loop {
            let polled = $crate::__tokio::time::timeout_at(deadline, async {
                ::core::result::Result::Ok({ $($body)* })
            });
            // `return Err(..)`, not `?`: it gives the async block the caller's error type
            match polled.await {
                ::core::result::Result::Ok(::core::result::Result::Ok(
                    ::core::option::Option::Some(value),
                )) => break ::core::option::Option::Some(value),
                ::core::result::Result::Ok(::core::result::Result::Ok(
                    ::core::option::Option::None,
                )) => {
                    let slept = $crate::__tokio::time::timeout_at(
                        deadline,
                        $crate::__tokio::time::sleep(poll),
                    );
                    if slept.await.is_err() {
                        break ::core::option::Option::None;
                    }
                }
                ::core::result::Result::Ok(::core::result::Result::Err(err)) => {
                    return ::core::result::Result::Err(err);
                }
                // the poll ran into the deadline
                ::core::result::Result::Err(_) => break ::core::option::Option::None,
            }
        };
        match found {
            ::core::option::Option::Some(value) => {
                ::core::result::Result::<_, $crate::wait::Timeout>::Ok(value)
            }
            ::core::option::Option::None => ::core::result::Result::Err($crate::wait::Timeout {
                what: ::std::string::String::from($what),
                timeout,
            }),
        }
    }};
    ($($body:tt)*) => {
        compile_error!("`wait_for_value!` needs `what:` first, which names what it waits for")
    };
}

/// Poll the condition in the body until it is `true` or the timeout is up, and evaluate to whether
/// it became `true`. The caller decides what a timeout means: to fail the test, `assert!` on it. A
/// poll still running at the timeout is cancelled.
///
/// Options, all optional: `poll:` (default [`DEFAULT_POLL_INTERVAL`]), `timeout:` (default
/// [`DEFAULT_TIMEOUT`]). Without options, the body comes alone, without the `;`.
///
/// ```ignore
/// let stored = wait_until! { poll: 10 ms, timeout: 5 s;
///     stored_count(session).await == Some(want)
/// };
/// ```
#[macro_export]
macro_rules! wait_until {
    (
        $(poll: $poll:tt $($poll_unit:ident)? $(,)?)?
        $(timeout: $timeout:tt $($timeout_unit:ident)?)?;
        $($cond:tt)*
    ) => {{
        let poll = $crate::__wait_duration!(or $crate::wait::DEFAULT_POLL_INTERVAL;
            $($poll $($poll_unit)?)?);
        let timeout = $crate::__wait_duration!(or $crate::wait::DEFAULT_TIMEOUT;
            $($timeout $($timeout_unit)?)?);
        let deadline = $crate::__tokio::time::Instant::now() + timeout;
        loop {
            let polled = $crate::__tokio::time::timeout_at(deadline, async {
                ::core::result::Result::Ok({ $($cond)* })
            });
            // `return Err(..)`, not `?`: it gives the async block the caller's error type
            match polled.await {
                ::core::result::Result::Ok(::core::result::Result::Ok(true)) => break true,
                ::core::result::Result::Ok(::core::result::Result::Ok(false)) => {
                    let slept = $crate::__tokio::time::timeout_at(
                        deadline,
                        $crate::__tokio::time::sleep(poll),
                    );
                    if slept.await.is_err() {
                        break false;
                    }
                }
                ::core::result::Result::Ok(::core::result::Result::Err(err)) => {
                    return ::core::result::Result::Err(err);
                }
                // the poll ran into the deadline
                ::core::result::Result::Err(_) => break false,
            }
        }
    }};
    ($($cond:tt)*) => {
        $crate::wait_until!(; $($cond)*)
    };
}

/// Run the body again and again until the duration has passed, for a state that must hold the
/// whole time, not just become true once. The body checks the state every time, e.g. with
/// `ensure!` and `?`, and sets its own pace, either by waiting for the next event it checks or by
/// sleeping between polls. Each poll runs to completion, also the one still running when the
/// duration ends, and its result counts.
///
/// `duration:` is required, and the only option.
///
/// ```ignore
/// loop_for_duration! { duration: 6 s;
///     let ticked_on = get_next_tick(&mut cursor, sri, ENTRY_TIMEOUT).await?;
///     ensure!(ticked_on == zid, "the cell ticks on {ticked_on}, not {zid}");
/// }
/// ```
#[macro_export]
macro_rules! loop_for_duration {
    (duration: $duration:tt $($duration_unit:ident)?; $($body:tt)*) => {{
        let end = $crate::__tokio::time::Instant::now()
            + $crate::__wait_duration!($duration $($duration_unit)?);
        while $crate::__tokio::time::Instant::now() < end {
            // `return Err(..)`, not `?`: it gives the async block the caller's error type
            let polled = async {
                { $($body)* }
                ::core::result::Result::Ok(())
            };
            if let ::core::result::Result::Err(err) = polled.await {
                return ::core::result::Result::Err(err);
            }
        }
    }};
    ($($body:tt)*) => {
        compile_error!("`loop_for_duration!` needs `duration:`, the time the state must hold")
    };
}

/// A duration option of the wait macros as a [`Duration`]: `10 ms`, `5 s` or a name. With
/// `or <default>;` first, an absent option gives `<default>`.
#[doc(hidden)]
#[macro_export]
macro_rules! __wait_duration {
    (or $default:path;) => {
        $default
    };
    (or $default:path; $($value:tt)+) => {
        $crate::__wait_duration!($($value)+)
    };
    ($n:literal ms) => {
        ::std::time::Duration::from_millis($n)
    };
    ($n:literal s) => {
        ::std::time::Duration::from_secs($n)
    };
    ($value:ident) => {
        $value
    };
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicBool, AtomicU32, Ordering},
        time::Duration,
    };

    #[tokio::test]
    async fn wait_for_value_returns_the_value_once_there_is_one() -> anyhow::Result<()> {
        let calls = AtomicU32::new(0);
        let found = wait_for_value! { what: "the third call", timeout: 5 s;
            let call = calls.fetch_add(1, Ordering::SeqCst);
            (call >= 2).then_some(call)
        }?;
        assert_eq!(found, 2);
        Ok(())
    }

    #[tokio::test]
    async fn wait_until_returns_true_once_condition_holds() -> anyhow::Result<()> {
        let calls = AtomicU32::new(0);
        let ok = wait_until! { poll: 10 ms, timeout: 5 s;
            calls.fetch_add(1, Ordering::SeqCst) >= 2
        };
        assert!(ok);
        assert!(calls.load(Ordering::SeqCst) >= 3);
        Ok(())
    }

    #[tokio::test]
    async fn wait_until_returns_false_on_timeout() -> anyhow::Result<()> {
        let ok = wait_until! { poll: 10 ms, timeout: 50 ms; false };
        assert!(!ok);
        Ok(())
    }

    #[tokio::test]
    async fn wait_until_cancels_a_poll_that_runs_into_the_timeout() -> anyhow::Result<()> {
        let ok = wait_until! { timeout: 50 ms;
            std::future::pending::<()>().await;
            true
        };
        assert!(!ok);
        Ok(())
    }

    #[tokio::test]
    async fn an_error_in_the_body_ends_the_caller() {
        async fn wait_on_a_failing_read() -> Result<bool, &'static str> {
            let ok = wait_until! { Err("the read failed")? };
            Ok(ok)
        }
        assert_eq!(wait_on_a_failing_read().await, Err("the read failed"));
    }

    #[tokio::test]
    async fn loop_for_duration_ends_with_the_first_error() {
        async fn check_three_times() -> anyhow::Result<()> {
            let mut calls = 0;
            loop_for_duration! { duration: 5 s;
                calls += 1;
                anyhow::ensure!(calls < 3, "call {calls} failed");
            }
            Ok(())
        }
        let checked = check_three_times().await;
        assert_eq!(
            checked.map_err(|err| err.to_string()),
            Err("call 3 failed".to_owned())
        );
    }

    #[tokio::test]
    async fn loop_for_duration_lets_the_last_poll_finish() -> anyhow::Result<()> {
        let finished = AtomicBool::new(false);
        loop_for_duration! { duration: 10 ms;
            tokio::time::sleep(Duration::from_millis(50)).await;
            finished.store(true, Ordering::SeqCst);
        }
        assert!(finished.load(Ordering::SeqCst));
        Ok(())
    }
}
