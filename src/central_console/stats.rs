//! Latency numbers and named checks, shared by the probes and the runners.

use serde_json::{Value, json};

const HISTOGRAM_BUCKETS: usize = 12;

/// Most operations one run may do, and most in flight at once.
pub(super) const MAX_N: usize = 2000;
pub(super) const MAX_C: usize = 64;

/// A value parsed and clamped to `1..=max`, or `default`.
pub(super) fn bounded(raw: Option<&str>, default: usize, max: usize) -> usize {
    raw.and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(default)
        .clamp(1, max)
}

/// Nearest-rank percentile of sorted values.
pub(super) fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (q * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

/// Two decimals.
pub(super) fn round(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn sorted(values: &[f64]) -> Vec<f64> {
    let mut out = values.to_vec();
    out.sort_by(f64::total_cmp);
    out
}

/// `{min, avg, p50, p95, p99, max}` of unsorted latencies in milliseconds; `null` for none, so an
/// empty measurement is never shown as 0 ms.
pub(super) fn latency(values: &[f64]) -> Value {
    let sorted = sorted(values);
    let (Some(min), Some(max)) = (sorted.first(), sorted.last()) else {
        return Value::Null;
    };
    json!({
        "min": round(*min),
        "avg": round(sorted.iter().sum::<f64>() / sorted.len() as f64),
        "p50": round(percentile(&sorted, 0.50)),
        "p95": round(percentile(&sorted, 0.95)),
        "p99": round(percentile(&sorted, 0.99)),
        "max": round(*max),
    })
}

/// Operations per second for `n` operations in `total_ms`.
pub(super) fn ops_per_sec(n: usize, total_ms: f64) -> f64 {
    if total_ms > 0.0 {
        round(n as f64 / (total_ms / 1000.0))
    } else {
        0.0
    }
}

/// One kind of operation (reads or writes) of a run that took `total_ms`.
pub(super) fn kind(values: &[f64], total_ms: f64) -> Value {
    json!({
        "count": values.len(),
        "ops_per_sec": ops_per_sec(values.len(), total_ms),
        "latency_ms": latency(values),
    })
}

/// Equal-width buckets from the fastest to the slowest operation, for latency bars.
pub(super) fn histogram(values: &[f64]) -> Value {
    let sorted = sorted(values);
    let (Some(&low), Some(&high)) = (sorted.first(), sorted.last()) else {
        return json!([]);
    };
    let width = ((high - low) / HISTOGRAM_BUCKETS as f64).max(f64::EPSILON);
    let mut counts = [0_usize; HISTOGRAM_BUCKETS];
    for value in &sorted {
        counts[(((value - low) / width) as usize).min(HISTOGRAM_BUCKETS - 1)] += 1;
    }
    let buckets: Vec<Value> = counts
        .iter()
        .enumerate()
        .map(|(i, count)| {
            json!({
                "from_ms": round(low + width * i as f64),
                "to_ms": round(low + width * (i + 1) as f64),
                "count": count,
            })
        })
        .collect();
    json!(buckets)
}

/// Named checks with details. `pass` is `true`, `false`, or `null` for a check that could not be
/// made here; a `null` never counts as passed.
#[derive(Default)]
pub(super) struct Checks(pub(super) Vec<Value>);

impl Checks {
    pub(super) fn add(&mut self, name: &str, pass: bool, detail: impl Into<String>) {
        self.0
            .push(json!({ "name": name, "pass": pass, "detail": detail.into() }));
    }

    /// Records a check that could not be made, with the reason.
    pub(super) fn skip(&mut self, name: &str, reason: impl Into<String>) {
        self.0
            .push(json!({ "name": name, "pass": null, "detail": reason.into() }));
    }

    /// At least one check was made, and none failed.
    pub(super) fn all_pass(&self) -> bool {
        self.0.iter().any(|check| check["pass"] == true)
            && self.0.iter().all(|check| check["pass"] != false)
    }

    /// `name: detail` of every failed check.
    pub(super) fn failed(&self) -> Vec<String> {
        self.0
            .iter()
            .filter(|c| c["pass"] == false)
            .map(|c| {
                let text = |key: &str| c[key].as_str().unwrap_or("?").to_owned();
                format!("{}: {}", text("name"), text("detail"))
            })
            .collect()
    }
}

/// Short text of an error, for a check's detail.
pub(super) fn brief(error: impl std::fmt::Display) -> String {
    error.to_string().chars().take(160).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_measurement_is_null_and_never_zero() {
        assert_eq!(latency(&[]), Value::Null);
        assert_eq!(kind(&[], 10.0)["latency_ms"], Value::Null);
        assert_eq!(latency(&[3.0, 1.0, 2.0])["p50"], 2.0);
        assert_eq!(histogram(&[]), json!([]));
    }

    #[test]
    fn a_check_that_was_not_made_is_neither_a_pass_nor_a_failure() {
        let mut checks = Checks::default();
        assert!(!checks.all_pass(), "no checks is not a pass");
        checks.skip("a", "no server");
        assert!(!checks.all_pass(), "only skipped checks is not a pass");
        checks.add("b", true, "ok");
        assert!(checks.all_pass() && checks.failed().is_empty());
        checks.add("c", false, "bad");
        assert!(!checks.all_pass());
        assert_eq!(checks.failed(), ["c: bad"]);
    }

    #[test]
    fn values_are_bounded() {
        assert_eq!(bounded(Some("5000"), 1, MAX_N), MAX_N);
        assert_eq!(bounded(Some("0"), 7, MAX_N), 1);
        assert_eq!(bounded(Some("x"), 7, MAX_N), 7);
        assert_eq!(bounded(None, 7, 3), 3);
    }
}
