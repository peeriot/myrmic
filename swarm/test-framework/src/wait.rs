//! Waiting for a state to show up, or to hold for a while: what a test checks in a swarm usually
//! settles some time after what caused it.

use std::time::Duration;

/// Default timeout for state-observation polling (runtime listed, SRI deployed, …).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default interval between condition polls.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// What [`wait_for`] fails with: the state it waited for didn't show up in time.
#[derive(Debug, thiserror::Error)]
#[error("timed out after {timeout:?} waiting for {what}")]
pub struct Timeout {
    /// what was waited for, e.g. "SRI `x` to show up in `cells status`"
    pub what: String,
    /// how long it waited
    pub timeout: Duration,
}

/// Poll `check` every [`DEFAULT_POLL_INTERVAL`] until it returns a value, and return that value.
/// Once `timeout` is up, fails with [`Timeout`], which names `what` was waited for.
///
/// This is for a state that has to settle before a test can read it, e.g. a node showing up in a
/// list. The check reads the state once: `Ok(Some(..))` with what the test needs from it,
/// `Ok(None)` while it isn't there yet, and an error when the read fails, which ends the wait with
/// that error. So the caller gets `Result<Result<T, E>, Timeout>`.
pub async fn wait_for<T, E, F, Fut>(
    timeout: Duration,
    what: &str,
    mut check: F,
) -> Result<Result<T, E>, Timeout>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<Option<T>, E>>,
{
    tokio::time::timeout(timeout, async {
        loop {
            if let Some(done) = check().await.transpose() {
                return done;
            }
            tokio::time::sleep(DEFAULT_POLL_INTERVAL).await;
        }
    })
    .await
    .map_err(|_| Timeout {
        what: what.to_owned(),
        timeout,
    })
}

/// Poll `condition` every `poll_interval` until it returns `true` or `timeout` elapses.
/// Returns whether the condition became true.
pub async fn wait_until<F, Fut>(
    timeout: Duration,
    poll_interval: Duration,
    mut condition: F,
) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    tokio::time::timeout(timeout, async {
        loop {
            if condition().await {
                return;
            }
            tokio::time::sleep(poll_interval).await;
        }
    })
    .await
    .is_ok()
}

/// Run `check` again and again until `duration` has passed, for a state that must hold the whole
/// time, not just become true once. `check` asserts on the state every time, and sets its own pace,
/// either by waiting for the next event it checks or by sleeping between polls. Ends with the first
/// error that `check` returns.
pub async fn check_throughout<E>(
    duration: Duration,
    mut check: impl AsyncFnMut() -> Result<(), E>,
) -> Result<(), E> {
    let end = tokio::time::Instant::now() + duration;
    while tokio::time::Instant::now() < end {
        check().await?;
    }
    Ok(())
}

/// Assert that an async condition becomes true within a timeout.
///
/// ```ignore
/// assert_eventually!(
///     Duration::from_secs(10),
///     matches!(myrmic.is_sri_deployed(&sri).await, Ok(true))
/// );
/// ```
#[macro_export]
macro_rules! assert_eventually {
    ($timeout:expr, $cond:expr $(, $($msg:tt)+)?) => {
        assert!(
            $crate::wait_until($timeout, $crate::wait::DEFAULT_POLL_INTERVAL, || async { $cond }).await
            $(, $($msg)+)?
        )
    };
}

#[cfg(test)]
mod tests {
    use std::{
        convert::Infallible,
        sync::atomic::{AtomicU32, Ordering},
        time::Duration,
    };

    use super::{check_throughout, wait_for, wait_until};

    #[tokio::test]
    async fn wait_for_returns_the_value_once_there_is_one() -> anyhow::Result<()> {
        let calls = AtomicU32::new(0);
        let found = wait_for(Duration::from_secs(5), "the third call", || async {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            Ok::<_, Infallible>((call >= 2).then_some(call))
        })
        .await??;
        assert_eq!(found, 2);
        Ok(())
    }

    #[tokio::test]
    async fn check_throughout_ends_with_the_first_error() {
        let mut calls = 0;
        let checked = check_throughout(Duration::from_secs(5), async || {
            calls += 1;
            if calls < 3 { Ok(()) } else { Err(calls) }
        })
        .await;
        assert_eq!(checked, Err(3));
    }

    #[tokio::test]
    async fn returns_true_once_condition_holds() {
        let calls = AtomicU32::new(0);
        let ok = wait_until(
            Duration::from_secs(5),
            Duration::from_millis(10),
            || async { calls.fetch_add(1, Ordering::SeqCst) >= 2 },
        )
        .await;
        assert!(ok);
        assert!(calls.load(Ordering::SeqCst) >= 3);
    }

    #[tokio::test]
    async fn returns_false_on_timeout() {
        let ok = wait_until(
            Duration::from_millis(50),
            Duration::from_millis(10),
            || async { false },
        )
        .await;
        assert!(!ok);
    }

    #[tokio::test]
    async fn assert_eventually_passes() {
        crate::assert_eventually!(Duration::from_secs(1), true);
    }
}
