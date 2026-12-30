//! Pure-Rust Wake-on-LAN magic packet sender and async host reachability probe.

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket, lookup_host};

use crate::error::WolError;

/// Default Moonlight / Sunshine HTTPS/HTTP host discovery port.
pub const MOONLIGHT_HTTP_PORT: u16 = 47989;

/// Standard UDP port for Wake-on-LAN magic packets.
pub const WOL_PORT: u16 = 9;

/// Default timeout for async TCP host reachability checks.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_millis(800);

/// Validated 6-byte Ethernet MAC address for Wake-on-LAN.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacAddress([u8; 6]);

impl MacAddress {
    /// Parses a MAC address formatted as `AA:BB:CC:DD:EE:FF` or `AA-BB-CC-DD-EE-FF`.
    ///
    /// Mixed separators and invalid hex octets are rejected.
    ///
    /// # Errors
    ///
    /// Returns [`WolError::InvalidMacAddress`] if `input` is not a valid 6-byte MAC address.
    pub fn parse(input: &str) -> Result<Self, WolError> {
        let trimmed = input.trim();
        let separator = if trimmed.contains(':') && !trimmed.contains('-') {
            ':'
        } else if trimmed.contains('-') && !trimmed.contains(':') {
            '-'
        } else {
            return Err(WolError::InvalidMacAddress(trimmed.to_owned()));
        };

        let mut bytes = [0_u8; 6];
        let mut count = 0;

        for part in trimmed.split(separator) {
            if count >= 6 || part.len() != 2 {
                return Err(WolError::InvalidMacAddress(trimmed.to_owned()));
            }
            let Ok(byte) = u8::from_str_radix(part, 16) else {
                return Err(WolError::InvalidMacAddress(trimmed.to_owned()));
            };
            bytes[count] = byte;
            count += 1;
        }

        if count != 6 {
            return Err(WolError::InvalidMacAddress(trimmed.to_owned()));
        }

        Ok(Self(bytes))
    }

    /// Returns the raw 6-byte MAC address.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 6] {
        &self.0
    }

    /// Returns `true` if this MAC is neither all-zeros (`00:00:00:00:00:00`) nor broadcast
    /// (`FF:FF:FF:FF:FF:FF`).
    #[must_use]
    pub fn is_valid_wol_target(&self) -> bool {
        self.0 != [0x00; 6] && self.0 != [0xFF; 6]
    }

    /// Constructs the 102-byte Wake-on-LAN magic packet (`6x 0xFF` followed by `16x MAC`).
    #[must_use]
    pub fn magic_packet(&self) -> [u8; 102] {
        let mut packet = [0_u8; 102];
        packet[..6].fill(0xFF);
        for chunk in packet[6..].as_chunks_mut::<6>().0 {
            *chunk = self.0;
        }
        packet
    }
}

impl fmt::Display for MacAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [b0, b1, b2, b3, b4, b5] = self.0;
        write!(f, "{b0:02X}:{b1:02X}:{b2:02X}:{b3:02X}:{b4:02X}:{b5:02X}")
    }
}

/// Derives a `/24` directed broadcast address (port 9) when `address` is a non-loopback `IPv4`
/// address.
#[must_use]
pub fn derive_subnet_broadcast(address: &str) -> Option<SocketAddr> {
    let ip: Ipv4Addr = address.trim().parse().ok()?;
    if ip.is_loopback() || ip.is_broadcast() {
        return None;
    }
    let [a, b, c, d] = ip.octets();
    if d == 255 {
        return None;
    }
    Some(SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::new(a, b, c, 255),
        WOL_PORT,
    )))
}

/// Sends a Wake-on-LAN magic packet to `255.255.255.255:9` and, if `host_address` is an `IPv4`
/// address, also to its `/24` subnet broadcast address.
///
/// # Errors
///
/// Returns [`WolError::Socket`] if binding, enabling broadcast, or sending to the global broadcast
/// address fails.
pub async fn send_magic_packet(
    mac: MacAddress,
    host_address: Option<&str>,
) -> Result<(), WolError> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.set_broadcast(true)?;

    let packet = mac.magic_packet();
    let global_broadcast = SocketAddrV4::new(Ipv4Addr::BROADCAST, WOL_PORT);
    socket.send_to(&packet, global_broadcast).await?;

    if let Some(subnet_target) = host_address.and_then(derive_subnet_broadcast)
        && let Err(err) = socket.send_to(&packet, subnet_target).await
    {
        tracing::warn!(
            "Secondary subnet WoL broadcast to {subnet_target} failed (global succeeded): {err}"
        );
    }

    Ok(())
}

/// Checks whether a TCP port on `address` accepts connections within `timeout`.
pub async fn is_tcp_reachable(address: &str, port: u16, timeout: Duration) -> bool {
    matches!(
        tokio::time::timeout(timeout, TcpStream::connect((address, port))).await,
        Ok(Ok(_))
    )
}

/// Checks whether a Moonlight/Sunshine host is reachable on port [`MOONLIGHT_HTTP_PORT`].
pub async fn is_host_online(address: &str, timeout: Duration) -> bool {
    is_tcp_reachable(address, MOONLIGHT_HTTP_PORT, timeout).await
}

/// Extracts a valid, non-zero [`MacAddress`] from a Sunshine/GameStream `/serverinfo` XML body.
#[must_use]
pub fn parse_serverinfo_mac(xml: &str) -> Option<MacAddress> {
    let raw = extract_xml_tag(xml, "mac")?;
    let mac = MacAddress::parse(raw).ok()?;
    mac.is_valid_wol_target().then_some(mac)
}

/// Snapshot parsed from a Moonlight/Sunshine/Apollo `/serverinfo` XML response.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerInfoSnapshot {
    /// Non-zero host Ethernet MAC address, if reported.
    pub mac: Option<MacAddress>,
    /// Stable server `<uniqueid>` UUID, if reported.
    pub unique_id: Option<String>,
    /// Currently running GameStream/Sunshine application ID (`0` when idle).
    pub current_game_id: u32,
    /// `true` when the host reports a running/busy session (`SERVER_BUSY` or `currentgame != 0`).
    pub is_busy: bool,
}

/// Parses MAC address, `<uniqueid>`, `<currentgame>`, and `<state>` from a `/serverinfo` XML body.
#[must_use]
pub fn parse_serverinfo(xml: &str) -> ServerInfoSnapshot {
    let mac = parse_serverinfo_mac(xml);
    let unique_id = extract_xml_tag(xml, "uniqueid")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let current_game_id = extract_xml_tag(xml, "currentgame")
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let state_busy = extract_xml_tag(xml, "state")
        .is_some_and(|s| s.trim().to_ascii_uppercase().ends_with("SERVER_BUSY"));
    ServerInfoSnapshot {
        mac,
        unique_id,
        current_game_id,
        is_busy: current_game_id != 0 || state_busy,
    }
}

pub(crate) fn extract_xml_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(&xml[start..end])
}

/// Parses Linux `/proc/net/arp` content to find a valid MAC address for `target_ip`.
#[must_use]
pub fn parse_proc_net_arp(content: &str, target_ip: Ipv4Addr) -> Option<MacAddress> {
    let target_str = target_ip.to_string();
    for line in content.lines().skip(1) {
        let mut cols = line.split_whitespace();
        let ip = cols.next()?;
        let _hw_type = cols.next()?;
        let flags = cols.next()?;
        let hw_addr = cols.next()?;

        if ip == target_str
            && flags != "0x0"
            && let Ok(mac) = MacAddress::parse(hw_addr)
            && mac.is_valid_wol_target()
        {
            return Some(mac);
        }
    }
    None
}

/// Parses Windows `arp -a` output to find a valid MAC address for `target_ip`.
#[must_use]
pub fn parse_windows_arp(stdout: &str, target_ip: Ipv4Addr) -> Option<MacAddress> {
    let target_str = target_ip.to_string();
    for line in stdout.lines() {
        let mut cols = line.split_whitespace();
        let Some(ip) = cols.next() else {
            continue;
        };
        let Some(hw_addr) = cols.next() else {
            continue;
        };
        if ip == target_str
            && let Ok(mac) = MacAddress::parse(hw_addr)
            && mac.is_valid_wol_target()
        {
            return Some(mac);
        }
    }
    None
}

/// Attempts to automatically discover a host's Wake-on-LAN MAC address.
///
/// First queries `http://<address>:47989/serverinfo` for a non-zero `<mac>` element, then falls
/// back to the local OS ARP table (`/proc/net/arp` on Linux, `arp -a` on Windows).
pub async fn discover_host_mac(address: &str) -> Option<MacAddress> {
    if let Some(mac) = fetch_serverinfo_mac(address).await {
        return Some(mac);
    }

    discover_host_mac_arp_only(address).await
}

/// Looks up a host's Wake-on-LAN MAC address strictly from the local OS ARP table without
/// issuing an additional `/serverinfo` HTTP request (used when `/serverinfo` was already queried).
pub(crate) async fn discover_host_mac_arp_only(address: &str) -> Option<MacAddress> {
    let ipv4 = resolve_ipv4(address).await?;
    lookup_os_arp_mac(ipv4).await
}

/// Probes `address` on [`MOONLIGHT_HTTP_PORT`] using a single TCP connection, immediately
/// fetching `GET /serverinfo` over that same socket when reachable.
///
/// Returns `(false, None)` if the TCP connect times out or is refused, or `(true, server_info)`
/// if the host accepted the connection.
pub async fn probe_host_serverinfo(
    address: &str,
    connect_timeout: Duration,
) -> (bool, Option<ServerInfoSnapshot>) {
    probe_host_serverinfo_on_port(address, MOONLIGHT_HTTP_PORT, connect_timeout).await
}

async fn probe_host_serverinfo_on_port(
    address: &str,
    port: u16,
    connect_timeout: Duration,
) -> (bool, Option<ServerInfoSnapshot>) {
    let Ok(Ok(mut stream)) =
        tokio::time::timeout(connect_timeout, TcpStream::connect((address, port))).await
    else {
        return (false, None);
    };

    let io_timeout = Duration::from_secs(2);
    let req =
        format!("GET /serverinfo HTTP/1.0\r\nHost: {address}:{port}\r\nConnection: close\r\n\r\n");
    if tokio::time::timeout(io_timeout, stream.write_all(req.as_bytes()))
        .await
        .ok()
        .and_then(Result::ok)
        .is_none()
    {
        return (true, None);
    }

    let mut buf = Vec::with_capacity(2048);
    let _ = tokio::time::timeout(io_timeout, stream.take(16 * 1024).read_to_end(&mut buf)).await;
    if buf.is_empty() {
        return (true, None);
    }
    let body = String::from_utf8_lossy(&buf);
    (true, Some(parse_serverinfo(&body)))
}

/// Fetches and parses `http://<address>:47989/serverinfo` for MAC and active session state.
pub async fn fetch_serverinfo(address: &str) -> Option<ServerInfoSnapshot> {
    probe_host_serverinfo(address, Duration::from_secs(2))
        .await
        .1
}

async fn fetch_serverinfo_mac(address: &str) -> Option<MacAddress> {
    fetch_serverinfo(address).await.and_then(|info| info.mac)
}

async fn resolve_ipv4(address: &str) -> Option<Ipv4Addr> {
    if let Ok(ip) = address.trim().parse::<Ipv4Addr>() {
        return Some(ip);
    }
    let addrs = lookup_host((address.trim(), MOONLIGHT_HTTP_PORT))
        .await
        .ok()?;
    for addr in addrs {
        if let SocketAddr::V4(v4) = addr {
            return Some(*v4.ip());
        }
    }
    None
}

pub(crate) async fn lookup_os_arp_mac(ip: Ipv4Addr) -> Option<MacAddress> {
    #[cfg(target_os = "linux")]
    {
        let content = tokio::fs::read_to_string("/proc/net/arp").await.ok()?;
        parse_proc_net_arp(&content, ip)
    }

    #[cfg(windows)]
    {
        use std::process::Stdio;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let ip_str = ip.to_string();
        let output = tokio::process::Command::new("arp")
            .args(["-a", &ip_str])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true)
            .output()
            .await
            .ok()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        parse_windows_arp(&stdout, ip)
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = ip;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod mac_address {
        use super::*;

        #[test]
        fn parses_colon_separated_uppercase_mac() {
            let mac = MacAddress::parse("AA:BB:CC:DD:EE:FF").unwrap();
            assert_eq!(mac.as_bytes(), &[0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
            assert_eq!(mac.to_string(), "AA:BB:CC:DD:EE:FF");
        }

        #[test]
        fn parses_hyphen_separated_lowercase_mac() {
            let mac = MacAddress::parse("01-23-45-67-89-ab").unwrap();
            assert_eq!(mac.as_bytes(), &[0x01, 0x23, 0x45, 0x67, 0x89, 0xAB]);
            assert_eq!(mac.to_string(), "01:23:45:67:89:AB");
        }

        #[test]
        fn rejects_mixed_separators() {
            let err = MacAddress::parse("AA:BB-CC:DD:EE:FF").unwrap_err();
            assert!(matches!(err, WolError::InvalidMacAddress(_)));
        }

        #[test]
        fn rejects_invalid_hex_digits() {
            let err = MacAddress::parse("GG:BB:CC:DD:EE:FF").unwrap_err();
            assert!(matches!(err, WolError::InvalidMacAddress(_)));
        }

        #[test]
        fn rejects_wrong_octet_count() {
            let err = MacAddress::parse("AA:BB:CC:DD:EE").unwrap_err();
            assert!(matches!(err, WolError::InvalidMacAddress(_)));
        }

        #[test]
        fn magic_packet_contains_sync_stream_and_sixteen_mac_copies() {
            let mac = MacAddress::parse("10:20:30:40:50:60").unwrap();
            let packet = mac.magic_packet();
            assert_eq!(&packet[..6], &[0xFF; 6]);
            for i in 0..16 {
                let start = 6 + i * 6;
                assert_eq!(&packet[start..start + 6], mac.as_bytes());
            }
        }
    }

    #[test]
    fn derive_subnet_broadcast_computes_slash24_for_ipv4() {
        let target = derive_subnet_broadcast("192.168.1.42");
        assert_eq!(
            target,
            Some(SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::new(192, 168, 1, 255),
                WOL_PORT
            )))
        );
    }

    #[test]
    fn derive_subnet_broadcast_returns_none_for_hostname_and_loopback() {
        assert_eq!(derive_subnet_broadcast("gaming-pc.local"), None);
        assert_eq!(derive_subnet_broadcast("127.0.0.1"), None);
    }

    #[tokio::test]
    async fn is_tcp_reachable_detects_open_and_closed_ports() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        assert!(is_tcp_reachable("127.0.0.1", port, Duration::from_millis(200)).await);

        drop(listener);
        assert!(!is_tcp_reachable("127.0.0.1", port, Duration::from_millis(200)).await);
    }

    #[tokio::test]
    async fn probe_host_serverinfo_reuses_single_tcp_connection() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut req_buf = [0_u8; 256];
                let _ = sock.read(&mut req_buf).await;
                let resp = "HTTP/1.0 200 OK\r\n\r\n<root><mac>AA:BB:CC:DD:EE:FF</mac><state>SUNSHINE_SERVER_FREE</state><currentgame>0</currentgame></root>";
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let (online, info) =
            probe_host_serverinfo_on_port("127.0.0.1", port, Duration::from_millis(500)).await;
        let _ = server.await;

        assert!(online);
        let info = info.expect("expected parsed serverinfo");
        assert_eq!(
            info.mac.map(|m| m.to_string()),
            Some("AA:BB:CC:DD:EE:FF".to_owned())
        );
        assert!(!info.is_busy);
    }

    #[test]
    fn parse_serverinfo_mac_extracts_valid_and_rejects_zero_mac() {
        let valid = "<root><mac>AA:BB:CC:DD:EE:FF</mac></root>";
        assert_eq!(
            parse_serverinfo_mac(valid).map(|m| m.to_string()),
            Some("AA:BB:CC:DD:EE:FF".to_owned())
        );

        let zero = "<root><mac>00:00:00:00:00:00</mac></root>";
        assert_eq!(parse_serverinfo_mac(zero), None);
    }

    #[test]
    fn parse_serverinfo_extracts_busy_state_and_current_game_id() {
        let busy_xml = "<root><mac>AA:BB:CC:DD:EE:FF</mac><state>SUNSHINE_SERVER_BUSY</state><currentgame>881448767</currentgame></root>";
        let info = parse_serverinfo(busy_xml);
        assert!(info.is_busy);
        assert_eq!(info.current_game_id, 881_448_767);
        assert_eq!(
            info.mac.map(|m| m.to_string()),
            Some("AA:BB:CC:DD:EE:FF".to_owned())
        );

        let free_xml =
            "<root><state>SUNSHINE_SERVER_FREE</state><currentgame>0</currentgame></root>";
        let idle = parse_serverinfo(free_xml);
        assert!(!idle.is_busy);
        assert_eq!(idle.current_game_id, 0);
    }

    #[test]
    fn parse_proc_net_arp_finds_complete_entry() {
        let fixture = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.1.42     0x1         0x2         aa:bb:cc:dd:ee:ff     *        eth0
192.168.1.99     0x1         0x0         00:00:00:00:00:00     *        eth0
";
        assert_eq!(
            parse_proc_net_arp(fixture, Ipv4Addr::new(192, 168, 1, 42)).map(|m| m.to_string()),
            Some("AA:BB:CC:DD:EE:FF".to_owned())
        );
        assert_eq!(
            parse_proc_net_arp(fixture, Ipv4Addr::new(192, 168, 1, 99)),
            None
        );
    }

    #[test]
    fn parse_windows_arp_finds_matching_ipv4_entry() {
        let fixture = "\
Interface: 192.168.1.10 --- 0x6
  Internet Address      Physical Address      Type
  192.168.1.42          10-20-30-40-50-60     dynamic
";
        assert_eq!(
            parse_windows_arp(fixture, Ipv4Addr::new(192, 168, 1, 42)).map(|m| m.to_string()),
            Some("10:20:30:40:50:60".to_owned())
        );
    }
}
