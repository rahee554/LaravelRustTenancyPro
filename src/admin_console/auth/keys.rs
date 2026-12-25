//! What the sign-in table holds of a link: keyed hashes under the console's token, so a row
//! written by hand is no link and a new token ends every link.

use crate::admin_console::secrets::keyed;
use crate::secret::Secret;

/// Length of the `selector` column: 96 bits of the keyed hash.
const STORED_SELECTOR: usize = 24;

/// The selector of a link's address as the table holds it.
pub(crate) fn stored_selector(key: &Secret, selector: &str) -> String {
    keyed(key, &["selector", selector]).expose()[..STORED_SELECTOR].to_owned()
}

/// The stored proof of a link's verifier, bound to the operator and to when the link ends. The
/// verifier has over 250 random bits, so a fast keyed hash is enough.
pub(crate) fn verifier_mac(
    key: &Secret,
    operator: &str,
    selector: &str,
    verifier: &str,
    expires_at: i64,
) -> Secret {
    let until = expires_at.to_string();
    keyed(key, &["verifier", operator, selector, verifier, &until])
}
