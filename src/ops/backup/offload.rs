//! Runs blocking file and database work on its own thread, so an async worker never waits for it.
//! Needs no runtime, as the tool runner does.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use super::{BackupError, StopFlag};

/// Tells the work to give up: the caller was dropped, a signal came, or time is up.
pub(crate) struct Cancel {
    dropped: Arc<AtomicBool>,
    stop: Option<StopFlag>,
    timeout: Duration,
    /// `None`: a timeout past what the clock can count, so no deadline.
    deadline: Option<Instant>,
    /// The number of checks that pass before the work is stopped.
    #[cfg(test)]
    passes: Option<std::cell::Cell<u32>>,
}

impl Cancel {
    /// Ask between two pieces of work.
    pub(crate) fn check(&self) -> Result<(), BackupError> {
        #[cfg(test)]
        if let Some(left) = &self.passes {
            if left.get() == 0 {
                return Err(BackupError::Cancelled);
            }
            left.set(left.get() - 1);
        }
        let stopped = self.stop.as_ref().is_some_and(StopFlag::is_stopped);
        if stopped || self.dropped.load(Ordering::Relaxed) {
            return Err(BackupError::Cancelled);
        }
        if self.deadline.is_some_and(|at| Instant::now() >= at) {
            return Err(BackupError::Timeout(self.timeout));
        }
        Ok(())
    }

    /// Never asks the work to stop.
    #[cfg(all(test, feature = "sqlite"))]
    pub(crate) fn never() -> Self {
        Self {
            dropped: Arc::default(),
            stop: None,
            timeout: Duration::MAX,
            deadline: None,
            passes: None,
        }
    }

    /// Stops the work at the check after `passes` of them.
    #[cfg(all(test, feature = "sqlite"))]
    pub(crate) fn after(passes: u32) -> Self {
        Self {
            passes: Some(std::cell::Cell::new(passes)),
            ..Self::never()
        }
    }
}

type Slot<T> = Arc<Mutex<(Option<Result<T, BackupError>>, Option<Waker>)>>;

struct Handoff<T>(Slot<T>, Arc<AtomicBool>);

/// Dropping the future tells the thread to give up; it removes what it made by itself.
impl<T> Drop for Handoff<T> {
    fn drop(&mut self) {
        self.1.store(true, Ordering::Relaxed);
    }
}

impl<T> Future for Handoff<T> {
    type Output = Result<T, BackupError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match slot.0.take() {
            Some(result) => Poll::Ready(result),
            None => {
                slot.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

/// Runs `work` on a new thread and waits for it without blocking.
pub(crate) async fn offload<T: Send + 'static>(
    stop: Option<StopFlag>,
    timeout: Duration,
    work: impl FnOnce(&Cancel) -> Result<T, BackupError> + Send + 'static,
) -> Result<T, BackupError> {
    let slot: Slot<T> = Arc::new(Mutex::new((None, None)));
    let dropped = Arc::new(AtomicBool::new(false));
    let cancel = Cancel {
        dropped: dropped.clone(),
        stop,
        timeout,
        deadline: Instant::now().checked_add(timeout),
        #[cfg(test)]
        passes: None,
    };
    let worker = slot.clone();
    std::thread::Builder::new()
        .name("tenancy-pro-backup".to_owned())
        .spawn(move || {
            let run = std::panic::AssertUnwindSafe(|| cancel.check().and_then(|()| work(&cancel)));
            let result = std::panic::catch_unwind(run)
                .unwrap_or_else(|_| Err(BackupError::Io("backup thread panicked".to_owned())));
            let mut slot = worker.lock().unwrap_or_else(PoisonError::into_inner);
            slot.0 = Some(result);
            if let Some(waker) = slot.1.take() {
                waker.wake();
            }
        })
        .map_err(|e| BackupError::Io(e.kind().to_string()))?;
    Handoff(slot, dropped).await
}
