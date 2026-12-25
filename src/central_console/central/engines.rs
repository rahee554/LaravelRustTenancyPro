//! The databases side by side: the same reads, writes and mix against one tenant of each engine,
//! in alternating rounds, with the settings that decide what a save costs, and facts about how
//! tenants are kept apart. Facts, not a score.

use std::sync::Arc;

use laravel::http::{Request, Response};
use serde_json::{Value, json};

use super::client::Target;
use super::jobs::{self, Handle, failed};
use super::{ops, tenants};
use crate::central_console::directory::{ConsoleEngine, ConsoleTenant};
use crate::central_console::state::{ConsoleState, query, state};
use crate::central_console::stats::{self, bounded};

const MODES: [&str; 3] = ["read", "write", "mixed"];
const MAX_ROUNDS: usize = 6;

/// `POST /tests/api/engines?n=&c=&rounds=`.
pub(crate) async fn start(request: &Request, owner: &str) -> laravel::Result<Response> {
    let n = bounded(query(request, "n"), 100, 500);
    let c = bounded(query(request, "c"), 4, 32);
    let rounds = bounded(query(request, "rounds"), 3, MAX_ROUNDS);
    let target = Target::of(request);
    Ok(jobs::spawn(state().await?, owner, move |state, handle| {
        compare(state, handle, target, n, c, rounds)
    }))
}

/// Everything measured for one engine.
struct Side {
    tenant: ConsoleTenant,
    facts: Value,
    skipped: Option<String>,
    /// Per mode: every latency, the time spent, operations asked for and done, errors, wrong reads.
    modes: [Tally; 3],
}

#[derive(Default)]
struct Tally {
    samples: Vec<f64>,
    busy_ms: f64,
    requested: u64,
    errors: u64,
    wrong: u64,
}

impl Tally {
    fn add(&mut self, row: &Value) {
        let number = |key: &str| row[key].as_u64().unwrap_or(0);
        let samples = row["samples_ms"].as_array().into_iter().flatten();
        self.samples.extend(samples.filter_map(Value::as_f64));
        self.busy_ms += row["total_ms"].as_f64().unwrap_or(0.0);
        self.requested += number("requested");
        self.errors += number("errors");
        self.wrong += number("wrong_tenant");
    }

    fn show(&self) -> Value {
        if self.samples.is_empty() {
            return json!({ "measured": false, "errors": self.errors });
        }
        json!({
            "measured": true,
            "requested": self.requested, "done": self.samples.len(),
            "stopped_early": (self.samples.len() as u64) < self.requested,
            "ops_per_sec": stats::ops_per_sec(self.samples.len(), self.busy_ms),
            "latency_ms": stats::latency(&self.samples),
            "errors": self.errors, "wrong_tenant": self.wrong,
        })
    }
}

async fn compare(
    state: Arc<ConsoleState>,
    handle: Arc<Handle>,
    target: Target,
    n: usize,
    c: usize,
    rounds: usize,
) -> Value {
    let all = match tenants::all(&state).await {
        Ok(all) => all,
        Err(error) => return failed(&format!("the tenants could not be read: {error}")),
    };
    let mut sides = Vec::new();
    let mut missing = Vec::new();
    for engine in [
        ConsoleEngine::Sqlite,
        ConsoleEngine::MySql,
        ConsoleEngine::Postgres,
    ] {
        let mut own = all
            .iter()
            .filter(|t| t.engine == engine && tenants::servable(t));
        let Some(tenant) = own.next() else {
            missing.push(json!({ "engine": engine, "reason": "no active tenant on this engine" }));
            continue;
        };
        let peer = own.next().map_or("", |t| t.id.as_str());
        let path = format!("{}/peer-access?peer={peer}", state.probes.api);
        let reply = target.post(&tenant.host, &path, &[]).await;
        let facts = reply.json.clone().filter(|_| reply.status == 200);
        sides.push(Side {
            tenant: tenant.clone(),
            skipped: facts
                .is_none()
                .then(|| format!("HTTP {}: {}", reply.status, reply.snippet())),
            facts: facts.unwrap_or(Value::Null),
            modes: Default::default(),
        });
    }
    for round in 0..rounds {
        for (at, mode) in MODES.iter().enumerate() {
            // Every other round goes the other way round, so no engine always runs first.
            let mut order: Vec<usize> = (0..sides.len()).collect();
            if round % 2 == 1 {
                order.reverse();
            }
            for side in order {
                if handle.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let side = &mut sides[side];
                if side.skipped.is_some() {
                    continue;
                }
                handle.progress(json!({ "round": round + 1, "rounds": rounds, "now": side.tenant.engine, "mode": mode }));
                let path = format!("{}/database?mode={mode}&n={n}&c={c}", state.probes.api);
                let reply = target.post(&side.tenant.host, &path, &[]).await;
                if let Some(reason) = ops::skipped(&reply) {
                    side.skipped = Some(reason);
                } else if let Some(row) = reply.json.as_ref().filter(|r| r["done"].is_u64()) {
                    side.modes[at].add(row);
                } else {
                    side.modes[at].errors += 1;
                }
            }
        }
    }
    let engines: Vec<Value> = sides.iter().map(show).collect();
    let bad = sides
        .iter()
        .any(|side| side.modes.iter().any(|m| m.errors + m.wrong > 0));
    json!({
        "status": if bad { "fail" } else if sides.is_empty() { "not_tested" } else { "pass" },
        "n": n, "c": c, "rounds": rounds,
        "engines": engines, "missing": missing,
        "verdict": verdict(&engines),
        "failures": if bad { vec!["at least one operation failed; see the table"] } else { Vec::new() },
    })
}

fn show(side: &Side) -> Value {
    let modes: serde_json::Map<String, Value> = MODES
        .iter()
        .zip(&side.modes)
        .map(|(mode, tally)| ((*mode).to_owned(), tally.show()))
        .collect();
    json!({
        "engine": side.tenant.engine, "tenant": side.tenant.id,
        "driver": side.facts["driver"], "version": side.facts["version"],
        "durability": side.facts["durability"], "facts": side.facts["facts"],
        "speed": modes, "speed_skipped": side.skipped,
    })
}

/// What the numbers say, always with the settings they were measured under. No engine is called
/// the fastest: the result is of these servers, on this disk, with these settings.
fn verdict(engines: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    for mode in ["read", "write"] {
        let speed = |e: &Value| e["speed"][mode]["ops_per_sec"].as_f64();
        let mut measured: Vec<&Value> = engines.iter().filter(|e| speed(e).is_some()).collect();
        if measured.len() < 2 {
            continue;
        }
        measured.sort_by(|a, b| speed(b).unwrap_or(0.0).total_cmp(&speed(a).unwrap_or(0.0)));
        let list: Vec<String> = measured
            .iter()
            .map(|e| {
                let name = e["driver"].as_str().unwrap_or("?");
                let rate = speed(e).unwrap_or(0.0);
                if mode == "read" {
                    return format!("{name} {rate:.0}");
                }
                let settings = e["durability"].as_array().into_iter().flatten();
                let settings: Vec<String> = settings
                    .map(|s| {
                        let text = |key: &str| s[key].as_str().unwrap_or("?").to_owned();
                        format!("{} {}", text("name"), text("value"))
                    })
                    .collect();
                format!("{name} {rate:.1} ({})", settings.join(", "))
            })
            .collect();
        let what = if mode == "read" { "Reads" } else { "Saves" };
        out.push(format!("{what} per second here: {}.", list.join(", ")));
    }
    if out.is_empty() {
        out.push(
            "Fewer than two databases could be measured, so there is nothing to compare."
                .to_owned(),
        );
    }
    let opened = engines
        .iter()
        .filter(|e| e["facts"]["opens_other_tenant"]["answer"] == "yes");
    for engine in opened {
        let name = engine["driver"].as_str().unwrap_or("?");
        out.push(format!(
            "On {name} a tenant's login OPENED another tenant's database."
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verdict_shows_settings_and_names_no_winner() {
        let engine = |driver: &str, read: Option<f64>, write: Option<f64>| {
            json!({
                "driver": driver,
                "durability": [{ "name": "fsync", "value": "on" }],
                "speed": { "read": { "ops_per_sec": read }, "write": { "ops_per_sec": write } },
                "facts": { "opens_other_tenant": { "answer": "no" } },
            })
        };
        let both = [
            engine("mysql", Some(900.0), Some(1.3)),
            engine("sqlite", Some(5000.0), Some(80.0)),
        ];
        let text = verdict(&both).join(" ");
        assert!(text.contains("sqlite 5000, mysql 900"), "{text}");
        assert!(text.contains("mysql 1.3 (fsync on)"), "{text}");
        assert!(!text.contains("fastest"), "{text}");
        let one = verdict(&both[..1]);
        assert!(one[0].contains("nothing to compare"), "{one:?}");
    }

    #[test]
    fn an_engine_without_samples_is_not_measured_instead_of_zero() {
        let row = Tally::default().show();
        assert_eq!(row["measured"], false);
        assert!(row.get("ops_per_sec").is_none());
    }
}
