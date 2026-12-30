//! Wi-Fi management via `nmcli` with pure stdout parsers.

use std::collections::HashMap;
use std::time::Duration;

use crate::error::SystemError;
use crate::system::{run_linux_command, run_linux_command_timeout};

/// Parsed row from `nmcli -t -f DEVICE,TYPE,STATE,CONNECTION dev status` for Wi-Fi interfaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NmcliWifiDevice {
    /// Interface name (e.g. `"wlan0"`, `"wlp2s0"`).
    pub device: String,
    /// `NetworkManager` state (e.g. `"connected"`, `"disconnected"`, `"unmanaged"`, `"unavailable"`).
    pub state: String,
    /// Active connection name if connected.
    pub connection: String,
}

/// Extracts Wi-Fi device states from `nmcli -t -f DEVICE,TYPE,STATE,CONNECTION dev status`.
#[must_use]
pub fn parse_nmcli_wifi_devices(stdout: &str) -> Vec<NmcliWifiDevice> {
    let mut devices = Vec::new();
    for line in stdout.lines() {
        let fields = split_nmcli_terse_fields(line);
        if fields.len() < 4 {
            continue;
        }
        if fields[1].trim() != "wifi" {
            continue;
        }
        devices.push(NmcliWifiDevice {
            device: fields[0].trim().to_owned(),
            state: fields[2].trim().to_owned(),
            connection: fields[3].trim().to_owned(),
        });
    }
    devices
}

/// Extracts the connected SSID from `iw dev <iface> link` output.
#[must_use]
pub fn parse_iw_link_ssid(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(ssid) = trimmed.strip_prefix("SSID:") {
            let ssid = ssid.trim();
            if !ssid.is_empty() {
                return Some(ssid.to_owned());
            }
        }
    }
    None
}

/// Ensures an already-connected Wi-Fi SSID reported by `nmcli dev status` is present in `list`
/// even when the scan cache returned empty or omitted the active AP.
pub fn ensure_connected_ssid_present(list: &mut Vec<WifiNetwork>, connected_ssid: &str) {
    let ssid = connected_ssid.trim();
    if ssid.is_empty() {
        return;
    }
    if let Some(existing) = list.iter_mut().find(|n| n.ssid == ssid) {
        existing.in_use = true;
    } else {
        list.insert(
            0,
            WifiNetwork {
                in_use: true,
                ssid: ssid.to_owned(),
                signal: 100,
                security: "WPA2".to_owned(),
            },
        );
    }
}

/// A discovered Wi-Fi access point deduplicated by SSID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    /// Whether this network is currently connected.
    pub in_use: bool,
    /// Network SSID.
    pub ssid: String,
    /// Signal strength percentage (`0..=100`).
    pub signal: u8,
    /// Security string reported by `nmcli` (e.g. `"WPA2"`, `"WPA3"`, or `""` for open).
    pub security: String,
}

impl WifiNetwork {
    /// Returns `true` if connecting to this network requires a password.
    #[must_use]
    pub fn is_secured(&self) -> bool {
        let sec = self.security.trim();
        !sec.is_empty() && sec != "--"
    }
}

/// Parses `nmcli -t -f IN-USE,SSID,SIGNAL,SECURITY dev wifi list` output, deduplicating by SSID
/// (keeping the strongest signal and preserving `in_use`).
#[must_use]
pub fn parse_nmcli_wifi_list(stdout: &str) -> Vec<WifiNetwork> {
    let mut by_ssid: HashMap<String, WifiNetwork> = HashMap::new();

    for line in stdout.lines() {
        let fields = split_nmcli_terse_fields(line);
        if fields.len() < 4 {
            continue;
        }
        let in_use = fields[0].trim() == "*";
        let ssid = fields[1].trim();
        if ssid.is_empty() {
            continue;
        }
        let signal = fields[2].trim().parse::<u8>().unwrap_or(0).min(100);
        let security = fields[3].trim().to_owned();

        by_ssid
            .entry(ssid.to_owned())
            .and_modify(|existing| {
                existing.in_use |= in_use;
                if signal > existing.signal {
                    existing.signal = signal;
                    existing.security.clone_from(&security);
                }
            })
            .or_insert_with(|| WifiNetwork {
                in_use,
                ssid: ssid.to_owned(),
                signal,
                security,
            });
    }

    let mut list: Vec<WifiNetwork> = by_ssid.into_values().collect();
    list.sort_by(|a, b| {
        b.in_use
            .cmp(&a.in_use)
            .then_with(|| b.signal.cmp(&a.signal))
            .then_with(|| a.ssid.cmp(&b.ssid))
    });
    list
}

/// Parses `nmcli -t -f TYPE,STATE,CONNECTION dev status` into a concise top-bar status label.
#[must_use]
pub fn parse_nmcli_device_status(stdout: &str) -> String {
    let mut wifi_conn: Option<String> = None;
    let mut ethernet_connected = false;

    for line in stdout.lines() {
        let fields = split_nmcli_terse_fields(line);
        if fields.len() < 3 {
            continue;
        }
        let dev_type = fields[0].trim();
        let state = fields[1].trim();
        let conn = fields[2].trim();

        if state == "connected" {
            if dev_type == "ethernet" {
                ethernet_connected = true;
            } else if dev_type == "wifi" {
                wifi_conn = Some(if conn.is_empty() {
                    "Wi-Fi".to_owned()
                } else {
                    format!("Wi-Fi: {conn}")
                });
            }
        }
    }

    if ethernet_connected {
        "Ethernet".to_owned()
    } else if let Some(wifi) = wifi_conn {
        wifi
    } else {
        "Offline".to_owned()
    }
}

fn split_nmcli_terse_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut escaped = false;

    for ch in line.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == ':' {
            fields.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
    }
    fields.push(current);
    fields
}

/// Scans and lists available Wi-Fi networks via `nmcli` with bounded timeouts and clear
/// diagnostics when the Wi-Fi adapter is unmanaged by `NetworkManager` (e.g. Debian
/// `/etc/network/interfaces`).
///
/// # Errors
///
/// Returns [`SystemError`] if `nmcli` is unavailable, fails, or the Wi-Fi adapter is unmanaged.
pub async fn list_networks(rescan: bool) -> Result<Vec<WifiNetwork>, SystemError> {
    let rescan_mode = if rescan { "yes" } else { "auto" };
    let scan_res = run_linux_command_timeout(
        "nmcli",
        &[
            "-t",
            "-f",
            "IN-USE,SSID,SIGNAL,SECURITY",
            "dev",
            "wifi",
            "list",
            "--rescan",
            rescan_mode,
        ],
        Duration::from_secs(12),
    )
    .await;

    let stdout = match scan_res {
        Ok(out) => out,
        Err(err @ SystemError::Unavailable(_)) => return Err(err),
        Err(primary_err) => {
            // If an active rescan timed out or was rejected while busy, fall back to cached APs.
            if rescan {
                match run_linux_command_timeout(
                    "nmcli",
                    &[
                        "-t",
                        "-f",
                        "IN-USE,SSID,SIGNAL,SECURITY",
                        "dev",
                        "wifi",
                        "list",
                        "--rescan",
                        "no",
                    ],
                    Duration::from_secs(5),
                )
                .await
                {
                    Ok(cached) => cached,
                    Err(_) => return Err(primary_err),
                }
            } else {
                return Err(primary_err);
            }
        }
    };

    let mut list = parse_nmcli_wifi_list(&stdout);

    // Inspect NetworkManager Wi-Fi device status to catch unmanaged/disabled adapters or ensure
    // the currently active SSID is always represented.
    if let Ok(dev_stdout) = run_linux_command_timeout(
        "nmcli",
        &["-t", "-f", "DEVICE,TYPE,STATE,CONNECTION", "dev", "status"],
        Duration::from_secs(5),
    )
    .await
    {
        let wifi_devs = parse_nmcli_wifi_devices(&dev_stdout);
        for dev in &wifi_devs {
            if dev.state == "connected" && !dev.connection.is_empty() {
                ensure_connected_ssid_present(&mut list, &dev.connection);
            }
        }

        if list.is_empty() {
            let has_managed = wifi_devs
                .iter()
                .any(|d| d.state != "unmanaged" && d.state != "unavailable");
            if !has_managed {
                if let Some(unmanaged) = wifi_devs.iter().find(|d| d.state == "unmanaged") {
                    let active_ssid = detect_active_wifi_ssid(&unmanaged.device).await;
                    let detail = match active_ssid {
                        Some(ssid) => format!(
                            "Connected to '{ssid}' via system ifupdown ({} is unmanaged by NetworkManager) — update or run install.sh to enable NetworkManager Wi-Fi control",
                            unmanaged.device
                        ),
                        None => format!(
                            "Wi-Fi adapter {} is unmanaged by NetworkManager (/etc/network/interfaces) — update or run install.sh to enable Wi-Fi scanning",
                            unmanaged.device
                        ),
                    };
                    return Err(SystemError::CommandFailed {
                        command: "nmcli dev wifi list".to_owned(),
                        stderr: detail,
                    });
                }

                if let Ok(radio) =
                    run_linux_command_timeout("nmcli", &["radio", "wifi"], Duration::from_secs(4))
                        .await
                    && radio.trim().eq_ignore_ascii_case("disabled")
                {
                    return Err(SystemError::CommandFailed {
                        command: "nmcli radio wifi".to_owned(),
                        stderr: "Wi-Fi radio is turned off".to_owned(),
                    });
                }
            }
        }
    }

    Ok(list)
}

/// Snapshot of Wi-Fi radio power state and nearby access points from `nmcli`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiSnapshot {
    /// Whether the Wi-Fi radio is currently turned on (`nmcli radio wifi`).
    pub powered: bool,
    /// Discovered Wi-Fi networks (empty when the radio is turned off).
    pub networks: Vec<WifiNetwork>,
}

/// Parses `nmcli radio wifi` stdout (`"enabled"` / `"disabled"`) into a boolean.
#[must_use]
pub fn parse_nmcli_wifi_radio(stdout: &str) -> Option<bool> {
    match stdout.trim().to_ascii_lowercase().as_str() {
        "enabled" => Some(true),
        "disabled" => Some(false),
        _ => None,
    }
}

/// Queries whether the Wi-Fi radio is enabled via `nmcli radio wifi`.
///
/// # Errors
///
/// Returns [`SystemError`] if `nmcli` is unavailable or fails.
pub async fn is_wifi_enabled() -> Result<bool, SystemError> {
    let stdout =
        run_linux_command_timeout("nmcli", &["radio", "wifi"], Duration::from_secs(4)).await?;
    Ok(parse_nmcli_wifi_radio(&stdout).unwrap_or(true))
}

/// Turns the Wi-Fi radio on or off via `nmcli radio wifi on|off`.
///
/// # Errors
///
/// Returns [`SystemError`] if `nmcli` is unavailable or fails.
pub async fn set_wifi_power(on: bool) -> Result<(), SystemError> {
    let arg = if on { "on" } else { "off" };
    let _ =
        run_linux_command_timeout("nmcli", &["radio", "wifi", arg], Duration::from_secs(8)).await?;
    Ok(())
}

/// Queries Wi-Fi radio power state and nearby networks via `nmcli`.
///
/// When the Wi-Fi radio is turned off, returns `Ok(WifiSnapshot { powered: false, networks: [] })`
/// cleanly without failing so the UI can keep showing the Wi-Fi On/Off toggle.
///
/// # Errors
///
/// Returns [`SystemError`] if `nmcli` is unavailable or scanning fails while powered on.
pub async fn get_snapshot(rescan: bool) -> Result<WifiSnapshot, SystemError> {
    let powered = is_wifi_enabled().await?;
    if !powered {
        return Ok(WifiSnapshot {
            powered: false,
            networks: Vec::new(),
        });
    }
    let networks = list_networks(rescan).await?;
    Ok(WifiSnapshot {
        powered: true,
        networks,
    })
}

fn validate_wifi_ssid(ssid: &str) -> Result<(), SystemError> {
    if ssid.is_empty()
        || ssid.starts_with('-')
        || ssid.chars().any(|c| c == '\0' || c == '\r' || c == '\n')
    {
        return Err(SystemError::ParseError(
            "invalid Wi-Fi network SSID".to_owned(),
        ));
    }
    Ok(())
}

/// Connects to a Wi-Fi network via `nmcli`, optionally supplying a password.
///
/// Passwords are never logged or included in returned error strings.
///
/// # Errors
///
/// Returns [`SystemError`] if `nmcli` is unavailable or connection fails.
pub async fn connect_network(ssid: &str, password: Option<&str>) -> Result<(), SystemError> {
    validate_wifi_ssid(ssid)?;
    if let Some(pass) = password {
        if pass.chars().any(|c| c == '\0' || c == '\r' || c == '\n') {
            return Err(SystemError::ParseError(
                "invalid characters in Wi-Fi password".to_owned(),
            ));
        }
        let _ = run_linux_command_timeout(
            "nmcli",
            &["dev", "wifi", "connect", ssid, "password", pass],
            Duration::from_secs(25),
        )
        .await?;
    } else {
        let _ = run_linux_command_timeout(
            "nmcli",
            &["dev", "wifi", "connect", ssid],
            Duration::from_secs(25),
        )
        .await?;
    }
    Ok(())
}

/// Disconnects active Wi-Fi connections cleanly via `nmcli device disconnect` (preserving scan
/// results when `NetworkManager` manages the adapter, falling back to a radio toggle otherwise).
///
/// # Errors
///
/// Returns [`SystemError`] if `nmcli` is unavailable or fails.
pub async fn disconnect_wifi() -> Result<(), SystemError> {
    if let Ok(dev_stdout) = run_linux_command_timeout(
        "nmcli",
        &["-t", "-f", "DEVICE,TYPE,STATE,CONNECTION", "dev", "status"],
        Duration::from_secs(5),
    )
    .await
    {
        let connected: Vec<NmcliWifiDevice> = parse_nmcli_wifi_devices(&dev_stdout)
            .into_iter()
            .filter(|d| d.state == "connected" && !d.device.is_empty())
            .collect();
        if !connected.is_empty() {
            for dev in connected {
                let _ = run_linux_command("nmcli", &["device", "disconnect", &dev.device]).await?;
            }
            return Ok(());
        }
    }

    let _ = run_linux_command("nmcli", &["radio", "wifi", "off"]).await?;
    let _ = run_linux_command("nmcli", &["radio", "wifi", "on"]).await?;
    Ok(())
}

/// Forgets a saved Wi-Fi connection profile by SSID.
///
/// # Errors
///
/// Returns [`SystemError`] if `nmcli` is unavailable or fails.
pub async fn forget_network(ssid: &str) -> Result<(), SystemError> {
    validate_wifi_ssid(ssid)?;
    let _ = run_linux_command("nmcli", &["connection", "delete", "id", ssid]).await?;
    Ok(())
}

/// Local network interface details (IP addresses, MAC address, and link state) for this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceNetInterface {
    /// Kernel interface name (e.g. `"wlan0"`, `"enp3s0"`).
    pub name: String,
    /// Human-readable interface type (`"Wi-Fi"` or `"Ethernet"`).
    pub kind: String,
    /// Link state (`"Up"` or `"Down"`).
    pub state: String,
    /// Uppercase colon-separated hardware MAC address, if reported.
    pub mac_address: Option<String>,
    /// Assigned IPv4 addresses (e.g. `["192.0.2.42/24"]`).
    pub ipv4: Vec<String>,
    /// Assigned IPv6 addresses (global addresses first, link-local if none).
    pub ipv6: Vec<String>,
}

/// Snapshot of this device's own hostname and network interfaces (IP & MAC addresses).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceNetworkInfo {
    /// System hostname (e.g. `"debian"` or `"game-kiosk"`).
    pub hostname: String,
    /// Non-loopback network interfaces sorted with active (`Up`) interfaces first.
    pub interfaces: Vec<DeviceNetInterface>,
}

impl DeviceNetworkInfo {
    /// Returns the primary IPv4 address (without `/prefix`) on the first active interface.
    #[must_use]
    pub fn primary_ipv4(&self) -> Option<&str> {
        self.interfaces
            .iter()
            .filter(|i| i.state == "Up")
            .chain(self.interfaces.iter())
            .find_map(|i| i.ipv4.first())
            .map(|cidr| cidr.split('/').next().unwrap_or(cidr.as_str()))
    }

    /// Returns the hardware MAC address of the primary active interface.
    #[must_use]
    pub fn primary_mac(&self) -> Option<&str> {
        self.interfaces
            .iter()
            .filter(|i| i.state == "Up")
            .chain(self.interfaces.iter())
            .find_map(|i| i.mac_address.as_deref())
    }
}

/// Parsed per-interface addresses from `ip -o addr show`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedIpAddr {
    /// Uppercase hardware MAC address from `link/ether`, if present.
    pub mac: Option<String>,
    /// IPv4 CIDR entries (e.g. `"192.0.2.42/24"`).
    pub ipv4: Vec<String>,
    /// IPv6 CIDR entries.
    pub ipv6: Vec<String>,
}

/// Parses `ip -o addr show` output into a map of interface name -> [`ParsedIpAddr`].
#[must_use]
pub fn parse_ip_addr_output(stdout: &str) -> HashMap<String, ParsedIpAddr> {
    let mut map: HashMap<String, ParsedIpAddr> = HashMap::new();
    for line in stdout.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        // Format: `<idx>: <ifname> <family> <addr> ...`
        if tokens.len() < 4 {
            continue;
        }
        let ifname = tokens[1].trim_end_matches(':');
        if ifname == "lo" || ifname.is_empty() {
            continue;
        }
        let entry = map.entry(ifname.to_owned()).or_default();
        match tokens[2] {
            "inet" => {
                let addr = tokens[3].to_owned();
                if !entry.ipv4.contains(&addr) {
                    entry.ipv4.push(addr);
                }
            }
            "inet6" => {
                let addr = tokens[3].to_owned();
                if !entry.ipv6.contains(&addr) {
                    entry.ipv6.push(addr);
                }
            }
            "link/ether" => {
                let mac = tokens[3].trim().to_ascii_uppercase();
                if mac.len() == 17 && mac != "00:00:00:00:00:00" {
                    entry.mac = Some(mac);
                }
            }
            _ => {}
        }
    }
    map
}

/// Collects this device's hostname, IPv4/IPv6 addresses, and hardware MAC addresses.
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        clippy::unused_async,
        reason = "reads /sys/class/net and `ip -o addr show` asynchronously on Linux"
    )
)]
pub async fn collect_device_network_info() -> DeviceNetworkInfo {
    #[cfg(target_os = "linux")]
    {
        let hostname = tokio::fs::read_to_string("/etc/hostname")
            .await
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "linux".to_owned());

        let ip_map =
            run_linux_command_timeout("ip", &["-o", "addr", "show"], Duration::from_secs(5))
                .await
                .map(|out| parse_ip_addr_output(&out))
                .unwrap_or_default();

        let mut interfaces = Vec::new();
        if let Ok(mut entries) = tokio::fs::read_dir("/sys/class/net").await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name == "lo" {
                    continue;
                }
                let path = entry.path();
                let operstate = tokio::fs::read_to_string(path.join("operstate"))
                    .await
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                let carrier = tokio::fs::read_to_string(path.join("carrier"))
                    .await
                    .ok()
                    .map(|val| val.trim().to_owned());
                let is_up = operstate.eq_ignore_ascii_case("up")
                    || (operstate.eq_ignore_ascii_case("unknown")
                        && carrier.as_deref() == Some("1"));
                let is_wireless = tokio::fs::try_exists(path.join("wireless"))
                    .await
                    .unwrap_or(false);
                let sysfs_mac = tokio::fs::read_to_string(path.join("address"))
                    .await
                    .ok()
                    .map(|s| s.trim().to_ascii_uppercase())
                    .filter(|m| m.len() == 17 && m != "00:00:00:00:00:00");

                let parsed = ip_map.get(&name);
                let mac_address = sysfs_mac.or_else(|| parsed.and_then(|p| p.mac.clone()));
                let ipv4 = parsed.map_or_else(Vec::new, |p| p.ipv4.clone());
                let ipv6 = parsed.map_or_else(Vec::new, |p| p.ipv6.clone());

                interfaces.push(DeviceNetInterface {
                    name,
                    kind: if is_wireless {
                        "Wi-Fi".to_owned()
                    } else {
                        "Ethernet".to_owned()
                    },
                    state: if is_up {
                        "Up".to_owned()
                    } else {
                        "Down".to_owned()
                    },
                    mac_address,
                    ipv4,
                    ipv6,
                });
            }
        }

        // Sort: Up interfaces with IPv4 first, then Up, then by name.
        interfaces.sort_by(|a, b| {
            let a_rank = (a.state == "Up", !a.ipv4.is_empty());
            let b_rank = (b.state == "Up", !b.ipv4.is_empty());
            b_rank.cmp(&a_rank).then_with(|| a.name.cmp(&b.name))
        });

        DeviceNetworkInfo {
            hostname,
            interfaces,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        DeviceNetworkInfo {
            hostname: std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .unwrap_or_else(|_| "Desktop".to_owned()),
            interfaces: Vec::new(),
        }
    }
}

/// Snapshot of a Linux `/sys/class/net/<iface>` entry used as a link-state fallback when
/// `nmcli` reports interfaces as unmanaged or disconnected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SysfsNetInterface {
    /// Interface name (e.g. `"eth0"`, `"enp3s0"`, `"wlan0"`, `"lo"`).
    pub name: String,
    /// Trimmed contents of `/sys/class/net/<iface>/operstate`.
    pub operstate: String,
    /// Optional trimmed contents of `/sys/class/net/<iface>/carrier` (`"1"` = link detected).
    pub carrier: Option<String>,
    /// Whether `/sys/class/net/<iface>/wireless` exists.
    pub is_wireless: bool,
}

/// Classifies `/sys/class/net` interface states into `"Ethernet"`, `"Wi-Fi"`, or `"Offline"`,
/// ignoring loopback (`lo`).
#[must_use]
pub fn classify_sysfs_network_label(interfaces: &[SysfsNetInterface]) -> String {
    let mut ethernet_up = false;
    let mut wifi_up = false;

    for iface in interfaces {
        if iface.name == "lo" {
            continue;
        }
        let is_up = iface.operstate.eq_ignore_ascii_case("up")
            || (iface.operstate.eq_ignore_ascii_case("unknown")
                && iface.carrier.as_deref() == Some("1"));
        if is_up {
            if iface.is_wireless {
                wifi_up = true;
            } else {
                ethernet_up = true;
            }
        }
    }

    if ethernet_up {
        "Ethernet".to_owned()
    } else if wifi_up {
        "Wi-Fi".to_owned()
    } else {
        "Offline".to_owned()
    }
}

/// Reads `/sys/class/net/*/operstate` and `carrier` on Linux as a fallback when `nmcli` reports
/// unmanaged or disconnected interfaces.
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        clippy::unused_async,
        reason = "reads /sys/class/net asynchronously via tokio::fs on Linux"
    )
)]
pub async fn sysfs_network_summary() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let mut entries = tokio::fs::read_dir("/sys/class/net").await.ok()?;
        let mut interfaces = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "lo" {
                continue;
            }
            let path = entry.path();
            let operstate = tokio::fs::read_to_string(path.join("operstate"))
                .await
                .unwrap_or_default()
                .trim()
                .to_owned();
            let carrier = tokio::fs::read_to_string(path.join("carrier"))
                .await
                .ok()
                .map(|val| val.trim().to_owned());
            let is_wireless = tokio::fs::try_exists(path.join("wireless"))
                .await
                .unwrap_or(false);
            interfaces.push(SysfsNetInterface {
                name,
                operstate,
                carrier,
                is_wireless,
            });
        }
        let label = classify_sysfs_network_label(&interfaces);
        if label == "Wi-Fi"
            && let Some(wifi_iface) = interfaces.iter().find(|i| {
                i.is_wireless
                    && (i.operstate.eq_ignore_ascii_case("up")
                        || (i.operstate.eq_ignore_ascii_case("unknown")
                            && i.carrier.as_deref() == Some("1")))
            })
            && let Some(ssid) = detect_active_wifi_ssid(&wifi_iface.name).await
        {
            return Some(format!("Wi-Fi: {ssid}"));
        }
        Some(label)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

async fn detect_active_wifi_ssid(iface: &str) -> Option<String> {
    if let Ok(out) =
        run_linux_command_timeout("iw", &["dev", iface, "link"], Duration::from_secs(3)).await
        && let Some(ssid) = parse_iw_link_ssid(&out)
    {
        return Some(ssid);
    }
    if let Ok(out) =
        run_linux_command_timeout("iwgetid", &["-r", iface], Duration::from_secs(3)).await
    {
        let trimmed = out.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

/// Queries active network summary directly from `nmcli`.
///
/// # Errors
///
/// Returns [`SystemError`] if `nmcli` is unavailable or fails.
pub async fn nmcli_network_summary() -> Result<String, SystemError> {
    let stdout = run_linux_command(
        "nmcli",
        &["-t", "-f", "TYPE,STATE,CONNECTION", "dev", "status"],
    )
    .await?;
    Ok(parse_nmcli_device_status(&stdout))
}

/// Queries active network summary for the top status bar, falling back to `/sys/class/net`
/// link status when `nmcli` reports `"Offline"` (e.g. unmanaged interfaces) or is unavailable.
///
/// # Errors
///
/// Returns [`SystemError`] if both `nmcli` and Linux sysfs fallback are unavailable.
pub async fn active_network_summary() -> Result<String, SystemError> {
    match nmcli_network_summary().await {
        Ok(label) if label != "Offline" => Ok(label),
        Ok(label) => Ok(sysfs_network_summary().await.unwrap_or(label)),
        Err(err) => sysfs_network_summary().await.ok_or(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_nmcli_wifi_list_deduplicates_and_unescapes_colons() {
        let fixture = "\
 :Home\\:5G:62:WPA2
*:Home\\:5G:85:WPA2
 :GuestNet:90:--
 : :50:WPA2
";
        let networks = parse_nmcli_wifi_list(fixture);
        assert_eq!(networks.len(), 2);
        assert_eq!(networks[0].ssid, "Home:5G");
        assert!(networks[0].in_use);
        assert_eq!(networks[0].signal, 85);
        assert!(networks[0].is_secured());

        assert_eq!(networks[1].ssid, "GuestNet");
        assert!(!networks[1].is_secured());
    }

    #[test]
    fn parse_nmcli_wifi_radio_handles_enabled_disabled_and_unknown() {
        assert_eq!(parse_nmcli_wifi_radio("enabled\n"), Some(true));
        assert_eq!(parse_nmcli_wifi_radio("ENABLED"), Some(true));
        assert_eq!(parse_nmcli_wifi_radio("disabled\n"), Some(false));
        assert_eq!(parse_nmcli_wifi_radio("  Disabled  "), Some(false));
        assert_eq!(parse_nmcli_wifi_radio(""), None);
        assert_eq!(parse_nmcli_wifi_radio("missing"), None);
    }

    #[test]
    fn parse_nmcli_device_status_prefers_ethernet_then_wifi() {
        let wifi_only = "wifi:connected:LivingRoom\nethernet:unavailable:\n";
        assert_eq!(parse_nmcli_device_status(wifi_only), "Wi-Fi: LivingRoom");

        let both = "wifi:connected:LivingRoom\nethernet:connected:Wired connection 1\n";
        assert_eq!(parse_nmcli_device_status(both), "Ethernet");

        let offline = "wifi:disconnected:\nethernet:unavailable:\n";
        assert_eq!(parse_nmcli_device_status(offline), "Offline");
    }

    #[test]
    fn classify_sysfs_network_label_handles_ethernet_wifi_unknown_carrier_and_loopback() {
        let lo_only = vec![SysfsNetInterface {
            name: "lo".to_owned(),
            operstate: "unknown".to_owned(),
            carrier: Some("1".to_owned()),
            is_wireless: false,
        }];
        assert_eq!(classify_sysfs_network_label(&lo_only), "Offline");

        let wifi_up = vec![
            SysfsNetInterface {
                name: "lo".to_owned(),
                operstate: "up".to_owned(),
                carrier: Some("1".to_owned()),
                is_wireless: false,
            },
            SysfsNetInterface {
                name: "wlan0".to_owned(),
                operstate: "up".to_owned(),
                carrier: Some("1".to_owned()),
                is_wireless: true,
            },
        ];
        assert_eq!(classify_sysfs_network_label(&wifi_up), "Wi-Fi");

        let eth_unknown_carrier = vec![
            SysfsNetInterface {
                name: "enp3s0".to_owned(),
                operstate: "unknown".to_owned(),
                carrier: Some("1".to_owned()),
                is_wireless: false,
            },
            SysfsNetInterface {
                name: "wlan0".to_owned(),
                operstate: "up".to_owned(),
                carrier: Some("1".to_owned()),
                is_wireless: true,
            },
        ];
        assert_eq!(
            classify_sysfs_network_label(&eth_unknown_carrier),
            "Ethernet"
        );
    }

    #[test]
    fn parse_nmcli_wifi_devices_and_iw_link_ssid_detect_unmanaged_and_active_ssid() {
        let dev_out = "\
wlp2s0:wifi:unmanaged:--
enp3s0:ethernet:unavailable:--
lo:loopback:connected (externally):lo
";
        let devs = parse_nmcli_wifi_devices(dev_out);
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].device, "wlp2s0");
        assert_eq!(devs[0].state, "unmanaged");

        let iw_out = "\
Connected to aa:bb:cc:dd:ee:ff (on wlp2s0)
\tSSID: LivingRoom5G
\tfreq: 5180
";
        assert_eq!(parse_iw_link_ssid(iw_out).as_deref(), Some("LivingRoom5G"));
        assert_eq!(parse_iw_link_ssid("Not connected.\n"), None);

        let mut list = Vec::new();
        ensure_connected_ssid_present(&mut list, "LivingRoom5G");
        assert_eq!(list.len(), 1);
        assert!(list[0].in_use);
        assert_eq!(list[0].ssid, "LivingRoom5G");
    }

    #[test]
    fn parse_ip_addr_output_extracts_ipv4_ipv6_and_mac_ignoring_loopback() {
        let sample = "\
1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever preferred_lft forever
2: enp3s0    link/ether aa:bb:cc:dd:ee:01 brd ff:ff:ff:ff:ff:ff
2: enp3s0    inet 192.0.2.42/24 brd 192.0.2.255 scope global dynamic enp3s0
3: wlp2s0    link/ether 11:22:33:44:55:66 brd ff:ff:ff:ff:ff:ff
3: wlp2s0    inet 192.0.2.88/24 brd 192.0.2.255 scope global dynamic wlp2s0
3: wlp2s0    inet6 fe80::1234/64 scope link
";
        let map = parse_ip_addr_output(sample);
        assert!(!map.contains_key("lo"));
        let eth = map.get("enp3s0").unwrap();
        assert_eq!(eth.mac.as_deref(), Some("AA:BB:CC:DD:EE:01"));
        assert_eq!(eth.ipv4, vec!["192.0.2.42/24"]);

        let wifi = map.get("wlp2s0").unwrap();
        assert_eq!(wifi.mac.as_deref(), Some("11:22:33:44:55:66"));
        assert_eq!(wifi.ipv4, vec!["192.0.2.88/24"]);
        assert_eq!(wifi.ipv6, vec!["fe80::1234/64"]);

        let info = DeviceNetworkInfo {
            hostname: "kiosk".to_owned(),
            interfaces: vec![DeviceNetInterface {
                name: "wlp2s0".to_owned(),
                kind: "Wi-Fi".to_owned(),
                state: "Up".to_owned(),
                mac_address: wifi.mac.clone(),
                ipv4: wifi.ipv4.clone(),
                ipv6: wifi.ipv6.clone(),
            }],
        };
        assert_eq!(info.primary_ipv4(), Some("192.0.2.88"));
        assert_eq!(info.primary_mac(), Some("11:22:33:44:55:66"));
    }
}
