use super::*;
use crate::central_console::directory::ConsoleEngine;

fn tenant(id: &str, engine: ConsoleEngine, status: &str) -> ConsoleTenant {
    ConsoleTenant {
        id: id.to_owned(),
        host: format!("{id}.test"),
        engine,
        status: status.to_owned(),
        database: id.to_owned(),
    }
}

#[test]
fn the_peer_is_active_another_tenant_and_on_the_same_engine_if_possible() {
    use ConsoleEngine::{MySql, Sqlite};
    let all = [
        tenant("a", Sqlite, "active"),
        tenant("b", Sqlite, "suspended"),
        tenant("m", MySql, "active"),
        tenant("c", Sqlite, "active"),
    ];
    assert_eq!(peer_of(&all[0], &all).id, "c");
    assert_eq!(peer_of(&all[3], &all).id, "a");
    assert_eq!(peer_of(&all[2], &all).id, "c", "no other MySQL tenant");
    assert_eq!(peer_of(&all[0], &all[..1]).id, "a", "alone");
}

#[test]
fn a_load_that_stopped_early_passes_with_its_note() {
    let body = json!({
        "tenant": "a", "errors": 0, "mismatches": 0, "done": 164, "requested": 500, "ok": 164,
        "stopped_early": true, "note": "stopped at 20 s after 164 of 500",
    });
    let row = stress_row("a", 200, &body, "", &mut Checks::default());
    assert_eq!(
        (&row["status"], &row["failed_ops"]),
        (&json!("pass"), &json!(0))
    );
    assert_eq!(row["passed_ops"], 164);
    assert!(
        row["note"]
            .as_str()
            .is_some_and(|n| n.contains("164 of 500"))
    );
}

#[test]
fn a_wrong_tenant_or_no_finished_operation_fails() {
    let wrong =
        json!({ "tenant": "a", "errors": 0, "mismatches": 1, "done": 9, "stopped_early": true });
    assert_eq!(
        stress_row("a", 200, &wrong, "", &mut Checks::default())["status"],
        "fail"
    );
    let none = json!({ "tenant": "a", "errors": 0, "mismatches": 0, "done": 0 });
    assert_eq!(
        stress_row("a", 200, &none, "", &mut Checks::default())["status"],
        "fail"
    );
    // Cut off by the server: nothing is reported as done, and nothing as failed operations.
    let row = stress_row("a", 503, &Value::Null, "timed out", &mut Checks::default());
    assert_eq!(
        (&row["status"], &row["done"], &row["failed_ops"]),
        (&json!("fail"), &json!(0), &json!(0))
    );
}
