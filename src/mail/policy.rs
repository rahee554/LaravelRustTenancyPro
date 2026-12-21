//! Who may send: the tenant's status and its one configured sender (ISO-MAIL-001, ADR-0004).
//!
//! * Status fails closed. A status recorded for the tenant that is not `Active` refuses the mail,
//!   whatever the settings say. The [`TenantScope`](crate::scope::TenantScope) the caller passes
//!   was itself only made for an active tenant, so an unrecorded status still means "active when
//!   resolved".
//! * The sender is the tenant's configured address and nothing else. A requested `From` must
//!   equal it: the local part exactly, the domain without regard to ASCII case (domains are
//!   case-insensitive; local parts may not be). Several verified senders per tenant are deferred.

use std::collections::HashMap;

use super::MailError;
use crate::tenant::{TenantId, TenantStatus};

/// Refuses a tenant whose recorded status is not servable.
pub(super) fn check_status(
    statuses: &HashMap<TenantId, TenantStatus>,
    tenant: &TenantId,
) -> Result<(), MailError> {
    match statuses.get(tenant) {
        Some(status) if !status.is_servable() => Err(MailError::TenantNotServable),
        _ => Ok(()),
    }
}

/// Whether `requested` names the tenant's `configured` sender.
pub(super) fn sender_matches(configured: &str, requested: &str) -> bool {
    match (configured.rsplit_once('@'), requested.rsplit_once('@')) {
        (Some((local_c, domain_c)), Some((local_r, domain_r))) => {
            !local_c.is_empty()
                && !domain_c.is_empty()
                && local_c == local_r
                && domain_c.eq_ignore_ascii_case(domain_r)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests;
