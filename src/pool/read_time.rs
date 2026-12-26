//! Which of two tenant records was read later, without a clock on the wall.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};

/// The next moment of this process. Every process has its own pools, so it needs only its own.
static NEXT: AtomicU64 = AtomicU64::new(1);

fn moment() -> u64 {
    NEXT.fetch_add(1, Ordering::SeqCst)
}

/// When a tenant record was read from the central registry: some time between the two moments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReadTime {
    begun: u64,
    done: u64,
}

impl ReadTime {
    /// Runs `read` and notes when it began and ended.
    pub(crate) async fn of<F, Fut>(read: F) -> (Fut::Output, Self)
    where
        F: FnOnce() -> Fut,
        Fut: Future,
    {
        let begun = moment();
        let output = read().await;
        let done = moment();
        (output, Self { begun, done })
    }

    /// A record that counts as read just now.
    pub(crate) fn now() -> Self {
        let now = moment();
        Self {
            begun: now,
            done: now,
        }
    }

    /// Whether this read had ended when `other` began, so `other` saw the same row or a newer one.
    /// Of two reads that overlap, neither is before the other.
    pub(crate) fn is_before(self, other: Self) -> bool {
        self.done < other.begun
    }

    /// The one that began later.
    pub(crate) fn later(self, other: Self) -> Self {
        if self.begun < other.begun {
            other
        } else {
            self
        }
    }

    /// When it ended.
    pub(super) fn end(self) -> u64 {
        self.done
    }

    /// The one that ended later. Whatever began after that one ended is after both.
    pub(super) fn ended_last(self, other: Self) -> Self {
        if self.done < other.done { other } else { self }
    }

    #[cfg(test)]
    pub(super) fn between(begun: u64, done: u64) -> Self {
        Self { begun, done }
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::super::tests::{RecordingSink, id, tenant};
    use super::super::*;
    use super::*;
    use crate::tenant::Tenant;

    #[test]
    fn a_read_is_before_another_only_when_it_ended_first() {
        let first = ReadTime::now();
        let read = pin!(ReadTime::of(|| async {
            (ReadTime::now(), ReadTime::now())
        }));
        let polled = read.poll(&mut Context::from_waker(Waker::noop()));
        let Poll::Ready(((inner, second), outer)) = polled else {
            panic!("the read waits for nothing");
        };
        assert!(first.is_before(outer) && !outer.is_before(first));
        assert!(inner.is_before(second));
        for overlapping in [inner, second] {
            assert!(!overlapping.is_before(outer) && !outer.is_before(overlapping));
        }
    }

    /// Every pair of reads that saw the first login, then a read that saw another one: only a read
    /// that ended before one of them began is set aside. With the pool in use and idle.
    #[test]
    fn a_login_is_replaced_unless_a_later_read_saw_the_registered_one() {
        let times = || (1..6).flat_map(|begun| (begun..6).map(move |done| (begun, done)));
        let mut set_aside = 0;
        for (first, again) in times().flat_map(|a| times().map(move |b| (a, b))) {
            for (begun, done) in times() {
                for in_use in [false, true] {
                    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
                    let sink = Latest::default();
                    let read = |(begun, done)| ReadTime::between(begun, done);
                    let record = tenant("a");
                    drop(budget.acquire_read(&record, read(first), &sink).unwrap());
                    let lease = budget.acquire_read(&record, read(again), &sink).unwrap();
                    let lease = in_use.then_some(lease);
                    let mut other = record.clone();
                    other.database.username = "other".into();
                    let served = budget.acquire_read(&other, read((begun, done)), &sink);
                    assert!(served.is_ok());
                    let older = done < first.0.max(again.0);
                    let expected = if older { "app" } else { "other" };
                    let case = format!("{first:?} {again:?} {begun}..{done} in use: {in_use}");
                    assert_eq!(*sink.0.lock().unwrap(), expected, "{case}");
                    assert_eq!(budget.leases(&id("a")), 1 + u64::from(in_use), "{case}");
                    set_aside += u32::from(older);
                    drop(lease);
                }
            }
        }
        assert!(set_aside > 0);
    }

    /// The login registered last.
    #[derive(Default)]
    struct Latest(std::sync::Mutex<String>);

    impl ConnectionSink for Latest {
        fn register(&self, _name: &str, tenant: &Tenant, _max: u32) {
            self.0.lock().unwrap().clone_from(&tenant.database.username);
        }
        fn unregister(&self, _name: &str) {}
    }

    /// An older record that names another server is refused, with the pool in use and idle. It never
    /// gets the open pool and never replaces it.
    #[test]
    fn an_older_record_of_another_server_never_gets_the_open_pool() {
        for in_use in [false, true] {
            let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
            let sink = RecordingSink::default();
            let lease = budget.acquire(&tenant("a"), &sink).unwrap();
            let lease = in_use.then_some(lease);
            let mut other = tenant("a");
            other.database.host = "db2.internal".into();
            let got = budget.acquire_read(&other, ReadTime::between(0, 0), &sink);
            assert_eq!(got.err(), Some(PoolError::SettingsChanged), "{in_use}");
            assert_eq!(sink.events.lock().unwrap().len(), 1, "in use: {in_use}");
            drop(lease);
        }
    }
}
