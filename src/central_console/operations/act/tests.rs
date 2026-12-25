use super::*;

#[test]
fn a_message_is_decoded_and_a_broken_escape_is_kept() {
    assert_eq!(
        decoded("Back+at+10%3A30%2C+caf%C3%A9"),
        "Back at 10:30, café"
    );
    assert_eq!(decoded("100%"), "100%");
    assert_eq!(decoded("%zz"), "%zz");
}

#[test]
fn a_missing_tool_is_not_a_failure_and_its_folder_is_not_shown() {
    let row = backup_failed(BackupError::ToolMissing(
        "/opt/mysql/bin/mysqldump".to_owned(),
    ));
    assert_eq!(row["status"], "not_tested");
    let reason = row["reason"].as_str().expect("a reason");
    assert!(
        reason.contains("mysqldump") && !reason.contains("/opt"),
        "{reason}"
    );
    assert_eq!(backup_failed(BackupError::DatabaseInUse)["status"], "fail");
}
