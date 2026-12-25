//! Impersonation and handoff tokens of the console's own checks, in memory. An application keeps
//! them in a central table; the console must not write one, and its tokens live for seconds.
//! Only the verifier's hash is kept, never the secret.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::central_console::state::lock;
use crate::impersonation::StoredToken;

const MAX_TOKENS: usize = 1024;

/// The stored tokens, by selector.
#[derive(Default)]
pub(crate) struct Tokens(Mutex<HashMap<String, StoredToken>>);

impl Tokens {
    pub(crate) fn store(&self, row: StoredToken) {
        let mut tokens = lock(&self.0);
        if tokens.len() >= MAX_TOKENS {
            let oldest = tokens.values().min_by_key(|t| t.expires_at);
            if let Some(selector) = oldest.map(|t| t.selector.clone()) {
                tokens.remove(&selector);
            }
        }
        tokens.insert(row.selector.clone(), row);
    }

    pub(crate) fn find(&self, selector: &str) -> Option<StoredToken> {
        lock(&self.0).get(selector).cloned()
    }

    /// Marks a token used. Of two callers at once exactly one gets `true`.
    pub(crate) fn mark_used(&self, selector: &str, now: i64) -> bool {
        match lock(&self.0).get_mut(selector) {
            Some(row) if row.consumed_at.is_none() && row.expires_at > now => {
                row.consumed_at = Some(now);
                true
            }
            _ => false,
        }
    }
}
