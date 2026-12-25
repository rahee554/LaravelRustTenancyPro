use super::*;

fn body(count: usize, right: bool) -> Value {
    json!({
        "tenant": "tenant1", "samples_ms": vec![1.0; count], "ops_per_sec": 10.0, "gave_up": 2,
        "errors": 0, "wrong_tenant": 0, "rows": { "right": right }, "counter": { "right": true },
    })
}

#[test]
fn deleting_always_runs_last_and_unknown_names_are_ignored() {
    assert_eq!(chosen("delete,read,drop"), [Work::Read, Work::Delete]);
    assert!(chosen("").is_empty());
}

#[test]
fn tenants_of_one_engine_add_up_and_giving_up_is_no_failure() {
    let row = together(
        ConsoleEngine::Sqlite,
        Work::Insert,
        &[body(3, true), body(2, true)],
    );
    assert_eq!(
        (&row["count"], &row["ops_per_sec"], &row["gave_up"]),
        (&json!(5), &json!(20.0), &json!(4))
    );
    assert!(problems(&row).is_empty(), "{:?}", problems(&row));
}

#[test]
fn a_table_that_does_not_add_up_or_did_nothing_fails() {
    let row = together(
        ConsoleEngine::Sqlite,
        Work::Insert,
        &[body(3, true), body(2, false)],
    );
    assert_eq!(problems(&row).len(), 1);
    assert_eq!(
        problems(&together(
            ConsoleEngine::Sqlite,
            Work::Read,
            &[body(0, true)]
        ))
        .len(),
        1
    );
}

#[test]
fn a_table_left_behind_fails_the_run() {
    let row = with_dropped(
        json!({ "status": "pass", "failures": [] }),
        &["no".to_owned()],
    );
    assert_eq!(row["status"], "fail");
    assert_eq!(
        with_dropped(json!({ "status": "pass" }), &[])["dropped"],
        true
    );
}
