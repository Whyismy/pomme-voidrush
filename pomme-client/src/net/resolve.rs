//! Resolve a server address to connectable socket addresses, IPv4 first.
//!
//! An SRV record names another host and port, which the join's handshake then
//! names too, as vanilla's does (`ServerNameResolver`).
//!
//! azalea uses the single "first" resolved IP, which on a dual-stack host can
//! be an unreachable IPv6, such as a NAT64-synthesized AAAA whose gateway
//! doesn't route while the plain IPv4 is fine. We gather every address we can,
//! prefer IPv4, and let the caller try them in order so a dead IPv6 doesn't
//! blackhole the connection.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::LazyLock;
use std::time::Duration;

use azalea_protocol::address::ServerAddr;
use azalea_protocol::packets::ClientIntention;
use azalea_protocol::packets::handshake::s_intention::ServerboundIntention;
use azalea_protocol::packets::status::ClientboundStatusPacket;
use azalea_protocol::packets::status::c_status_response::ClientboundStatusResponse;
use azalea_protocol::packets::status::s_status_request::ServerboundStatusRequest;
use azalea_protocol::resolve::ResolveError;
use hickory_resolver::config::{GOOGLE, ResolverConfig};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::proto::rr::{Name, RData};
use hickory_resolver::{Resolver, TokioResolver};
use thiserror::Error;
use tokio::net::TcpStream;

use super::conn::Conn;

static RESOLVER: LazyLock<TokioResolver> = LazyLock::new(|| {
    Resolver::builder_tokio()
        .unwrap_or_else(|_| {
            tracing::warn!("System DNS resolver unavailable; falling back to Google DNS");
            Resolver::builder_with_config(
                ResolverConfig::udp_and_tcp(&GOOGLE),
                TokioRuntimeProvider::new(),
            )
        })
        .build()
        .expect("a DNS resolver")
});

/// Where a server's SRV record sends its joins, vanilla
/// `ServerRedirectHandler`: only an address on the default port has one.
async fn srv_redirect(server: &ServerAddr) -> Option<ServerAddr> {
    if server.port != DEFAULT_PORT || server.host.parse::<IpAddr>().is_ok() {
        return None;
    }
    let query = RESOLVER.srv_lookup(format!("_minecraft._tcp.{}", server.host));
    // A resolver that drops the query mustn't hold the join.
    let found = tokio::time::timeout(Duration::from_secs(2), query)
        .await
        .ok()?
        .ok()?;
    found
        .answers()
        .iter()
        .find_map(|record| match &record.data {
            RData::SRV(srv) => Some(ServerAddr {
                host: srv.target.to_ascii(),
                port: srv.port,
            }),
            _ => None,
        })
}

async fn lookup_ip(server: &ServerAddr) -> Result<SocketAddr, ResolveError> {
    let found = RESOLVER.lookup_ip(Name::from_ascii(&server.host)?).await?;
    let ip = found
        .iter()
        .next()
        .ok_or(ResolveError::from("No A/AAAA record found"))?;
    Ok(SocketAddr::new(ip, server.port))
}

/// Socket addresses to try in order: IPv4 first, our resolver's ahead of the
/// system resolver's fallbacks. `server` is what any SRV record named.
async fn resolve_candidates(server: &ServerAddr) -> Result<Vec<SocketAddr>, ResolveError> {
    let mut candidates: Vec<SocketAddr> = Vec::new();

    // An IP literal needs no DNS.
    if let Ok(ip) = server.host.parse::<IpAddr>() {
        push_with_nat64(&mut candidates, SocketAddr::new(ip, server.port));
        return Ok(candidates);
    }

    // Bound both lookups so a stalled resolver can't hold the connection
    // hostage. The system resolver runs concurrently as a fallback; it also
    // covers `localhost`, which hickory can end up sending to DNS on Windows.
    let (primary, extra) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(2), lookup_ip(server)),
        tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::lookup_host((server.host.as_str(), server.port)),
        ),
    );
    let primary = primary.unwrap_or_else(|_| Err(ResolveError::from("resolution timed out")));
    let extra: Vec<SocketAddr> = extra
        .ok()
        .and_then(Result::ok)
        .map(Iterator::collect)
        .unwrap_or_default();

    match primary {
        Ok(addr) => push_with_nat64(&mut candidates, addr),
        Err(e) if extra.is_empty() => return Err(e),
        Err(e) => tracing::warn!(
            "Resolving {} failed ({e}); using system resolver",
            server.host
        ),
    }
    candidates.extend(extra);

    // IPv4 before IPv6 (stable, so our resolver's stay ahead), deduped.
    candidates.sort_by_key(SocketAddr::is_ipv6);
    let mut seen = HashSet::new();
    candidates.retain(|a| seen.insert(*a));
    Ok(candidates)
}

/// Push `addr`, preceded by its embedded IPv4 if it's a NAT64-mapped IPv6
/// (well-known 64:ff9b::/96 prefix): that IPv4 is reachable even when the
/// NAT64 gateway isn't. Keeps the original (possibly SRV-resolved) port.
fn push_with_nat64(candidates: &mut Vec<SocketAddr>, addr: SocketAddr) {
    if let IpAddr::V6(v6) = addr.ip()
        && let Some(v4) = nat64_embedded_ipv4(v6)
    {
        candidates.push(SocketAddr::new(IpAddr::V4(v4), addr.port()));
    }
    candidates.push(addr);
}

/// The IPv4 embedded in a well-known-prefix (`64:ff9b::/96`) NAT64 address.
fn nat64_embedded_ipv4(addr: Ipv6Addr) -> Option<Ipv4Addr> {
    let o = addr.octets();
    (o[..12] == [0x00, 0x64, 0xff, 0x9b, 0, 0, 0, 0, 0, 0, 0, 0])
        .then(|| Ipv4Addr::new(o[12], o[13], o[14], o[15]))
}

/// `ServerAddress`'s port where none is typed.
const DEFAULT_PORT: u16 = 25565;

/// A protocol number no version uses, for asking a server its own version: a
/// version translator (ViaVersion) answers a status request with the
/// client's protocol whenever it can translate it, and with the server's
/// when it can't.
const UNKNOWN_PROTOCOL: i32 = 99_999;

/// Fetch `server`'s status response, returning the still-open connection for
/// a follow-up latency ping. Shared by the server-list ping and join-time
/// wire-version negotiation. It handshakes as an unknown version, so a
/// server behind a version translator reports its own version, which a join
/// then speaks (a 1.21.11 server behind ViaVersion is joined as 1.21.11, not
/// through Via's translation to the launched version).
pub async fn request_status(
    server: &ServerAddr,
) -> Result<(ClientboundStatusResponse, Conn), String> {
    let mut conn = connect_as(server, ClientIntention::Status, UNKNOWN_PROTOCOL)
        .await
        .map_err(|e| e.to_string())?;
    conn.write_packet(ServerboundStatusRequest {})
        .await
        .map_err(|e| format!("Status request failed: {e}"))?;
    match conn
        .read_packet::<ClientboundStatusPacket>()
        .await
        .map_err(|e| format!("Read failed: {e}"))?
    {
        ClientboundStatusPacket::StatusResponse(s) => Ok((s, conn)),
        _ => Err("Unexpected packet".into()),
    }
}

/// Opens the handshake, naming the protocol this session speaks.
pub async fn send_intention(
    conn: &mut Conn,
    host: &str,
    port: u16,
    intention: ClientIntention,
) -> std::io::Result<()> {
    send_intention_as(
        conn,
        host,
        port,
        intention,
        crate::version::session_protocol(),
    )
    .await
}

async fn send_intention_as(
    conn: &mut Conn,
    host: &str,
    port: u16,
    intention: ClientIntention,
    protocol: i32,
) -> std::io::Result<()> {
    conn.write_packet(ServerboundIntention {
        protocol_version: protocol,
        hostname: host.to_owned(),
        port,
        intention,
    })
    .await
}

#[derive(Debug, Error)]
pub enum ConnectError {
    #[error("{0}")]
    Resolve(ResolveError),
    /// No candidate accepted a socket, or the handshake could not be sent.
    #[error("{0}")]
    Io(std::io::Error),
}

/// Resolve `server` and open a handshake-stage connection with the given intent
/// to the first reachable candidate (IPv4 first), bounding each attempt by 5s.
/// Shared by the join and ping paths.
pub async fn connect(
    server: &ServerAddr,
    intention: ClientIntention,
) -> Result<Conn, ConnectError> {
    connect_as(server, intention, crate::version::session_protocol()).await
}

/// [`connect`], handshaking as `protocol`.
async fn connect_as(
    server: &ServerAddr,
    intention: ClientIntention,
    protocol: i32,
) -> Result<Conn, ConnectError> {
    let redirect = srv_redirect(server).await;
    let target = redirect.as_ref().unwrap_or(server);
    // `ConnectScreen` names the address it connects to, `ServerStatusPinger`
    // the one that was typed.
    let named = match intention {
        ClientIntention::Status => server,
        _ => target,
    };
    let candidates = resolve_candidates(target)
        .await
        .map_err(ConnectError::Resolve)?;

    let mut last_err = std::io::Error::new(std::io::ErrorKind::NotFound, "no addresses resolved");
    for addr in &candidates {
        match tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                tracing::info!("Connecting to {} (resolved: {addr})...", server.host);
                let mut conn = Conn::from_tcp(stream);
                send_intention_as(&mut conn, &named.host, named.port, intention, protocol)
                    .await
                    .map_err(ConnectError::Io)?;
                return Ok(conn);
            }
            Ok(Err(e)) => {
                tracing::warn!("Connect to {addr} failed: {e}");
                last_err = e;
            }
            Err(_) => {
                tracing::warn!("Connect to {addr} timed out");
                last_err = std::io::Error::new(std::io::ErrorKind::TimedOut, "connect timed out");
            }
        }
    }
    Err(ConnectError::Io(last_err))
}
