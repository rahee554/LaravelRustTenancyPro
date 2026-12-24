//! BACKUP-001 round 8: the scanner must end a statement at the byte where the `mysql` client does.
//! [`port`] holds the line parser of the client; the tests compare it with [`Lexer`] on fixed and on
//! generated input.

use super::super::lex::Lexer;
use super::super::tok::{Event, Tok};

mod port;

use port::{Client, FAMILIES, Family, Mark};

/// The tokens of one statement. The client drops a CR before a line end on Windows and a backslash at
/// a line end in a string, which changes the text but not where it ends.
type Toks = Vec<Tok>;

fn plain(tok: Tok) -> Tok {
    match tok {
        Tok::Str { text, long } => Tok::Str {
            text: text.replace("\r\n", "\n").replace("\\\n", "\n"),
            long,
        },
        Tok::Quoted(name) => Tok::Quoted(name.replace("\r\n", "\n")),
        other => other,
    }
}

/// The marks the lexer reports and the tokens of each statement, or `None` when it refuses the text.
fn lexer(text: &[u8]) -> Option<(Vec<Mark>, Vec<Toks>)> {
    let (mut lexer, mut events) = (Lexer::new(), Vec::new());
    let (mut marks, mut statements, mut toks) = (Vec::new(), Vec::new(), Vec::new());
    let mut take = |at: usize, events: &mut Vec<Event>| {
        for event in events.drain(..) {
            match event {
                Event::End => {
                    marks.push(Mark::End(at));
                    statements.push(std::mem::take(&mut toks));
                }
                Event::Block(true) => marks.push(Mark::Delimiter(at, b";;".to_vec())),
                Event::Block(false) => marks.push(Mark::Delimiter(at, b";".to_vec())),
                Event::Tok(tok) => toks.push(plain(tok)),
                Event::Comment(_) => {}
            }
        }
    };
    for (at, b) in text.iter().enumerate() {
        lexer.step(*b, &mut events).ok()?;
        take(at, &mut events);
    }
    lexer.finish(&mut events).ok()?;
    take(text.len(), &mut events);
    toks.is_empty().then_some((marks, statements))
}

/// The tokens of a statement as it was sent.
fn sent(statement: &[u8]) -> Option<Toks> {
    // The line end is only for a statement that ends in a comment.
    [&b";;\n"[..], b"\n;;\n"].iter().find_map(|end| {
        let text = [b"DELIMITER ;;\n", statement, end].concat();
        lexer(&text).and_then(|(_, mut statements)| statements.pop())
    })
}

/// The texts that got past round 7: the client ends a statement, or reads a command, where the
/// scanner saw a string or a comment.
#[test]
fn what_the_client_reads_differently_is_refused() {
    use Family::{MariaDb, Mysql80, Mysql84};
    let drop = "DROP DATABASE other;";
    for (text, family) in [
        (
            format!("INSERT INTO t VALUES (1 --- '\n1); {drop} -- ');\n"),
            Mysql84,
        ),
        (
            format!("INSERT INTO t VALUES (1 --- '\n1); {drop} -- ');\n"),
            MariaDb,
        ),
        (
            format!("INSERT INTO t VALUES (1 /* /*! */ '*/ ); {drop} -- ');\n"),
            Mysql80,
        ),
        (format!("/*! SELECT 1 */*'*/; {drop} -- ';\n"), Mysql84),
        (
            format!("/*! CREATE VIEW v AS SELECT 1 */\nDELIMITER // '\n{drop}//\n';\n"),
            Mysql84,
        ),
        (
            format!("/*! CREATE VIEW v AS SELECT 1 */\n/*! */DELIMITER // '\n{drop}//\n';\n"),
            Mysql84,
        ),
        (
            format!("/*! CREATE VIEW v AS SELECT \n\nDELIMITER // '\n{drop}//\n' */;\n"),
            Mysql84,
        ),
        (format!("--x '\n{drop} -- ';\n"), MariaDb),
    ] {
        for wrap in [
            text.clone(),
            format!("DELIMITER ;;\n{};;\nDELIMITER ;\n", text.replace(';', ";;")),
        ] {
            assert_eq!(lexer(wrap.as_bytes()), None, "{wrap:?} must be refused");
        }
        let (marks, _) = Client::read(family, text.as_bytes());
        let hidden = text.find("DROP").unwrap() + drop.len() - 1;
        let hidden = |m: &Mark| matches!(m, Mark::End(at) if (hidden..=hidden + 2).contains(at));
        assert!(
            marks.iter().any(hidden),
            "the port runs it: {text:?} {marks:?}"
        );
    }
}

/// A small fixed generator, so a failure repeats.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % n as u64).unwrap()
    }
}

const PIECES: [&[u8]; 52] = [
    b" ",
    b" ",
    b" ",
    b"\n",
    b"\n",
    b"\n",
    b"\t",
    b"\r\n",
    b"a",
    b"x",
    b"1",
    b"\xC3\xA9",
    b"\xE9",
    b";",
    b";",
    b";;",
    b";;\n",
    b"'",
    b"'",
    b"\"",
    b"`",
    b"\\",
    b"''",
    b"'a'",
    b"`b`",
    b"'\\''",
    b"-",
    b"-",
    b"--",
    b"-- ",
    b"\n-- ",
    b"---",
    b"#",
    b"/",
    b"*",
    b"/*",
    b"/*",
    b"*/",
    b"*/",
    b"/*!",
    b"/*!",
    b"/*!50003 ",
    b"/*!50003 ",
    b"/*M",
    b" */ ",
    b"delimiter",
    b"\ndelimiter",
    b"\nd\xE9limiter",
    b"\nDELIMITER ;\n",
    b"\nDELIMITER ;;\n",
    b"DELIMITER ;;\n",
    b"/**/",
];

#[test]
fn statements_end_where_the_client_ends_them() {
    let mut rng = Rng(0x2026_1224);
    let (mut accepted, mut blocks, mut compared, mut skipped) = (0, 0, 0, 0);
    for round in 0..200_000 {
        let mut text = Vec::new();
        let block = round % 2 == 0;
        if block {
            text.extend_from_slice(b"DELIMITER ;;\n");
        }
        for _ in 0..=rng.below(14) {
            text.extend_from_slice(PIECES[rng.below(PIECES.len())]);
        }
        if block {
            text.extend_from_slice(b";;\nDELIMITER ;\n");
        }
        text.extend_from_slice(b"USE a;\n");
        let Some((want, statements)) = lexer(&text) else {
            continue;
        };
        accepted += 1;
        blocks += usize::from(block);
        for family in FAMILIES {
            let shown = || format!("{family:?}: {:?}", text.escape_ascii().to_string());
            let (marks, got) = Client::read(family, &text);
            assert_eq!(marks, want, "{}", shown());
            assert_eq!(got.len(), statements.len(), "{}", shown());
            for (got, want) in got.iter().zip(&statements) {
                // On its own it can read as a form the lexer refuses, such as a comment before the
                // `;;`; that must stay rare.
                match sent(got) {
                    None => skipped += 1,
                    Some(toks) => {
                        compared += 1;
                        assert_eq!(
                            &toks,
                            want,
                            "{} sent {:?}",
                            shown(),
                            got.escape_ascii().to_string()
                        );
                    }
                }
            }
        }
    }
    // Enough of the generated texts must get past the lexer for the comparison to mean anything.
    assert!(accepted > 10_000 && blocks > 5_000, "{accepted} {blocks}");
    assert!(
        compared > 50_000 && skipped * 100 < compared,
        "{compared} {skipped}"
    );
}
