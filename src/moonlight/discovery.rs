//! Pure-Rust local Moonlight / Sunshine / Apollo host discovery over `mDNS`
//! (`_nvstream._tcp.local.`), `/serverinfo` XML enrichment, and Linux `/proc/net/arp` MAC fallback.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use mdns_sd::{ScopedIp, ServiceDaemon, ServiceEvent};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinSet;

use crate::config::HostConfig;
use crate::moonlight::service::StreamSuspension;
use crate::moonlight::wol::{self, MacAddress};

/// Official `GameStream` / Sunshine / Apollo `mDNS` service type.
pub const NVSTREAM_SERVICE_TYPE: &str = "_nvstream._tcp.local.";

/// Bounded `mDNS` discovery burst run automatically on launcher startup.
pub const STARTUP_DISCOVERY_DURATION: Duration = Duration::from_secs(8);

/// Bounded `mDNS` discovery burst run when the Add Host screen opens or the user clicks Refresh.
pub const ACTIVE_DISCOVERY_DURATION: Duration = Duration::from_secs(15);

/// Short HTTP timeout for enriching resolved `_nvstream._tcp.local.` hosts via `/serverinfo`.
pub const SERVERINFO_TIMEOUT: Duration = Duration::from_secs(2);

/// A Moonlight / Sunshine / Apollo streaming host discovered on the local LAN via `mDNS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredHost {
    /// Display hostname (from `/serverinfo` `<hostname>`, falling back to `mDNS` instance name).
    pub hostname: String,
    /// Selected routable IP address string (preferring `IPv4` over `IPv6` link-local).
    pub address: String,
    /// HTTP port advertised by the `_nvstream._tcp.local.` SRV record (typically `47989`).
    pub port: u16,
    /// Stable server UUID from `/serverinfo` `<uniqueid>`, if available.
    pub unique_id: Option<String>,
    /// Valid non-zero Wake-on-LAN MAC address (from `/serverinfo` or Linux ARP fallback).
    pub mac_address: Option<String>,
}

/// Metadata parsed from a Sunshine / Apollo / `GameStream` `GET /serverinfo` XML response.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiscoveredServerInfo {
    /// `<hostname>` value (trimmed, XML-unescaped, non-empty).
    pub hostname: Option<String>,
    /// `<uniqueid>` value (trimmed, non-empty).
    pub unique_id: Option<String>,
    /// Valid non-zero `<mac>` address (`00:00:00:00:00:00` and malformed values become `None`).
    pub mac_address: Option<MacAddress>,
}

/// Result of reconciling a [`DiscoveredHost`] against already-configured [`HostConfig`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconcileOutcome {
    /// Matched an existing saved host; optionally updated its DHCP IP, `unique_id`, or missing MAC.
    UpdatedExisting {
        /// Zero-based index into `saved_hosts`.
        host_index: usize,
        /// `true` if any field on the saved host changed and should be persisted.
        changed: bool,
        /// `true` specifically when the host's LAN IP address changed (e.g. DHCP lease renewal).
        ip_changed: bool,
    },
    /// Host is not yet configured; callers should surface it as a nearby discoverable PC.
    NewHost,
}

/// Returns `true` when `v6` is an `IPv6` link-local address (`fe80::/10`).
#[must_use]
const fn is_ipv6_link_local(v6: Ipv6Addr) -> bool {
    (v6.segments()[0] & 0xffc0) == 0xfe80
}

/// Ranks an [`IpAddr`] for `_nvstream._tcp.local.` connectivity, returning `None` for unusable
/// loopback, unspecified, or multicast addresses.
///
/// Lower tiers are preferred:
/// - `0`: Routable `IPv4` (private LAN / global, excluding `169.254.0.0/16`)
/// - `1`: Link-local `IPv4` (`169.254.0.0/16`)
/// - `2`: Routable `IPv6` (global / ULA, excluding `fe80::/10`)
/// - `3`: Link-local `IPv6` (`fe80::/10`)
#[must_use]
const fn address_priority_tier(ip: IpAddr) -> Option<u8> {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return None;
    }
    match ip {
        IpAddr::V4(v4) if !v4.is_link_local() => Some(0),
        IpAddr::V4(_) => Some(1),
        IpAddr::V6(v6) if !is_ipv6_link_local(v6) => Some(2),
        IpAddr::V6(_) => Some(3),
    }
}

/// Selects the best reachable IP address advertised by a `_nvstream._tcp.local.` `mDNS` record.
///
/// Strictly ignores loopback (`127.0.0.0/8`, `::1`), unspecified (`0.0.0.0`, `::`), and multicast
/// addresses, and strongly prefers routable `IPv4` addresses over `IPv6` link-local addresses.
#[must_use]
pub fn select_best_address(addrs: impl IntoIterator<Item = IpAddr>) -> Option<IpAddr> {
    let mut best: Option<(u8, String, IpAddr)> = None;
    for ip in addrs {
        let Some(tier) = address_priority_tier(ip) else {
            continue;
        };
        let key = ip.to_string();
        let replace = match &best {
            None => true,
            Some((best_tier, best_key, _)) => (tier, &key) < (*best_tier, best_key),
        };
        if replace {
            best = Some((tier, key, ip));
        }
    }
    best.map(|(_, _, ip)| ip)
}

/// Parses `<hostname>`, `<uniqueid>`, and valid non-zero `<mac>` from a `/serverinfo` XML body.
///
/// Treats placeholder all-zeros MACs (`00:00:00:00:00:00`), broadcast MACs, and malformed MACs
/// as `None` so Sunshine's unauthenticated HTTP placeholder never overwrites a real Wake-on-LAN MAC.
#[must_use]
pub fn parse_discovered_serverinfo(xml: &str) -> DiscoveredServerInfo {
    let hostname = wol::extract_xml_tag(xml, "hostname")
        .map(|raw| unescape_basic_xml(raw.trim()))
        .filter(|s| !s.is_empty());
    let unique_id = wol::extract_xml_tag(xml, "uniqueid")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mac_address = wol::parse_serverinfo_mac(xml);

    DiscoveredServerInfo {
        hostname,
        unique_id,
        mac_address,
    }
}

fn unescape_basic_xml(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// Derives a clean display hostname from an `mDNS` service fullname or host record when
/// `/serverinfo` `<hostname>` is unavailable.
#[must_use]
pub fn fallback_hostname_from_mdns(fullname: &str, host: &str) -> String {
    let from_fullname = fullname
        .trim()
        .strip_suffix(NVSTREAM_SERVICE_TYPE)
        .unwrap_or(fullname.trim())
        .trim_end_matches('.');
    if !from_fullname.is_empty() {
        return from_fullname.to_owned();
    }
    let from_host = host
        .trim()
        .trim_end_matches('.')
        .strip_suffix(".local")
        .unwrap_or_else(|| host.trim().trim_end_matches('.'));
    if !from_host.is_empty() {
        return from_host.to_owned();
    }
    "Streaming PC".to_owned()
}

/// Reconciles `discovered` against `saved_hosts` by `<uniqueid>`, valid MAC address, or IP address.
///
/// When a saved host matches:
/// - Automatically updates `address` if its DHCP IP changed on the LAN.
/// - Backfills `unique_id` when missing.
/// - Backfills `mac_address` ONLY when missing and `discovered.mac_address` is a valid non-zero MAC
///   (never overwriting an existing valid MAC or saving `00:00:00:00:00:00`).
pub fn reconcile_discovered_host(
    saved_hosts: &mut [HostConfig],
    discovered: &DiscoveredHost,
) -> ReconcileOutcome {
    let disc_uid = discovered
        .unique_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let disc_valid_mac = discovered
        .mac_address
        .as_deref()
        .and_then(|raw| MacAddress::parse(raw).ok())
        .filter(MacAddress::is_valid_wol_target);
    let disc_addr = discovered.address.trim();

    let matched_idx = disc_uid
        .and_then(|uid| {
            saved_hosts.iter().position(|h| {
                h.unique_id
                    .as_deref()
                    .is_some_and(|saved_uid| saved_uid.trim().eq_ignore_ascii_case(uid))
            })
        })
        .or_else(|| {
            disc_valid_mac.and_then(|mac| {
                saved_hosts.iter().position(|h| {
                    h.mac_address
                        .as_deref()
                        .and_then(|raw| MacAddress::parse(raw).ok())
                        .filter(MacAddress::is_valid_wol_target)
                        .is_some_and(|saved_mac| saved_mac == mac)
                })
            })
        })
        .or_else(|| {
            (!disc_addr.is_empty()).then(|| {
                saved_hosts
                    .iter()
                    .position(|h| h.address.trim().eq_ignore_ascii_case(disc_addr))
            })?
        });

    let Some(host_index) = matched_idx else {
        return ReconcileOutcome::NewHost;
    };

    let host = &mut saved_hosts[host_index];
    let mut changed = false;
    let mut ip_changed = false;

    if !disc_addr.is_empty() && !host.address.trim().eq_ignore_ascii_case(disc_addr) {
        disc_addr.clone_into(&mut host.address);
        changed = true;
        ip_changed = true;
    }

    if host.unique_id.is_none()
        && let Some(uid) = disc_uid
    {
        host.unique_id = Some(uid.to_owned());
        changed = true;
    }

    if host.mac_address.is_none()
        && let Some(mac) = disc_valid_mac
    {
        host.mac_address = Some(mac.to_string());
        changed = true;
    }

    ReconcileOutcome::UpdatedExisting {
        host_index,
        changed,
        ip_changed,
    }
}

/// Inserts or updates `discovered` in `list`, deduplicating by `unique_id`, valid `mac_address`,
/// or `address` and keeping the list sorted alphabetically by hostname.
pub fn upsert_discovered_host(list: &mut Vec<DiscoveredHost>, discovered: DiscoveredHost) {
    let disc_uid = discovered
        .unique_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let disc_mac = discovered
        .mac_address
        .as_deref()
        .and_then(|raw| MacAddress::parse(raw).ok())
        .filter(MacAddress::is_valid_wol_target);

    let existing_idx = disc_uid
        .and_then(|uid| {
            list.iter().position(|entry| {
                entry
                    .unique_id
                    .as_deref()
                    .is_some_and(|u| u.trim().eq_ignore_ascii_case(uid))
            })
        })
        .or_else(|| {
            disc_mac.and_then(|mac| {
                list.iter().position(|entry| {
                    entry
                        .mac_address
                        .as_deref()
                        .and_then(|raw| MacAddress::parse(raw).ok())
                        .filter(MacAddress::is_valid_wol_target)
                        .is_some_and(|m| m == mac)
                })
            })
        })
        .or_else(|| {
            list.iter()
                .position(|entry| entry.address.eq_ignore_ascii_case(&discovered.address))
        });

    if let Some(idx) = existing_idx {
        let slot = &mut list[idx];
        if !discovered.hostname.trim().is_empty() {
            slot.hostname = discovered.hostname;
        }
        slot.address = discovered.address;
        slot.port = discovered.port;
        if discovered.unique_id.is_some() {
            slot.unique_id = discovered.unique_id;
        }
        if disc_mac.is_some() {
            slot.mac_address = disc_mac.map(|m| m.to_string());
        }
    } else {
        let mut clean = discovered;
        clean.mac_address = disc_mac.map(|m| m.to_string());
        list.push(clean);
    }

    list.sort_by(|a, b| {
        a.hostname
            .to_ascii_lowercase()
            .cmp(&b.hostname.to_ascii_lowercase())
            .then_with(|| a.address.cmp(&b.address))
    });
}

/// Issues a short-timeout `GET http://<ip>:<port>/serverinfo` request strictly against an IP and
/// port resolved from a `_nvstream._tcp.local.` SRV record.
pub async fn fetch_discovered_serverinfo(ip: IpAddr, port: u16) -> Option<DiscoveredServerInfo> {
    if port == 0 || address_priority_tier(ip).is_none() {
        return None;
    }

    let mut stream = tokio::time::timeout(SERVERINFO_TIMEOUT, TcpStream::connect((ip, port)))
        .await
        .ok()?
        .ok()?;

    let host_header = match ip {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    };
    let req =
        format!("GET /serverinfo HTTP/1.0\r\nHost: {host_header}\r\nConnection: close\r\n\r\n");
    tokio::time::timeout(SERVERINFO_TIMEOUT, stream.write_all(req.as_bytes()))
        .await
        .ok()?
        .ok()?;

    let mut buf = Vec::with_capacity(2048);
    let _ = tokio::time::timeout(
        SERVERINFO_TIMEOUT,
        stream.take(16 * 1024).read_to_end(&mut buf),
    )
    .await;
    if buf.is_empty() {
        return None;
    }

    let body = String::from_utf8_lossy(&buf);
    Some(parse_discovered_serverinfo(&body))
}

/// Enriches a resolved `_nvstream._tcp.local.` host via `/serverinfo` and immediate OS ARP lookup
/// (`/proc/net/arp` on Linux) when `<mac>` is missing or all-zeros.
pub async fn enrich_resolved_host(ip: IpAddr, port: u16, fallback_name: String) -> DiscoveredHost {
    let serverinfo = fetch_discovered_serverinfo(ip, port).await;
    let mut mac = serverinfo.as_ref().and_then(|info| info.mac_address);

    // Immediately after `/serverinfo` succeeds on an IPv4 host, the kernel ARP table is populated
    // for same-subnet peers, allowing zero-dependency MAC extraction even when Sunshine returns
    // `00:00:00:00:00:00` on unauthenticated HTTP requests.
    if serverinfo.is_some()
        && mac.is_none()
        && let IpAddr::V4(ipv4) = ip
    {
        mac = wol::lookup_os_arp_mac(ipv4).await;
    }

    let hostname = serverinfo
        .as_ref()
        .and_then(|info| info.hostname.clone())
        .unwrap_or(fallback_name);
    let unique_id = serverinfo.and_then(|info| info.unique_id);

    DiscoveredHost {
        hostname,
        address: ip.to_string(),
        port,
        unique_id,
        mac_address: mac.map(|m| m.to_string()),
    }
}

/// Runs a bounded pure-Rust `mDNS` browse strictly for `_nvstream._tcp.local.`, enriching each
/// resolved host asynchronously and shutting down cleanly on timeout, cancellation, or stream start.
pub async fn run_mdns_browse<F>(
    duration: Duration,
    suspension: Arc<StreamSuspension>,
    mut cancel_rx: oneshot::Receiver<()>,
    mut on_discovered: F,
) where
    F: FnMut(DiscoveredHost) + Send,
{
    if suspension.is_active() {
        return;
    }

    let mdns = match ServiceDaemon::new() {
        Ok(daemon) => daemon,
        Err(err) => {
            tracing::warn!("Could not start mDNS discovery daemon: {err}");
            return;
        }
    };

    let receiver = match mdns.browse(NVSTREAM_SERVICE_TYPE) {
        Ok(rx) => rx,
        Err(err) => {
            tracing::warn!("Could not browse {NVSTREAM_SERVICE_TYPE}: {err}");
            let _ = tokio::task::spawn_blocking(move || {
                let _ = mdns.shutdown();
            })
            .await;
            return;
        }
    };

    let deadline = tokio::time::Instant::now() + duration;
    let mut probed: HashSet<(IpAddr, u16)> = HashSet::new();
    let mut enrich_tasks: JoinSet<DiscoveredHost> = JoinSet::new();

    loop {
        if suspension.is_active() {
            break;
        }

        tokio::select! {
            _ = &mut cancel_rx => break,
            () = tokio::time::sleep_until(deadline) => break,
            () = suspension.wait_for_change() => {
                if suspension.is_active() {
                    break;
                }
            }
            event_res = receiver.recv_async() => {
                match event_res {
                    Ok(ServiceEvent::ServiceResolved(info)) => {
                        let port = info.get_port();
                        if port == 0 {
                            continue;
                        }
                        let selected = select_best_address(
                            info.get_addresses().iter().map(ScopedIp::to_ip_addr),
                        );
                        let Some(ip) = selected else {
                            continue;
                        };
                        if !probed.insert((ip, port)) {
                            continue;
                        }
                        let fallback =
                            fallback_hostname_from_mdns(info.get_fullname(), info.get_hostname());
                        enrich_tasks.spawn(async move {
                            enrich_resolved_host(ip, port, fallback).await
                        });
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            Some(joined) = enrich_tasks.join_next(), if !enrich_tasks.is_empty() => {
                if let Ok(host) = joined {
                    on_discovered(host);
                }
            }
        }
    }

    // Drain any nearly-finished enrichment tasks only if we hit the natural timeout (not cancel/stream).
    if !suspension.is_active() && cancel_rx.try_recv().is_err() {
        let drain_deadline = tokio::time::Instant::now() + Duration::from_millis(600);
        while !enrich_tasks.is_empty() {
            tokio::select! {
                () = tokio::time::sleep_until(drain_deadline) => break,
                () = suspension.wait_for_change() => {
                    if suspension.is_active() {
                        break;
                    }
                }
                Some(joined) = enrich_tasks.join_next() => {
                    if let Ok(host) = joined {
                        on_discovered(host);
                    }
                }
            }
        }
    }
    enrich_tasks.abort_all();

    let _ = mdns.stop_browse(NVSTREAM_SERVICE_TYPE);
    let _ = tokio::task::spawn_blocking(move || {
        let _ = mdns.shutdown();
    })
    .await;
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    #[test]
    fn select_best_address_filters_loopback_unspecified_and_prefers_ipv4_over_ipv6_link_local() {
        let unusable = [
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::new(127, 0, 1, 1)),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        ];
        assert_eq!(select_best_address(unusable), None);

        // Routable IPv4 beats IPv6 link-local and loopback.
        let mixed = [
            IpAddr::V6("fe80::1a2b:3c4d:5e6f:7890".parse().unwrap()),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 42)),
            IpAddr::V6("2001:db8::1".parse().unwrap()),
        ];
        assert_eq!(
            select_best_address(mixed),
            Some(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 42)))
        );

        // Routable IPv6 beats IPv6 link-local when no IPv4 exists.
        let v6_only = [
            IpAddr::V6("fe80::1".parse().unwrap()),
            IpAddr::V6("fd00::1234".parse().unwrap()),
        ];
        assert_eq!(
            select_best_address(v6_only),
            Some(IpAddr::V6("fd00::1234".parse().unwrap()))
        );
    }

    #[test]
    fn parse_discovered_serverinfo_extracts_hostname_uniqueid_and_ignores_zero_mac() {
        let sunshine_http_xml = "\
<?xml version=\"1.0\" encoding=\"utf-8\"?>
<root status_code=\"200\">
  <hostname>LivingRoom &amp; Gaming PC</hostname>
  <uniqueid>8F4B6A12-3456-7890-ABCD-EF0123456789</uniqueid>
  <mac>00:00:00:00:00:00</mac>
  <state>SUNSHINE_SERVER_FREE</state>
</root>";
        let info = parse_discovered_serverinfo(sunshine_http_xml);
        assert_eq!(info.hostname.as_deref(), Some("LivingRoom & Gaming PC"));
        assert_eq!(
            info.unique_id.as_deref(),
            Some("8F4B6A12-3456-7890-ABCD-EF0123456789")
        );
        assert_eq!(info.mac_address, None);

        let valid_mac_xml = "<root><hostname>Office-PC</hostname><uniqueid>abc-123</uniqueid><mac>aa:bb:cc:dd:ee:11</mac></root>";
        let info2 = parse_discovered_serverinfo(valid_mac_xml);
        assert_eq!(info2.hostname.as_deref(), Some("Office-PC"));
        assert_eq!(info2.unique_id.as_deref(), Some("abc-123"));
        assert_eq!(
            info2.mac_address.map(|m| m.to_string()),
            Some("AA:BB:CC:DD:EE:11".to_owned())
        );

        let malformed_mac_xml = "<root><mac>not-a-mac</mac></root>";
        assert_eq!(
            parse_discovered_serverinfo(malformed_mac_xml).mac_address,
            None
        );
    }

    #[test]
    fn reconcile_discovered_host_deduplicates_updates_dhcp_ip_and_backfills_wol_mac_safely() {
        let mut host = HostConfig::new("host-1", "Gaming PC", "192.0.2.10");
        host.unique_id = Some("UUID-1111".to_owned());
        host.mac_address = Some("10:20:30:40:50:60".to_owned());
        let mut saved = vec![host];

        // Same uniqueid at a new DHCP IP, with placeholder all-zero MAC:
        // must update IP AND preserve existing valid MAC (never overwrite with 00:00:00:00:00:00).
        let dhcp_moved = DiscoveredHost {
            hostname: "Gaming PC".to_owned(),
            address: "192.0.2.55".to_owned(),
            port: 47989,
            unique_id: Some("uuid-1111".to_owned()),
            mac_address: Some("00:00:00:00:00:00".to_owned()),
        };
        assert_eq!(
            reconcile_discovered_host(&mut saved, &dhcp_moved),
            ReconcileOutcome::UpdatedExisting {
                host_index: 0,
                changed: true,
                ip_changed: true,
            }
        );
        assert_eq!(saved[0].address, "192.0.2.55");
        assert_eq!(saved[0].mac_address.as_deref(), Some("10:20:30:40:50:60"));

        // Second host saved manually by IP with no uniqueid or MAC: matching by IP backfills both.
        saved.push(HostConfig::new("host-2", "Workstation", "192.0.2.80"));
        let backfill = DiscoveredHost {
            hostname: "Workstation".to_owned(),
            address: "192.0.2.80".to_owned(),
            port: 47989,
            unique_id: Some("UUID-2222".to_owned()),
            mac_address: Some("aa:bb:cc:dd:ee:22".to_owned()),
        };
        assert_eq!(
            reconcile_discovered_host(&mut saved, &backfill),
            ReconcileOutcome::UpdatedExisting {
                host_index: 1,
                changed: true,
                ip_changed: false,
            }
        );
        assert_eq!(saved[1].unique_id.as_deref(), Some("UUID-2222"));
        assert_eq!(saved[1].mac_address.as_deref(), Some("AA:BB:CC:DD:EE:22"));

        // Unknown PC is reported as NewHost.
        let brand_new = DiscoveredHost {
            hostname: "HTPC".to_owned(),
            address: "192.0.2.99".to_owned(),
            port: 47989,
            unique_id: Some("UUID-3333".to_owned()),
            mac_address: Some("AA:BB:CC:DD:EE:33".to_owned()),
        };
        assert_eq!(
            reconcile_discovered_host(&mut saved, &brand_new),
            ReconcileOutcome::NewHost
        );
    }

    #[test]
    fn upsert_discovered_host_deduplicates_and_merges_metadata() {
        let mut list = Vec::new();
        upsert_discovered_host(
            &mut list,
            DiscoveredHost {
                hostname: "GamingPC".to_owned(),
                address: "192.0.2.10".to_owned(),
                port: 47989,
                unique_id: Some("UUID-A".to_owned()),
                mac_address: Some("00:00:00:00:00:00".to_owned()),
            },
        );
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].mac_address, None);

        // Same unique_id with new IP and valid MAC merges in-place instead of duplicating.
        upsert_discovered_host(
            &mut list,
            DiscoveredHost {
                hostname: "Gaming PC".to_owned(),
                address: "192.0.2.20".to_owned(),
                port: 47989,
                unique_id: Some("uuid-a".to_owned()),
                mac_address: Some("aa:bb:cc:dd:ee:44".to_owned()),
            },
        );
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].hostname, "Gaming PC");
        assert_eq!(list[0].address, "192.0.2.20");
        assert_eq!(list[0].mac_address.as_deref(), Some("AA:BB:CC:DD:EE:44"));
    }

    #[test]
    fn fallback_hostname_from_mdns_strips_service_suffix() {
        assert_eq!(
            fallback_hostname_from_mdns("GamingPC._nvstream._tcp.local.", "GamingPC.local."),
            "GamingPC"
        );
        assert_eq!(
            fallback_hostname_from_mdns("", "LivingRoom.local."),
            "LivingRoom"
        );
    }
}
