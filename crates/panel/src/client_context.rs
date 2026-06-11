//! Trust core: a single outermost middleware that resolves the client IP and
//! whether the connection is HTTPS, behind an explicit trusted-proxy boundary.
//! Forwarded headers are believed ONLY when the real TCP peer is a trusted
//! proxy; otherwise the raw peer is used (fail-closed). This is the single
//! audited source of truth consumed by the access guard and the auth handlers.

use crate::state::AppState;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::HeaderMap;
use axum::middleware::Next;
use axum::response::Response;
use ipnet::IpNet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

#[derive(Debug, Clone, Copy)]
pub struct ClientContext {
    /// Resolved client IP (forwarded client if the peer is trusted, else the
    /// raw transport peer). Used for rate-limiting, logging, and the
    /// "Open mode never remote" invariant.
    pub ip: IpAddr,
    /// Whether the original client connection is HTTPS (from a trusted
    /// `X-Forwarded-Proto`). Drives the Secure cookie flag.
    pub is_https: bool,
    /// Whether the transport peer is allowed to reach the panel at all:
    /// true for a loopback peer or a trusted proxy, false for a direct
    /// non-loopback connection that bypassed the proxy.
    pub peer_allowed: bool,
}

impl ClientContext {
    /// Resolve from the transport peer (None in unit/oneshot tests without
    /// connect-info), the request headers, and the trusted-proxy CIDR set.
    pub fn resolve(peer: Option<IpAddr>, headers: &HeaderMap, trusted: &[IpNet]) -> Self {
        let Some(peer) = peer else {
            // No transport info: treat as local loopback (preserves the prior
            // require_loopback behavior where a missing peer passed).
            return Self { ip: IpAddr::V4(Ipv4Addr::LOCALHOST), is_https: false, peer_allowed: true };
        };
        let peer = peer.to_canonical();
        let peer_trusted = trusted.iter().any(|n| n.contains(&peer));
        let peer_allowed = peer.is_loopback() || peer_trusted;
        if peer_trusted {
            Self {
                ip: forwarded_client(headers, trusted).unwrap_or(peer),
                is_https: forwarded_https(headers),
                peer_allowed,
            }
        } else {
            Self { ip: peer, is_https: false, peer_allowed }
        }
    }
}

/// Rightmost entry of `X-Forwarded-For` that is not itself a trusted proxy.
/// Rightmost-untrusted defeats client-forged leftmost entries.
fn forwarded_client(headers: &HeaderMap, trusted: &[IpNet]) -> Option<IpAddr> {
    let raw = headers.get("x-forwarded-for")?.to_str().ok()?;
    raw.split(',')
        .rev()
        .filter_map(|s| s.trim().parse::<IpAddr>().ok())
        .map(|ip| ip.to_canonical())
        .find(|ip| !ip.is_loopback() && !trusted.iter().any(|n| n.contains(ip)))
}

fn forwarded_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.eq_ignore_ascii_case("https"))
        .unwrap_or(false)
}

/// Transport peer IP. Production always has `ConnectInfo`; the
/// `x-spendwall-test-remote` header is honored ONLY when it is absent
/// (unit/oneshot tests), so it cannot spoof trust in production.
fn peer_ip(req: &Request) -> Option<IpAddr> {
    if let Some(ci) = req.extensions().get::<ConnectInfo<SocketAddr>>() {
        return Some(ci.0.ip());
    }
    req.headers()
        .get("x-spendwall-test-remote")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(':').next())
        .and_then(|s| s.parse().ok())
}

/// Outermost middleware: resolve `ClientContext` and insert it as a request
/// extension for the access guard and auth handlers to read.
pub async fn client_context(State(st): State<AppState>, mut req: Request, next: Next) -> Response {
    let trusted = st.config.load().listeners.panel.trusted_nets();
    let ctx = ClientContext::resolve(peer_ip(&req), req.headers(), &trusted);
    req.extensions_mut().insert(ctx);
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;
    use std::net::{IpAddr, Ipv4Addr};

    fn nets(cidrs: &[&str]) -> Vec<ipnet::IpNet> {
        cidrs.iter().map(|c| c.parse().unwrap()).collect()
    }
    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }
    fn hdrs(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
        }
        h
    }

    #[test]
    fn untrusted_peer_ignores_forwarded_headers() {
        let t = nets(&["172.28.0.0/16"]);
        let h = hdrs(&[("x-forwarded-for", "9.9.9.9"), ("x-forwarded-proto", "https")]);
        let c = ClientContext::resolve(Some(ip("203.0.113.7")), &h, &t);
        assert_eq!(c.ip, ip("203.0.113.7")); // raw peer, header ignored
        assert!(!c.is_https);
        assert!(!c.peer_allowed); // non-loopback, untrusted → connection refused
    }

    #[test]
    fn trusted_peer_uses_forwarded_client_and_proto() {
        let t = nets(&["172.28.0.0/16"]);
        let h = hdrs(&[("x-forwarded-for", "203.0.113.9"), ("x-forwarded-proto", "https")]);
        let c = ClientContext::resolve(Some(ip("172.28.0.5")), &h, &t);
        assert_eq!(c.ip, ip("203.0.113.9"));
        assert!(c.is_https);
        assert!(c.peer_allowed);
    }

    #[test]
    fn rightmost_untrusted_hop_is_the_client() {
        let t = nets(&["172.28.0.0/16"]);
        // client forged "1.2.3.4"; real proxy appended the true client + itself
        let h = hdrs(&[("x-forwarded-for", "1.2.3.4, 203.0.113.9, 172.28.0.5")]);
        let c = ClientContext::resolve(Some(ip("172.28.0.5")), &h, &t);
        assert_eq!(c.ip, ip("203.0.113.9")); // rightmost non-trusted entry
    }

    #[test]
    fn trusted_peer_malformed_xff_falls_back_to_peer() {
        let t = nets(&["172.28.0.0/16"]);
        let h = hdrs(&[("x-forwarded-for", "garbage,,")]);
        let c = ClientContext::resolve(Some(ip("172.28.0.5")), &h, &t);
        assert_eq!(c.ip, ip("172.28.0.5")); // degrade to trusted peer, not a 400
        assert!(!c.is_https);
    }

    #[test]
    fn loopback_peer_is_allowed_without_trust() {
        let c = ClientContext::resolve(Some(ip("127.0.0.1")), &HeaderMap::new(), &[]);
        assert!(c.peer_allowed);
        assert!(c.ip.is_loopback());
    }

    #[test]
    fn no_peer_defaults_to_local() {
        let c = ClientContext::resolve(None, &HeaderMap::new(), &[]);
        assert_eq!(c.ip, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert!(c.peer_allowed);
    }

    #[test]
    fn mapped_loopback_peer_is_treated_as_loopback() {
        let c = ClientContext::resolve(Some(ip("::ffff:127.0.0.1")), &HeaderMap::new(), &[]);
        assert!(c.peer_allowed);
        assert!(c.ip.is_loopback());
    }

    #[test]
    fn mapped_trusted_proxy_peer_honors_forwarded_headers() {
        let t = nets(&["172.28.0.0/16"]);
        let h = hdrs(&[("x-forwarded-for", "203.0.113.9"), ("x-forwarded-proto", "https")]);
        let c = ClientContext::resolve(Some(ip("::ffff:172.28.0.5")), &h, &t);
        assert_eq!(c.ip, ip("203.0.113.9"));
        assert!(c.is_https);
        assert!(c.peer_allowed);
    }

    #[test]
    fn trusted_peer_forwarded_loopback_does_not_resolve_to_loopback() {
        // A trusted proxy forwarding a loopback XFF must NOT make ctx.ip loopback
        // (that would bypass the bootstrap gate + Open-mode guard).
        let t = nets(&["172.28.0.0/16"]);
        let h = hdrs(&[("x-forwarded-for", "127.0.0.1")]);
        let c = ClientContext::resolve(Some(ip("172.28.0.5")), &h, &t);
        assert!(!c.ip.is_loopback(), "forwarded loopback must be rejected");
        assert_eq!(c.ip, ip("172.28.0.5")); // falls back to the trusted peer
        assert!(c.peer_allowed);
    }
}
