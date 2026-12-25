//! A check that runs once for a registered pool, before its first use.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use tokio::sync::Mutex;

use crate::identity::Refusal;

/// Shared by every lease of one registration of a pool. A new registration gets a new one.
#[derive(Default)]
pub(crate) struct PoolCheck {
    passed: AtomicBool,
    failures: AtomicU64,
    last: Mutex<Option<Refusal>>,
}

impl PoolCheck {
    /// Runs `check` unless it has passed. One caller at a time runs it. Callers that waited for a run
    /// that failed get its answer, so a server that does not answer is not asked by each of them in
    /// turn; the next caller asks again. A cancelled run counts as none.
    pub(crate) async fn once(
        &self,
        check: impl AsyncFnOnce() -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        if self.passed.load(Ordering::Acquire) {
            return Ok(());
        }
        let before = self.failures.load(Ordering::Acquire);
        let mut last = self.last.lock().await;
        if self.passed.load(Ordering::Acquire) {
            return Ok(());
        }
        if self.failures.load(Ordering::Acquire) != before
            && let Some(refusal) = *last
        {
            return Err(refusal);
        }
        match check().await {
            Ok(()) => {
                self.passed.store(true, Ordering::Release);
                Ok(())
            }
            Err(refusal) => {
                *last = Some(refusal);
                self.failures.fetch_add(1, Ordering::AcqRel);
                Err(refusal)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use futures_util::future::join_all;

    use super::*;

    #[laravel::test]
    async fn a_passed_check_never_runs_again() {
        let (check, runs) = (PoolCheck::default(), Cell::new(0));
        let run = || async {
            runs.set(runs.get() + 1);
            tokio::task::yield_now().await;
            Ok(())
        };
        let all = join_all((0..20).map(|_| check.once(run))).await;
        assert!(all.iter().all(Result::is_ok));
        assert_eq!(check.once(run).await, Ok(()));
        assert_eq!(runs.get(), 1);
    }

    #[laravel::test]
    async fn waiting_callers_share_a_failure_and_the_next_one_asks_again() {
        let (check, runs) = (PoolCheck::default(), Cell::new(0));
        let run = || async {
            runs.set(runs.get() + 1);
            tokio::task::yield_now().await;
            Err(Refusal::Unavailable)
        };
        let all = join_all((0..20).map(|_| check.once(run))).await;
        assert!(all.iter().all(|r| *r == Err(Refusal::Unavailable)));
        assert_eq!(runs.get(), 1);
        assert_eq!(
            check.once(async || Err(Refusal::Refused)).await,
            Err(Refusal::Refused)
        );
        assert_eq!(check.once(async || Ok(())).await, Ok(()));
        // It has passed, so this is not run.
        assert_eq!(check.once(async || Err(Refusal::Refused)).await, Ok(()));
    }

    #[laravel::test]
    async fn a_cancelled_run_leaves_the_check_open() {
        let check = PoolCheck::default();
        let stuck = check.once(async || {
            std::future::pending::<()>().await;
            Ok(())
        });
        let waited = std::time::Duration::from_millis(5);
        assert!(laravel::task::timeout(waited, stuck).await.is_err());
        assert_eq!(
            check.once(async || Err(Refusal::Refused)).await,
            Err(Refusal::Refused)
        );
    }
}
