//! The network allow list and the forwarded header rule (ADR-0013 section 4). Pure: the caller
//! supplies the direct peer and every header of the request. The client is worked out here and
//! never taken from `Request::ip()`, which returns the leftmost, client-written `X-Forwarded-For`
//! entry when the application trusts every hop.

use std::net::{IpAddr, SocketAddr};

use ipnet::IpNet;

/// Why an address is turned away. The caller steps aside: none of this is shown to the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))] // Returned to the front middleware.
pub(crate) enum NetRefusal {
    /// The direct peer or the client is unknown or unspecified.
    UnknownPeer,
    /// A forwarded header came from a peer that is not a listed proxy.
    ForwardedFromUnlisted,
    /// A listed proxy did not say who called it: no address but proxies.
    ProxyAsClient,
    /// An `X-Forwarded-For` entry is not an address.
    BadForwardedFor,
    /// The client is not in the allow list.
    NotAllowed,
}

/// The parsed allow list and proxy list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NetworkRules {
    pub(crate) allow: Vec<IpNet>,
    pub(crate) proxies: Vec<IpNet>,
}

#[cfg_attr(not(test), allow(dead_code))] // Called by the front middleware.
impl NetworkRules {
    /// Whether a request may go on, and from which client. `peer` is the `ConnectInfo` address.
    /// `headers` is every header of the request, names and values, in the order received.
    ///
    /// The client is the peer, unless the peer is a listed proxy: then it is the first address
    /// from the right of all `X-Forwarded-For` lines that is not a listed proxy.
    pub(crate) fn admits<'a>(
        &self,
        peer: Option<IpAddr>,
        headers: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    ) -> Result<IpAddr, NetRefusal> {
        let peer = match peer.map(|peer| peer.to_canonical()) {
            Some(peer) if !peer.is_unspecified() => peer,
            _ => return Err(NetRefusal::UnknownPeer),
        };
        let mut forwarded = false;
        let mut chain = Vec::new();
        for (name, value) in headers {
            if is_forwarded_header(name) {
                forwarded = true;
                if name.eq_ignore_ascii_case("x-forwarded-for") {
                    chain.push(value);
                }
            }
        }
        let proxied = contains(&self.proxies, peer);
        if forwarded && !proxied {
            return Err(NetRefusal::ForwardedFromUnlisted);
        }
        let client = if proxied {
            self.reported_client(&chain)?
        } else {
            peer
        };
        if !contains(&self.allow, client) {
            return Err(NetRefusal::NotAllowed);
        }
        Ok(client)
    }

    /// Walks the chain from the right, past listed proxies. What lies left of the client was
    /// written by the client and is not read.
    fn reported_client(&self, lines: &[&[u8]]) -> Result<IpAddr, NetRefusal> {
        for line in lines.iter().rev() {
            let line = std::str::from_utf8(line).map_err(|_| NetRefusal::BadForwardedFor)?;
            for entry in line.rsplit(',') {
                let address = forwarded_address(entry).ok_or(NetRefusal::BadForwardedFor)?;
                if address.is_unspecified() {
                    return Err(NetRefusal::UnknownPeer);
                }
                if !contains(&self.proxies, address) {
                    return Ok(address);
                }
            }
        }
        Err(NetRefusal::ProxyAsClient)
    }
}

/// One `X-Forwarded-For` entry: an address, with or without a port or brackets.
#[cfg_attr(not(test), allow(dead_code))]
fn forwarded_address(entry: &str) -> Option<IpAddr> {
    let entry = entry.trim();
    let bracketed = || entry.strip_prefix('[')?.strip_suffix(']')?.parse().ok();
    entry
        .parse::<IpAddr>()
        .ok()
        .or_else(|| entry.parse::<SocketAddr>().ok().map(|socket| socket.ip()))
        .or_else(bracketed)
        .map(|address| address.to_canonical())
}

#[cfg_attr(not(test), allow(dead_code))]
fn contains(networks: &[IpNet], address: IpAddr) -> bool {
    networks.iter().any(|network| network.contains(&address))
}

/// Whether a header name says something about an earlier hop.
#[cfg_attr(not(test), allow(dead_code))] // Called by the front middleware.
pub(crate) fn is_forwarded_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "forwarded" || name == "x-real-ip" || name.starts_with("x-forwarded-")
}

/// Parses a comma separated list of addresses and networks. `setting` names it in the error.
/// IPv4-mapped IPv6 entries are refused: addresses are compared in their IPv4 form, so such an
/// entry would silently match nothing.
pub(crate) fn parse_list(setting: &str, value: &str) -> Result<Vec<IpNet>, String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let network = entry
                .parse::<IpNet>()
                .or_else(|_| entry.parse::<IpAddr>().map(IpNet::from))
                .map_err(|_| {
                    format!("{setting} has an entry that is not an address or network: {entry:?}")
                })?;
            match network {
                IpNet::V6(v6) if v6.addr().to_ipv4_mapped().is_some() => Err(format!(
                    "{setting} has an IPv4-mapped IPv6 entry, write it as IPv4: {entry:?}"
                )),
                network => Ok(network),
            }
        })
        .collect()
}

/// Loopback only: what an empty allow list means in `local` and `testing`.
pub(crate) fn loopback_networks() -> Vec<IpNet> {
    ["127.0.0.0/8", "::1/128"]
        .iter()
        .filter_map(|network| network.parse().ok())
        .collect()
}

#[cfg(test)]
#[path = "net_exhaustive_tests.rs"]
mod exhaustive_tests;
#[cfg(test)]
#[path = "net_tests.rs"]
mod tests;
