//! The console's central tables. Every function takes the central connection by name (console
//! code never relies on the default connection). A query on a connection joins the transaction
//! open on it, so a caller can put several of these into one `conn.transaction`. Times are Unix
//! seconds from the server's clock.

pub(crate) mod audit;
pub(crate) mod defaults;
pub(crate) mod deletions;
pub(crate) mod factors;
pub(crate) mod facts;
pub(crate) mod jobs;
pub(crate) mod operators;
pub(crate) mod sessions;
pub(crate) mod sign_ins;
pub(crate) mod sizes;
pub(crate) mod suspensions;
