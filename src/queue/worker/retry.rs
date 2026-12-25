//! When a tenant job that could not start is tried again: the in-process wait for a full pool
//! budget, and the jittered delay of a release.
//!
//! The framework counts a release as an attempt (`laravel-rust-queue-0.5.0/src/queue/attempt.rs:118-121`)
//! and fails a job whose next reservation is past its `tries` before it runs (`worker.rs:439-450`,
//! default `tries` 1 at `worker.rs:22`). A middleware cannot read the job's `tries`
//! (`job.rs:378` is crate-private), so the wait comes first, and each release is logged.

use std::hash::{BuildHasher, RandomState};
use std::time::{Duration, Instant};

use laravel::queue::Attempt;

/// The longest a job waits in process for a full pool budget before it is released. Well under
/// the framework's 60 second attempt timeout (`worker.rs:24`); the job's reservation is renewed
/// by the worker's heartbeat meanwhile.
pub(super) const BUSY_WAIT: Duration = Duration::from_secs(2);

/// The first pause of the in-process wait. It doubles up to [`MAX_POLL`]. Each poll loads the
/// tenant again, so a tenant suspended during the wait is refused.
const FIRST_POLL: Duration = Duration::from_millis(100);
const MAX_POLL: Duration = Duration::from_millis(800);

/// The release delay after the first attempt. It doubles per attempt up to [`MAX_RELEASE`]; the
/// delay is random between half of that and all of it.
const FIRST_RELEASE: Duration = Duration::from_secs(5);
const MAX_RELEASE: Duration = Duration::from_secs(60);

/// The pauses of one in-process wait for a full budget.
pub(super) struct BusyWaits {
    deadline: Instant,
    poll: Duration,
}

impl BusyWaits {
    pub(super) fn start() -> Self {
        Self {
            deadline: Instant::now() + BUSY_WAIT,
            poll: FIRST_POLL,
        }
    }

    /// The next pause before polling again, or `None` once the wait is over.
    pub(super) fn next_pause(&mut self) -> Option<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        let pause = jittered(self.poll, random()).min(left);
        self.poll = (self.poll * 2).min(MAX_POLL);
        Some(pause)
    }
}

/// The delay of the release that ends attempt `number` (counting from 1), with `random` as the
/// jitter: between half and all of `FIRST_RELEASE * 2^(number - 1)`, capped at [`MAX_RELEASE`].
pub(super) fn release_delay(number: u32, random: u64) -> Duration {
    let doublings = number.saturating_sub(1).min(4);
    let ceiling = FIRST_RELEASE
        .saturating_mul(1 << doublings)
        .min(MAX_RELEASE);
    jittered(ceiling, random)
}

/// Between half of `ceiling` and all of it ("equal jitter"), chosen by `random`.
fn jittered(ceiling: Duration, random: u64) -> Duration {
    let half = ceiling / 2;
    let span = u64::try_from(half.as_millis()).unwrap_or(u64::MAX);
    half + Duration::from_millis(random % span.saturating_add(1))
}

/// A random number for jitter. Each `RandomState` has fresh keys (std seeds them per thread and
/// advances them per call); this needs spread, not secrecy.
fn random() -> u64 {
    RandomState::new().hash_one(Instant::now())
}

/// Releases the job for a jittered delay and logs it, and returns `true`; or returns `false` on
/// `sync`, which drops released jobs, so the caller fails the job instead. `reason` is fixed text.
pub(super) fn retry_later(attempt: &Attempt, reason: &'static str) -> bool {
    if attempt.connection() == "sync" {
        return false;
    }
    let delay = release_delay(attempt.number(), random());
    attempt.release(delay);
    tracing::warn!(
        target: "tenancy_pro::queue",
        job = attempt.name(),
        attempt = attempt.number(),
        delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
        "{reason}; tenant job released. The next run counts toward the job's `tries`: give tenant \
         jobs `tries` of at least 5 or a `retry_for`"
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_delays_double_per_attempt_within_equal_jitter_and_cap_at_a_minute() {
        let secs = |s: f64| Duration::from_secs_f64(s);
        let expected = [
            (1, 5.0),
            (2, 10.0),
            (3, 20.0),
            (4, 40.0),
            (5, 60.0),
            (9, 60.0),
        ];
        for (number, ceiling) in expected {
            assert_eq!(
                release_delay(number, 0),
                secs(ceiling / 2.0),
                "attempt {number}"
            );
            let top = release_delay(number, u64::MAX);
            assert!(
                top >= secs(ceiling / 2.0) && top <= secs(ceiling),
                "{number}: {top:?}"
            );
        }
        assert_eq!(
            release_delay(0, 0),
            release_delay(1, 0),
            "attempt 0 counts as 1"
        );
        assert_eq!(
            release_delay(u32::MAX, u64::MAX),
            release_delay(9, u64::MAX)
        );
    }

    #[test]
    fn release_delays_are_spread_not_fixed() {
        let delays: std::collections::HashSet<_> =
            (0..32).map(|_| release_delay(1, random())).collect();
        assert!(delays.len() > 1, "jitter varies the delay: {delays:?}");
    }

    #[test]
    fn busy_wait_pauses_grow_to_the_poll_cap_and_stay_within_the_wait() {
        let mut waits = BusyWaits::start();
        let pauses: Vec<_> = (0..6).map(|_| waits.next_pause().unwrap()).collect();
        assert!(
            pauses[0] >= FIRST_POLL / 2 && pauses[0] <= FIRST_POLL,
            "{pauses:?}"
        );
        assert!(pauses.iter().all(|p| *p <= MAX_POLL), "{pauses:?}");
        assert!(pauses[5] >= MAX_POLL / 2, "{pauses:?}");
        let mut over = BusyWaits {
            deadline: Instant::now(),
            poll: FIRST_POLL,
        };
        assert_eq!(over.next_pause(), None, "no pause once the wait is over");
    }
}
