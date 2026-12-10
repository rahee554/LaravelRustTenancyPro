//! Tenant-scoped broadcast channels (ADR-0004 section 6, ISOLATION.md rule 6, plan/DECISIONS.md
//! decision 7).
//!
//! Every channel that carries tenant data is private or presence and is named
//! `tenant.<id>.<rest>`. This module builds those names and decides subscriptions. It is
//! framework-independent: a framework handler registered on
//! `Channels::private("tenant.{tenant}.<rest>", ..)` (`laravel-rust-http-0.3.0/src/broadcast/channels.rs:136`)
//! passes the `tenant` capture and the request's tenant to [`authorize`]. A `false` answer becomes
//! a 403 (`channels.rs:147-151`). Reverb itself stays central-only.
//!
//! The framework accepts channel names of ASCII letters, digits and `_ - = @ , . ;`, at most 200
//! bytes including the `presence-` prefix (`laravel-rust-http-0.3.0/src/broadcast/mod.rs:123-137`).
//! `presence-` (9) + `tenant.` (7) + id (up to 64) + `.` (1) leaves [`MAX_NAME_LEN`] = 119 bytes
//! for `<rest>`.

use std::fmt;

use crate::tenant::TenantId;

/// The fixed first segment of every tenant channel.
pub const PREFIX: &str = "tenant.";

/// The longest `<rest>`, in bytes (ADR-0004 section 6).
pub const MAX_NAME_LEN: usize = 119;

/// Why a channel name or a subscription was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BroadcastError {
    /// No tenant is set, so no tenant channel can be named or joined.
    NoTenant,
    /// `<rest>` is empty, longer than [`MAX_NAME_LEN`], or has a byte the framework refuses.
    InvalidName,
    /// The channel is not of the form `tenant.<id>.<rest>`.
    NotTenantChannel,
    /// The channel belongs to another tenant.
    CrossTenant,
}

impl fmt::Display for BroadcastError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoTenant => "no tenant is set for this broadcast",
            Self::InvalidName => "the channel name is empty, too long, or has a refused byte",
            Self::NotTenantChannel => "the channel is not a tenant channel",
            Self::CrossTenant => "the channel belongs to another tenant",
        })
    }
}

impl std::error::Error for BroadcastError {}

fn valid_rest(rest: &str) -> bool {
    !rest.is_empty()
        && rest.len() <= MAX_NAME_LEN
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-=@,.;".contains(&b))
}

/// Builds `tenant.<id>.<rest>` for the current tenant. Fails closed without a tenant.
pub fn tenant_channel(tenant: Option<&TenantId>, rest: &str) -> Result<String, BroadcastError> {
    let tenant = tenant.ok_or(BroadcastError::NoTenant)?;
    if !valid_rest(rest) {
        return Err(BroadcastError::InvalidName);
    }
    Ok(format!("{PREFIX}{}.{rest}", tenant.as_str()))
}

/// Splits `tenant.<id>.<rest>` into the id segment and `<rest>`. An id has no `.`.
pub fn parse_channel(channel: &str) -> Result<(&str, &str), BroadcastError> {
    let tail = channel
        .strip_prefix(PREFIX)
        .ok_or(BroadcastError::NotTenantChannel)?;
    let (id, rest) = tail
        .split_once('.')
        .ok_or(BroadcastError::NotTenantChannel)?;
    if id.is_empty() || !valid_rest(rest) {
        return Err(BroadcastError::NotTenantChannel);
    }
    Ok((id, rest))
}

/// Decides a subscription: the tenant captured from the channel name must equal the subscriber's
/// tenant. A missing tenant or any mismatch is refused; there is no central fallback.
pub fn authorize(
    channel_tenant: &str,
    subscriber: Option<&TenantId>,
) -> Result<(), BroadcastError> {
    let subscriber = subscriber.ok_or(BroadcastError::NoTenant)?;
    if channel_tenant == subscriber.as_str() {
        Ok(())
    } else {
        Err(BroadcastError::CrossTenant)
    }
}

/// Decides a subscription from the full channel name (without `private-` or `presence-`).
pub fn authorize_channel(
    channel: &str,
    subscriber: Option<&TenantId>,
) -> Result<(), BroadcastError> {
    let (id, _) = parse_channel(channel)?;
    authorize(id, subscriber)
}

#[cfg(test)]
mod tests;
