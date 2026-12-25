//! Request tracing for the console's request view. [`trace_start`] wraps the whole tenant stack,
//! [`trace_resolved`] runs right after the resolver step and [`trace_scoped`] right before the
//! handler, so a request's time splits into resolve, connect (pool, connection and the rest of the
//! group's middleware), handler and response. They only record instants: nothing here changes a
//! request or a response, and they are only in the stack while the console is mounted.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use laravel::http::{Next, Request, Response, middleware};

use super::central::flow::{self, Record};
use super::state::{lock, state};
use crate::middleware::TenantContext;

#[derive(Default)]
struct Marks {
    tenant: String,
    resolved: Option<Instant>,
    scoped: Option<Instant>,
    handled: Option<Instant>,
}

#[derive(Clone, Default)]
struct Trace(Arc<Mutex<Marks>>);

fn ms(from: Instant, to: Instant) -> f64 {
    to.saturating_duration_since(from).as_secs_f64() * 1000.0
}

/// Undoes [`flow::Flow::begin`] when the request is dropped before it finishes (a client that hung
/// up, or the framework's time limit), so the page never counts it as still running.
struct InFlight {
    state: Arc<super::state::ConsoleState>,
    host: String,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.state.flow.end(&self.host);
    }
}

#[middleware]
pub(crate) async fn trace_start(mut request: Request, next: Next) -> Response {
    let Ok(state) = state().await else {
        return next.run(request).await;
    };
    let started = Instant::now();
    let trace = Trace::default();
    let (host, path) = (
        request.host().to_string(),
        state.probes.masked(request.path()),
    );
    request.extensions_mut().insert(trace.clone());
    state.flow.begin(&host);
    let in_flight = InFlight {
        state: state.clone(),
        host: host.clone(),
    };
    let response = next.run(request).await;
    drop(in_flight);
    let done = Instant::now();
    let total = ms(started, done);
    let status = response.status().as_u16();
    let marks = lock(&trace.0);
    let stopped_at = match (marks.resolved, marks.scoped) {
        (None, _) => Some("resolve"),
        (Some(_), None) => Some("connect"),
        _ => None,
    };
    state.flow.push(Record {
        seq: 0,
        at_ms: 0.0,
        tenant: marks.tenant.clone(),
        host,
        path,
        status,
        ms: total,
        stages: [
            marks
                .resolved
                .map(|at| ms(started, at))
                .or_else(|| marks.resolved.is_none().then_some(total)),
            marks.resolved.zip(marks.scoped).map(|(a, b)| ms(a, b)),
            marks.scoped.zip(marks.handled).map(|(a, b)| ms(a, b)),
            marks.handled.map(|at| ms(at, done)),
        ],
        outcome: flow::outcome(status, total, !marks.tenant.is_empty()),
        stopped_at,
    });
    drop(marks);
    response
}

#[middleware]
pub(crate) async fn trace_resolved(request: Request, next: Next) -> Response {
    if let Some(trace) = request.extension::<Trace>() {
        let mut marks = lock(&trace.0);
        marks.resolved = Some(Instant::now());
        if let Some(context) = request.extension::<TenantContext>() {
            context.tenant().id.as_str().clone_into(&mut marks.tenant);
        }
    }
    next.run(request).await
}

#[middleware]
pub(crate) async fn trace_scoped(request: Request, next: Next) -> Response {
    let trace = request.extension::<Trace>().cloned();
    if let Some(trace) = &trace {
        lock(&trace.0).scoped = Some(Instant::now());
    }
    let response = next.run(request).await;
    if let Some(trace) = &trace {
        lock(&trace.0).handled = Some(Instant::now());
    }
    response
}
