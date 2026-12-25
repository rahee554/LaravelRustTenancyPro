use super::*;

fn sent(job: u32, id: &str, misplaced: bool) -> Sent {
    Sent {
        job,
        misplaced,
        tenant: ConsoleTenant {
            id: id.to_owned(),
            host: format!("{id}.test"),
            engine: ConsoleEngine::Sqlite,
            status: "active".to_owned(),
            database: id.to_owned(),
        },
    }
}

fn line(job: u32, id: &str) -> Value {
    json!({ "job": job, "ran": true, "tenant": id, "connection": format!("tenant:{id}"), "database": format!("{id}.sqlite") })
}

fn refusal(job: u32) -> Value {
    json!({ "job": job, "ran": false, "reason": "job refused: queue belongs to another tenant" })
}

fn pass(lines: &[Value]) -> bool {
    let mut by_job: BTreeMap<u32, Vec<Value>> = BTreeMap::new();
    for line in lines {
        let job = line["job"].as_u64().expect("a number") as u32;
        by_job.entry(job).or_default().push(line.clone());
    }
    let jobs = [sent(1, "a", false), sent(2, "b", false), sent(3, "a", true)];
    judge(&jobs, &by_job, Ok(()))["pass"] == true
}

#[test]
fn only_every_job_once_in_its_own_tenant_and_a_refusal_pass() {
    assert!(pass(&[line(1, "a"), line(2, "b"), refusal(3)]));
    assert!(!pass(&[line(1, "a"), refusal(3)]), "one job is missing");
    assert!(
        !pass(&[line(1, "a"), line(1, "a"), line(2, "b"), refusal(3)]),
        "ran twice"
    );
    assert!(
        !pass(&[line(1, "b"), line(2, "b"), refusal(3)]),
        "wrong tenant"
    );
    assert!(!pass(&[line(1, "a"), line(2, "b")]), "no refusal recorded");
    assert!(
        !pass(&[line(1, "a"), line(2, "b"), line(3, "a")]),
        "the misplaced job ran"
    );
}

#[test]
fn a_worker_that_failed_is_a_failure() {
    let lines = BTreeMap::from([(1, vec![line(1, "a")])]);
    assert_eq!(
        judge(&[sent(1, "a", false)], &lines, Err("ended".to_owned()))["pass"],
        false
    );
}
