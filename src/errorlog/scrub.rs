//! The one place an error's text passes before it is kept.
//!
//! An error's text comes from anywhere: a driver, a library, user input. So nothing is removed from
//! it; instead only listed words are kept. Everything between quotes, capitalised words inside a
//! sentence (names) and everything not listed (numbers, addresses, paths, tokens, non-ASCII text)
//! becomes `…`. The result is plain ASCII and `…`.

use std::collections::HashSet;
use std::sync::LazyLock;

/// Longest message kept, the column's size.
pub(crate) const MESSAGE_LIMIT: usize = 300;
/// Characters of the input that are looked at.
const LOOKED_AT: usize = 4_000;
const GAP: &str = "…";

/// After one of these, nothing of the text is kept.
const TRIGGERS: [&str; 12] = [
    "token",
    "pass",
    "password",
    "passwd",
    "pwd",
    "passphrase",
    "secret",
    "bearer",
    "authorization",
    "cookie",
    "credential",
    "apikey",
];

/// A message holding one of these is a statement, whose values are not to be trusted word by word.
const STATEMENTS: [&str; 7] = [
    "sql:",
    "select ",
    "insert into ",
    "update ",
    "delete from ",
    "replace into ",
    "values (",
];

const WORDS: &str = "a abort aborted accept access active add address admin after again all allow \
allowed already also alter an and another answer any application apply are argument array as ask at \
attempt attempted attempts authentication available back backup bad balance be because been before \
begin behind being between big blocked body broken budget busy but by byte bytes cache call \
called can can't cancel cancelled cannot capacity central certificate change changed character \
check checked checksum child claim clock close closed code column command commit complete \
config configuration configured conflict connect connected connection connections constraint \
contain contains content context continue control copy corrupt could couldn't count create created \
creating current data database date deadlock deadline decode default define defined delete deleted \
denied dependency deserialize destination detected did didn't directory disabled disconnected disk \
do does doesn't domain done down driver drop dropped dump duplicate during each early empty \
enabled encode encoding end ended engine enough entry environment error errors every exceeded \
except exception exec execute execution exist existing exists exit expected expired failed failure \
false fatal feature fetch field file files finish finished first for foreign form format found from \
full gateway get given gone group handle handler has have header heartbeat host http id \
identifier if ignored illegal in incomplete incorrect index initialize input insert inside \
integrity interrupted into invalid io is isn't it item job jobs json keep kept key kill killed known large \
last late least length less level limit line link list listen load lock locked log long lookup lost \
made maintenance malformed many map match maximum measure measured memory message method migrate migration \
migrations mismatch missing mode model module more most move moved must name named need needed \
network new next no non none not nothing now null number object of off on one only open opened \
operation option or order other out outside over overflow owner packet page panic panicked parse \
part path pending permission pipe place point pool port position prepare present previous primary \
privilege problem process program protocol provided provider proxy query queue queued range rate \
reach reached read reading ready reason receive received record redirect reference refused register \
registered registry reject rejected relation release released remote remove removed rename reply \
request required reset resolve resource response rest restore result retry return returned role \
rollback root route row rows run running same save schema second seconds security see seed seeder \
send sent serialize server service session set setting settings shard should shut shutdown signal \
signature since size skip skipped slot so socket some source space specified start started state \
statement status step still stop stopped storage store stored stream string success such support \
supported syntax system table tables task temporary tenant tenants terminated than that the their \
them then there these this those thread through time timed timeout timestamp tls to too tool \
total transaction transport tried true try type unable unauthorized unavailable unexpected unique \
unit unknown unreachable unsupported until up update upgrade use used user using valid validate \
validation value values variable verify version view violation violates wait was we were what when \
where which while with within without work worker write writing wrong yet yield you your zero";

static LISTED: LazyLock<HashSet<&str>> = LazyLock::new(|| WORDS.split_ascii_whitespace().collect());

/// `message` as it may be kept.
pub(crate) fn scrub(message: &str) -> String {
    let head: String = message.chars().take(LOOKED_AT).collect();
    let spaced = head
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if STATEMENTS.iter().any(|mark| spaced.contains(mark)) {
        return match sqlstate(&head) {
            Some(state) => format!("Database error {state}. The text is not stored."),
            None => "Database error. The text is not stored.".to_owned(),
        };
    }
    let bare = unquoted(&head);
    // ASCII lowercasing moves no byte and no space, so the two split alike.
    let lower = bare.to_ascii_lowercase();
    let mut out = String::new();
    let (mut gap, mut kept, mut starts) = (false, false, true);
    for (token, lower) in bare.split_whitespace().zip(lower.split_whitespace()) {
        let trigger = triggers(lower);
        let word = listed(token, lower, starts).filter(|_| !trigger);
        // Only after a listed word: `J. Grant` is a name, not a new sentence.
        starts = word.is_some() && token.ends_with(['.', '!', '?']);
        let piece = word.as_deref().unwrap_or(GAP);
        // One gap for a run of unlisted tokens.
        if word.is_some() || !gap {
            // Whole pieces only, so a cut never leaves half of one.
            if out.len() + piece.len() + 1 > MESSAGE_LIMIT {
                break;
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(piece);
        }
        gap = word.is_none();
        kept |= word.is_some();
        if trigger {
            break;
        }
    }
    if out.is_empty() {
        "(no message)".to_owned()
    } else if kept {
        out
    } else {
        "The text is not stored.".to_owned()
    }
}

fn triggers(lower: &str) -> bool {
    TRIGGERS.iter().any(|mark| lower.contains(mark))
}

/// `text` with each quoted span replaced by a gap, whatever words it holds. An apostrophe inside a
/// word opens and closes nothing. After a span that is not closed, that ends in a backslash (an
/// escaped quote or a path, nobody can tell) or that holds a trigger word, nothing is kept.
/// Typographic quotes pair in too many
/// ways to be matched: nothing is kept from the first one on.
fn unquoted(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let inside = |at: usize| {
        at > 0
            && chars[at - 1].is_alphanumeric()
            && chars.get(at + 1).is_some_and(|c| c.is_alphanumeric())
    };
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(&c) = chars.get(at) {
        let close = match c {
            '\'' if !inside(at) => '\'',
            '"' | '`' => c,
            '‘' | '’' | '“' | '”' | '„' | '‚' | '«' | '»' | '‹' | '›' => {
                out.push_str(" … ");
                break;
            }
            _ => {
                out.push(c);
                at += 1;
                continue;
            }
        };
        out.push_str(" … ");
        let end = (at + 1..chars.len())
            .find(|&end| chars[end] == close && !(close == '\'' && inside(end)));
        let Some(end) = end else { break };
        let span: String = chars[at + 1..end].iter().collect();
        if span.ends_with('\\') || triggers(&span.to_ascii_lowercase()) {
            break;
        }
        at = end + 1;
    }
    out
}

/// The token when it is a listed word, with at most one mark of punctuation after it. A capital
/// letter anywhere but at the start of a sentence is taken for a name.
fn listed(token: &str, lower: &str, starts: bool) -> Option<String> {
    const BEFORE: [char; 2] = ['(', '['];
    const AFTER: [char; 7] = ['.', ',', ';', ':', '!', '?', ')'];
    let core = token.trim_start_matches(BEFORE);
    let word = core.trim_end_matches(AFTER).trim_end_matches(']');
    let lower = lower
        .trim_start_matches(BEFORE)
        .trim_end_matches(AFTER)
        .trim_end_matches(']');
    if !LISTED.contains(lower) || (!starts && word.starts_with(|c: char| c.is_ascii_uppercase())) {
        return None;
    }
    let mark = core[word.len()..]
        .chars()
        .next()
        .filter(|c| matches!(c, '.' | ',' | ';' | ':'));
    let mut kept = word.to_owned();
    kept.extend(mark);
    Some(kept)
}

/// A database's five-character code, as `SQLSTATE[23000]`.
fn sqlstate(text: &str) -> Option<String> {
    let (_, rest) = text.split_once("SQLSTATE[")?;
    let (code, _) = rest.split_once(']')?;
    let fits = code.len() == 5
        && code
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase());
    fits.then(|| format!("SQLSTATE {code}"))
}

#[cfg(test)]
pub(crate) mod tests;
