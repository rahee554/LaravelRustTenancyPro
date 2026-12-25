//! Tests of `scrub.rs`.

use super::*;

/// Messages and the secret each one holds, of many shapes.
pub(crate) const LEAKS: [(&str, &str); 20] = [
    (
        "connect mysql://root:Sw0rdfish@db:3306/x failed",
        "Sw0rdfish",
    ),
    ("redis://:Sw0rdfish@cache refused", "Sw0rdfish"),
    ("pg://db/x?password=Sw0rdfish gone", "Sw0rdfish"),
    ("login failed, password: Sw0rdfish", "Sw0rdfish"),
    ("password was timeout", "was timeout"),
    ("secret is correct horse", "correct"),
    ("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.e30.abc", "eyJ"),
    ("Cookie: session=Zm9vYmFy; path=/", "Zm9vYmFy"),
    ("invalid token Zm9vYmFyZm9vYmFyZm9vYmFy", "Zm9vYmFy"),
    ("key AKIAIOSFODNN7EXAMPLE rejected", "AKIA"),
    ("SQL: insert into users values ('Sw0rdfish')", "Sw0rdfish"),
    ("select * from users where name = 'carol' failed", "carol"),
    ("Duplicate entry 'carol@example.com' for key", "carol"),
    ("cannot open C:\\Users\\carol\\key.pem", "carol"),
    ("cannot open /home/carol/.ssh/id_rsa", "carol"),
    ("body was {\"card\":\"4111111111111111\"}", "4111"),
    ("GET https://x.test/reset?code=918273 failed", "918273"),
    ("Access denied for user 'carol'@'10.1.2.3'", "10.1.2.3"),
    ("value hunter\u{202e}2\u{0}\u{1b}[31m bad", "hunter"),
    ("пароль Sw0rdfish", "Sw0rdfish"),
];

#[test]
fn no_secret_of_any_shape_is_kept() {
    for (message, secret) in LEAKS {
        let kept = scrub(message);
        assert!(!kept.contains(secret), "{message:?} -> {kept:?}");
    }
}

#[test]
fn quoted_values_and_names_are_gaps_even_when_every_word_is_listed() {
    for (message, hidden) in [
        ("patient 'May Grant' not found", &["May", "Grant"][..]),
        ("Duplicate entry 'owner' for key", &["owner"]),
        ("invalid token: open read write", &["open", "read", "write"]),
        ("pass was open", &["open"]),
        (
            "value \"owner\" and `source` rejected",
            &["owner", "source"],
        ),
        ("patient May Grant was not found", &["Grant"]),
        ("unclosed 'owner read write", &["owner", "read", "write"]),
        ("'password' was timeout", &["timeout"]),
        ("patient 'Иван Петров' not found", &["Иван", "Петров"]),
        ("user Δημήτρης missing", &["Δημήτρης"]),
        ("name “王 芳” not found", &["王", "芳"]),
        ("name «May Grant» not found", &["May", "Grant"]),
        (
            r#"value "a \" open read write \" b" rejected"#,
            &["open", "read", "write"],
        ),
        (
            r#"path "C:\dir\" for user "owner read" denied"#,
            &["owner", "read"],
        ),
        ("value ‘O’Brien open read’", &["open", "read"]),
        ("value ”open read write”", &["open", "read", "write"]),
        ("value ‚open read write‘", &["open", "read", "write"]),
        ("value ‹open read write›", &["open", "read", "write"]),
        ("user may grant", &["may", "grant"]),
        ("for J. Open", &["Open"]),
    ] {
        let kept = scrub(message);
        for word in hidden {
            assert!(!kept.contains(word), "{message:?} -> {kept:?}");
        }
    }
    assert_eq!(
        scrub("Connection lost. The server couldn't read it"),
        "Connection lost. The server couldn't read it"
    );
}

#[test]
fn ordinary_words_stay_and_the_rest_is_a_gap() {
    assert_eq!(
        scrub("Connection refused: could not connect to db-7.internal:3306."),
        "Connection refused: could not connect to …"
    );
    assert_eq!(
        scrub("SQLSTATE[23000] sql: insert"),
        "Database error SQLSTATE 23000. The text is not stored."
    );
    assert_eq!(scrub("   "), "(no message)");
    assert_eq!(
        scrub("<script>alert(1)</script>"),
        "The text is not stored."
    );
}

#[test]
fn a_trigger_is_a_gap_and_the_limit_holds_to_the_byte() {
    assert_eq!(scrub("invalid token abc"), "invalid …");
    let jobs = "job ".repeat(73);
    // 296 bytes of words and the four of the gap.
    let full = scrub(&format!("{jobs}open password x"));
    assert_eq!(full.len(), MESSAGE_LIMIT, "{full}");
    let near = scrub(&format!("{jobs}is token abc"));
    assert!(
        near.len() <= MESSAGE_LIMIT && !near.contains("token"),
        "{near}"
    );
}

#[test]
fn hostile_and_long_text_is_short_and_plain() {
    let long = format!("{}\u{202e}<b>\r\n", "failed job ".repeat(5_000));
    let kept = scrub(&long);
    assert!(kept.len() <= MESSAGE_LIMIT, "{}", kept.len());
    assert!(
        kept.chars()
            .all(|c| c == '…' || c.is_ascii_graphic() || c == ' ')
    );
    assert!(!kept.contains('<'));
}
