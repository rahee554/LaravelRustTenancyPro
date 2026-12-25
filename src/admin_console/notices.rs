//! Tells the tenancy middleware the reason visitors of a suspended tenant may read. Answers,
//! "no reason" included, are kept a few seconds: anybody can ask for a suspended tenant's host.

use std::time::Duration;

use moka::future::Cache;

use crate::backend::BoxFuture;
use crate::domain::Domain;
use crate::middleware::SuspensionNotice;

use super::store::suspensions;
use super::{audit_log, central};

/// Hosts kept at once.
const HOSTS: u64 = 1_000;
/// How long an answer is kept.
const KEPT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(crate) struct ConsoleNotices {
    cache: Cache<String, Option<String>>,
}

impl Default for ConsoleNotices {
    fn default() -> Self {
        let cache = Cache::builder()
            .max_capacity(HOSTS)
            .time_to_live(KEPT)
            .build();
        Self { cache }
    }
}

impl SuspensionNotice for ConsoleNotices {
    fn message<'a>(&'a self, host: &'a str) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let domain = Domain::parse(host).ok()?;
            let read = async {
                let found =
                    async { suspensions::shown_for_host(&central()?, domain.as_str()).await };
                // A failure is not kept: the visitor gets the plain not-found answer.
                found
                    .await
                    .map_err(|error| audit_log::log_failure("suspension notice", &error))
            };
            self.cache
                .try_get_with(domain.as_str().to_owned(), read)
                .await
                .ok()
                .flatten()
        })
    }
}
