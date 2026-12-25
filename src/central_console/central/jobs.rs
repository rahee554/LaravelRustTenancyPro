//! Runs as background jobs, so the browser never holds a long request open: it allows six
//! connections per server, and a few long runs would block the page's own live updates. A start
//! answers at once with a job number, which the page polls.
//!
//! At most [`ConsoleOptions::with_max_jobs`](crate::central_console::ConsoleOptions::with_max_jobs)
//! jobs run at once. A start over the limit is refused with 429, and the page tries it again.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use laravel::http::{IntoResponse, Json, Request, Response};
use serde_json::{Value, json};

use crate::central_console::state::{ConsoleState, lock, query, state};

/// Finished jobs kept for a page that has not read them yet; the oldest go first.
const MAX_FINISHED: usize = 256;

/// What a running job shares with the page: a stop flag and its progress.
#[derive(Default)]
pub(crate) struct Handle {
    pub cancel: AtomicBool,
    progress: Mutex<Value>,
}

impl Handle {
    /// Replaces what the page shows while the job runs.
    pub(crate) fn progress(&self, value: Value) {
        *lock(&self.progress) = value;
    }
}

enum State {
    Running(Arc<Handle>),
    Finished(Value),
}

/// A run and the operator who started it. Nobody else is told that it is there.
struct Job {
    owner: String,
    state: State,
}

impl Job {
    const fn runs(&self) -> bool {
        matches!(self.state, State::Running(_))
    }
}

#[derive(Default)]
struct Inner {
    next: u64,
    jobs: BTreeMap<u64, Job>,
}

/// The jobs of one application.
pub(crate) struct Jobs {
    max: usize,
    inner: Mutex<Inner>,
}

impl Jobs {
    pub(crate) fn new(max: usize) -> Self {
        Self {
            max,
            inner: Mutex::default(),
        }
    }

    /// Reserves a job of `owner`, or `None` when the limit is reached.
    fn reserve(&self, owner: &str) -> Option<(u64, Arc<Handle>)> {
        let mut inner = lock(&self.inner);
        if inner.jobs.values().filter(|job| job.runs()).count() >= self.max {
            return None;
        }
        while inner.jobs.len() >= self.max + MAX_FINISHED {
            let oldest = inner
                .jobs
                .iter()
                .find(|(_, job)| !job.runs())
                .map(|(id, _)| *id)?;
            inner.jobs.remove(&oldest);
        }
        inner.next += 1;
        let (id, handle) = (inner.next, Arc::new(Handle::default()));
        let job = Job {
            owner: owner.to_owned(),
            state: State::Running(handle.clone()),
        };
        inner.jobs.insert(id, job);
        Some((id, handle))
    }

    /// The refusal of a start, while every place is taken.
    pub(crate) fn busy(&self) -> Option<Response> {
        let inner = lock(&self.inner);
        let full = inner.jobs.values().filter(|job| job.runs()).count() >= self.max;
        full.then(|| refused(self.max))
    }

    /// How many runs were ever started.
    #[cfg(test)]
    pub(crate) fn started(&self) -> u64 {
        lock(&self.inner).next
    }

    fn finish(&self, id: u64, row: Value) {
        if let Some(job) = lock(&self.inner).jobs.get_mut(&id) {
            job.state = State::Finished(row);
        }
    }

    /// `{done: false, progress}`, or `{done: true, row}` once; the job is then forgotten. A job of
    /// another operator is answered like one that never was, and stays.
    fn read(&self, id: u64, owner: &str) -> Value {
        let mut inner = lock(&self.inner);
        let own = inner.jobs.get(&id).filter(|job| job.owner == owner);
        let row = match own.map(|job| &job.state) {
            Some(State::Running(handle)) => {
                return json!({ "done": false, "progress": *lock(&handle.progress) });
            }
            Some(State::Finished(row)) => row.clone(),
            None => return json!({ "done": true, "row": failed(&format!("unknown job {id}")) }),
        };
        inner.jobs.remove(&id);
        json!({ "done": true, "row": row })
    }

    /// Asks one job of `owner`, or all of them, to stop. Returns how many were asked.
    fn stop(&self, id: Option<u64>, owner: &str) -> usize {
        let inner = lock(&self.inner);
        let mut asked = 0;
        for (number, job) in &inner.jobs {
            if let State::Running(handle) = &job.state
                && job.owner == owner
                && id.is_none_or(|id| id == *number)
            {
                handle.cancel.store(true, Ordering::Relaxed);
                asked += 1;
            }
        }
        asked
    }
}

fn refused(running: usize) -> Response {
    Json(json!({ "busy": true, "running": running }))
        .into_response()
        .with_status(429)
}

/// The row of a run that could not give one.
pub(crate) fn failed(reason: &str) -> Value {
    json!({ "status": "fail", "failures": [reason] })
}

/// Finishes the job with a failure when its task ends without a row (a panic).
struct Finisher {
    state: Arc<ConsoleState>,
    id: u64,
    row: Option<Value>,
}

impl Drop for Finisher {
    fn drop(&mut self) {
        let row = self.row.take();
        let row = row.unwrap_or_else(|| failed("the run stopped without a result"));
        self.state.jobs.finish(self.id, row);
    }
}

/// Starts `work` in the background for `owner`, the signed-in operator, and answers `{"job": id}`, or
/// 429 when too many run already.
pub(crate) fn spawn<F, Fut>(state: Arc<ConsoleState>, owner: &str, work: F) -> Response
where
    F: FnOnce(Arc<ConsoleState>, Arc<Handle>) -> Fut + Send + 'static,
    Fut: Future<Output = Value> + Send + 'static,
{
    let Some((id, handle)) = state.jobs.reserve(owner) else {
        return refused(state.jobs.max);
    };
    let finisher = Finisher {
        state: state.clone(),
        id,
        row: None,
    };
    laravel::task::spawn(async move {
        // The whole value, not only its field: it reports the job when this task ends.
        let mut finisher = finisher;
        finisher.row = Some(work(state, handle).await);
    });
    Json(json!({ "job": id })).into_response()
}

/// `GET /tests/api/job?id=`.
pub(crate) async fn show(request: &Request, owner: &str) -> laravel::Result<Json<Value>> {
    let id = query(request, "id").and_then(|v| v.parse().ok());
    Ok(Json(state().await?.jobs.read(id.unwrap_or(0), owner)))
}

/// `POST /tests/api/stop[?id=]`: stops one run of this operator, or all of them, after the operations
/// in flight.
pub(crate) async fn stop(request: &Request, owner: &str) -> laravel::Result<Json<Value>> {
    let id = query(request, "id").and_then(|v| v.parse().ok());
    Ok(Json(
        json!({ "stopping": state().await?.jobs.stop(id, owner) }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_over_the_limit_is_refused_until_one_finishes() {
        let jobs = Jobs::new(2);
        let (first, _) = jobs.reserve("ann").expect("room");
        let (_second, handle) = jobs.reserve("ann").expect("room");
        assert!(jobs.reserve("ann").is_none(), "two is the limit");
        assert_eq!(jobs.busy().map(|r| r.status().as_u16()), Some(429));
        handle.progress(json!({ "done": 3 }));
        assert_eq!(jobs.read(2, "ann")["progress"]["done"], 3);
        jobs.finish(first, json!({ "status": "pass" }));
        assert!(jobs.busy().is_none());
        assert!(jobs.reserve("ann").is_some());
        assert_eq!(jobs.read(first, "ann")["row"]["status"], "pass");
        // Read once, then forgotten.
        assert_eq!(jobs.read(first, "ann")["row"]["status"], "fail");
    }

    #[test]
    fn unread_results_are_bounded_and_running_jobs_are_never_dropped() {
        let jobs = Jobs::new(2);
        let (kept, _) = jobs.reserve("ann").expect("room");
        for _ in 0..MAX_FINISHED * 2 {
            let (id, _) = jobs.reserve("ann").expect("room");
            jobs.finish(id, json!({}));
        }
        assert!(lock(&jobs.inner).jobs.len() <= MAX_FINISHED + 2);
        assert_eq!(jobs.read(kept, "ann")["done"], false);
    }

    #[test]
    fn stopping_names_one_job_or_all() {
        let jobs = Jobs::new(4);
        let (one, first) = jobs.reserve("ann").expect("room");
        let (_, second) = jobs.reserve("ann").expect("room");
        assert_eq!(jobs.stop(Some(one), "ann"), 1);
        assert!(first.cancel.load(Ordering::Relaxed));
        assert!(!second.cancel.load(Ordering::Relaxed));
        assert_eq!(jobs.stop(None, "ann"), 2);
    }

    #[test]
    fn a_job_of_another_operator_is_unknown_and_stays() {
        let jobs = Jobs::new(4);
        let (id, handle) = jobs.reserve("ann").expect("room");
        handle.progress(json!({ "done": 3 }));
        let unknown =
            |id: u64| json!({ "done": true, "row": failed(&format!("unknown job {id}")) });
        assert_eq!(jobs.read(99, "bob"), unknown(99));
        assert_eq!(jobs.read(id, "bob"), unknown(id));
        assert_eq!((jobs.stop(Some(id), "bob"), jobs.stop(None, "bob")), (0, 0));
        assert!(!handle.cancel.load(Ordering::Relaxed));
        jobs.finish(id, json!({ "status": "pass" }));
        assert_eq!(jobs.read(id, "bob"), unknown(id));
        assert_eq!(jobs.read(id, "ann")["row"]["status"], "pass");
    }
}
