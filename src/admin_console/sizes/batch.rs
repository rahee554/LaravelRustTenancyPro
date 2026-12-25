//! Runs a measurement over many tenants, at most `parallel` at once. The caller takes one result
//! at a time and stores it, so the central database never sees concurrent writes.

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;

use crate::backend::BoxFuture;
use crate::ops::backup::StopFlag;

type Start<T> = Box<dyn Fn(String) -> BoxFuture<'static, T> + Send>;

pub(crate) struct Batch<T> {
    waiting: std::vec::IntoIter<String>,
    running: FuturesUnordered<BoxFuture<'static, (String, T)>>,
    parallel: usize,
    start: Start<T>,
}

impl<T: Send + 'static> Batch<T> {
    pub(crate) fn new(
        ids: Vec<String>,
        parallel: usize,
        start: impl Fn(String) -> BoxFuture<'static, T> + Send + 'static,
    ) -> Self {
        Self {
            waiting: ids.into_iter(),
            running: FuturesUnordered::new(),
            parallel: parallel.max(1),
            start: Box::new(start),
        }
    }

    /// The next result; `None` when all are done. After `stop`, no further tenant is started.
    pub(crate) async fn next(&mut self, stop: &StopFlag) -> Option<(String, T)> {
        while self.running.len() < self.parallel && !stop.is_stopped() {
            let Some(id) = self.waiting.next() else {
                break;
            };
            let work = (self.start)(id.clone());
            self.running.push(Box::pin(async move { (id, work.await) }));
        }
        self.running.next().await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;

    #[laravel::test]
    async fn every_tenant_once_and_never_more_than_the_limit_at_once() {
        let now = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let (running, peak) = (now.clone(), most.clone());
        let ids: Vec<String> = (0..9).map(|n| n.to_string()).collect();
        let mut batch: Batch<()> = Batch::new(ids.clone(), 3, move |_| {
            let (running, peak) = (running.clone(), peak.clone());
            Box::pin(async move {
                peak.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                let pause = std::future::pending::<()>();
                let _ = laravel::task::timeout(Duration::from_millis(5), pause).await;
                running.fetch_sub(1, Ordering::SeqCst);
            })
        });
        let stop = StopFlag::default();
        let mut seen = Vec::new();
        while let Some((id, ())) = batch.next(&stop).await {
            seen.push(id);
        }
        seen.sort();
        assert_eq!(seen, ids);
        assert_eq!(most.load(Ordering::SeqCst), 3);
    }

    #[laravel::test]
    async fn after_a_stop_nothing_new_starts() {
        let ids: Vec<String> = (0..9).map(|n| n.to_string()).collect();
        let mut batch: Batch<()> = Batch::new(ids, 2, |_| Box::pin(async {}));
        let stop = StopFlag::default();
        assert!(batch.next(&stop).await.is_some());
        stop.stop();
        assert!(batch.next(&stop).await.is_some(), "the one already running");
        assert!(batch.next(&stop).await.is_none());
    }
}
