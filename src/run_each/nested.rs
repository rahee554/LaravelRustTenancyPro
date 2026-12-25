//! Knows whether the code running now is inside a task of a run, so a nested run is refused.
//!
//! A flag of the thread, set only while a task's future is polled: the tasks of a run share the
//! caller's context, so a context value would be seen by the tasks beside it and by the caller.

use std::cell::Cell;
use std::future::{Future, poll_fn};
use std::pin::pin;

use crate::queue::TENANT_MARKER;

thread_local!(static IN_TASK: Cell<bool> = const { Cell::new(false) });

pub(super) fn in_task() -> bool {
    IN_TASK.get()
}

/// Whether the code runs inside one tenant's request, job or run.
pub(crate) fn inside_tenant() -> bool {
    let marked = laravel::context::Context::current().is_some()
        && laravel::context::get_hidden::<String>(TENANT_MARKER).is_some();
    marked || in_task()
}

/// Puts the flag back, also when the task panics.
struct Restore(bool);

impl Drop for Restore {
    fn drop(&mut self) {
        IN_TASK.set(self.0);
    }
}

/// `future`, marked as a task of a run while it is polled.
pub(super) async fn marked<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    poll_fn(|cx| {
        let _restore = Restore(IN_TASK.replace(true));
        future.as_mut().poll(cx)
    })
    .await
}
