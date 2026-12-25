//! What the worker process wrote down, compared with the jobs it was sent.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use crate::central_console::directory::ConsoleTenant;
use crate::central_console::probes::expected_database_name;
use crate::central_console::stats::Checks;

/// Every line the worker wrote, by job number.
pub(super) fn read(dir: &Path) -> BTreeMap<u32, Vec<Value>> {
    let mut out: BTreeMap<u32, Vec<Value>> = BTreeMap::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        for line in text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        {
            let job = line["job"].as_u64().and_then(|n| u32::try_from(n).ok());
            out.entry(job.unwrap_or(0)).or_default().push(line);
        }
    }
    out
}

/// A job that must run (in this tenant), or the misplaced one, which must not.
pub(super) struct Sent {
    pub job: u32,
    pub tenant: ConsoleTenant,
    pub misplaced: bool,
}

/// Compares what the worker wrote with what was sent.
pub(super) fn judge(
    sent: &[Sent],
    lines: &BTreeMap<u32, Vec<Value>>,
    ended: Result<(), String>,
) -> Value {
    let none = Vec::new();
    let mut checks = Checks::default();
    checks.add(
        "worker_finished",
        ended.is_ok(),
        ended
            .err()
            .unwrap_or_else(|| "it stopped by itself when the queues were empty".to_owned()),
    );
    let (mut ran, mut missing, mut twice, mut wrong) = (0, 0, 0, Vec::new());
    for job in sent.iter().filter(|job| !job.misplaced) {
        let done: Vec<&Value> = lines
            .get(&job.job)
            .unwrap_or(&none)
            .iter()
            .filter(|line| line["ran"] == true)
            .collect();
        match done.as_slice() {
            [] => missing += 1,
            [_] => ran += 1,
            _ => twice += 1,
        }
        let id = &job.tenant.id;
        for line in done {
            let expected = expected_database_name(job.tenant.engine, &job.tenant.database);
            let right = line["tenant"] == json!(id)
                && line["connection"] == json!(format!("tenant:{id}"))
                && line["database"]
                    .as_str()
                    .is_some_and(|d| d.eq_ignore_ascii_case(&expected));
            if !right {
                wrong.push(format!(
                    "job {} of {id} ran with {}",
                    job.job, line["connection"]
                ));
            }
        }
    }
    let total = sent.iter().filter(|job| !job.misplaced).count();
    checks.add(
        "every_job_ran_once",
        missing == 0 && twice == 0,
        format!("{ran} of {total} ran once, {missing} did not run, {twice} ran more than once"),
    );
    checks.add(
        "every_job_in_its_own_tenant",
        wrong.is_empty() && ran + twice > 0,
        wrong.first().cloned().unwrap_or_else(|| {
            "tenant, connection and open database matched for every job".to_owned()
        }),
    );
    for job in sent.iter().filter(|job| job.misplaced) {
        let seen = lines.get(&job.job).unwrap_or(&none);
        let refused = seen.iter().any(|line| {
            line["ran"] == false
                && line["reason"]
                    .as_str()
                    .is_some_and(|r| r.contains("another tenant"))
        });
        let ran = seen.iter().any(|line| line["ran"] == true);
        checks.add(
            "job_on_another_tenants_queue_refused",
            refused && !ran,
            if ran {
                "IT RAN".to_owned()
            } else if refused {
                "refused before its code ran".to_owned()
            } else {
                "no refusal was recorded".to_owned()
            },
        );
    }
    json!({ "pass": checks.all_pass(), "sent": total, "ran": ran + twice, "checks": checks.0 })
}
