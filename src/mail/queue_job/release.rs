//! How a tenant mail job ends when the tenant could not be loaded.
//!
//! A refusal that is temporary ([`JobRefusal::is_retryable`], a failed central lookup) releases
//! the job with a jittered delay, within the job's `tries`; on `sync`, which drops released jobs,
//! it fails the job. Any other refusal ends as the runtime's policy says. This is the rule of
//! `TenantJob` (`src/queue/worker.rs`), whose helper is private to that module.

use std::hash::{BuildHasher, RandomState};
use std::time::{Duration, Instant};

use laravel::queue::Attempt;

use crate::queue::{JobRefusal, RefusalAction};

const FIRST_RELEASE: Duration = Duration::from_secs(5);
const MAX_RELEASE: Duration = Duration::from_secs(60);

/// Ends the attempt for a refused tenant.
pub(super) fn refuse(attempt: &Attempt, refusal: JobRefusal) {
    if refusal.is_retryable() {
        if attempt.connection() == "sync" {
            attempt.fail(refusal);
            return;
        }
        let delay = release_delay(attempt.number(), random());
        attempt.release(delay);
        tracing::warn!(
            target: "tenancy_pro::mail",
            attempt = attempt.number(),
            delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            "tenant lookup failed; tenant mail job released"
        );
        return;
    }
    match refusal.action() {
        RefusalAction::Fail => attempt.fail(refusal),
        RefusalAction::Discard => attempt.delete(),
    }
}

/// Between half and all of `FIRST_RELEASE * 2^(number - 1)`, capped at `MAX_RELEASE`.
fn release_delay(number: u32, random: u64) -> Duration {
    let ceiling = FIRST_RELEASE
        .saturating_mul(1 << number.saturating_sub(1).min(4))
        .min(MAX_RELEASE);
    let half = ceiling / 2;
    let span = u64::try_from(half.as_millis()).unwrap_or(u64::MAX);
    half + Duration::from_millis(random % span.saturating_add(1))
}

fn random() -> u64 {
    RandomState::new().hash_one(Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_double_within_equal_jitter_and_cap_at_a_minute() {
        for (number, low, high) in [(1, 2500, 5000), (2, 5000, 10_000), (9, 30_000, 60_000)] {
            for random in [0, 1, 12_345, u64::MAX] {
                let ms = release_delay(number, random).as_millis();
                assert!((low..=high).contains(&ms), "{number}: {ms}");
            }
        }
    }
}
