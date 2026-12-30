//! Pure-safe-Rust Linux sysfs backend for controller battery percentages and `DualSense` /
//! `DualShock` RGB lightbar colors (`hid-playstation` and `hid-sony` kernel drivers).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::config::ControllerConfig;

/// Sysfs LED path layout supported for `DualSense` / `DualShock` lightbar color control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControllerLedTarget {
    /// Unified RGB indicator (`hid-playstation` driver: `multi_intensity` + `brightness`).
    MultiColor {
        /// LED directory path (e.g. `/sys/class/leds/input5:rgb:indicator`).
        dir: PathBuf,
        /// Maximum brightness value reported by `max_brightness` (usually `255`).
        max_brightness: u8,
        /// Channel ordering matching `multi_index` (`[0, 1, 2]` for `"red green blue"`).
        channel_order: [usize; 3],
    },
    /// Separate red, green, and blue brightness nodes (`hid-sony` driver on `DualShock` 4).
    SeparateRgb {
        /// Directory for the red channel.
        red_dir: PathBuf,
        /// Directory for the green channel.
        green_dir: PathBuf,
        /// Directory for the blue channel.
        blue_dir: PathBuf,
        /// Maximum brightness value (usually `255`).
        max_brightness: u8,
    },
}

/// Hardware status snapshot for a connected game controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControllerHwInfo {
    /// Stable profile key (normalized uppercase MAC address, or fallback ID when no MAC is reported).
    pub id: String,
    /// Normalized uppercase Bluetooth/hardware MAC address, if known.
    pub mac: Option<String>,
    /// Friendly hardware name (e.g. `"DualSense Wireless Controller"`).
    pub name: String,
    /// Current battery percentage (`0..=100`), if reported by the kernel or `BlueZ`.
    pub battery_percent: Option<u8>,
    /// Whether the controller is currently charging via USB/dock.
    pub charging: bool,
    /// Zero-based player slot order (`0` = Player 1 Blue, `1` = Player 2 Red, etc.).
    pub player_slot: usize,
    /// Currently applied RGB lightbar color, when LED control is supported.
    pub current_color_rgb: Option<[u8; 3]>,
    /// Whether this controller exposes writable RGB lightbar LEDs.
    pub supports_led: bool,
    /// Discovered sysfs LED target for applying colors.
    pub led_target: Option<ControllerLedTarget>,
}

/// Normalizes a MAC address string to uppercase colon-separated form (`AA:BB:CC:DD:EE:FF`)
/// if it contains exactly 12 hex digits.
#[must_use]
pub fn normalize_mac(raw: &str) -> Option<String> {
    let hex: String = raw.trim().chars().filter(char::is_ascii_hexdigit).collect();
    if hex.len() != 12 {
        return None;
    }
    let upper = hex.to_ascii_uppercase();
    if upper == "000000000000" {
        return None;
    }
    Some(format!(
        "{}:{}:{}:{}:{}:{}",
        &upper[0..2],
        &upper[2..4],
        &upper[4..6],
        &upper[6..8],
        &upper[8..10],
        &upper[10..12]
    ))
}

/// Extracts a controller MAC address from a `/sys/class/power_supply/*` entry name or `uevent`.
#[must_use]
pub fn extract_mac_from_power_supply(entry_name: &str, uevent: &str) -> Option<String> {
    for prefix in [
        "ps-controller-battery-",
        "sony_controller_battery_",
        "dualshock_battery_",
    ] {
        if let Some(rest) = entry_name.strip_prefix(prefix)
            && let Some(mac) = normalize_mac(rest)
        {
            return Some(mac);
        }
    }

    for line in uevent.lines() {
        if let Some(val) = line.strip_prefix("HID_UNIQ=")
            && let Some(mac) = normalize_mac(val)
        {
            return Some(mac);
        }
        if let Some(val) = line.strip_prefix("UNIQ=")
            && let Some(mac) = normalize_mac(val)
        {
            return Some(mac);
        }
    }

    None
}

/// Parses a readable controller name from a `uevent` file or falls back to a Sony/Xbox label.
#[must_use]
pub fn parse_controller_name_from_uevent(entry_name: &str, uevent: &str) -> String {
    for line in uevent.lines() {
        if let Some(val) = line.strip_prefix("HID_NAME=") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        if let Some(val) = line.strip_prefix("POWER_SUPPLY_MODEL_NAME=") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    let lower = entry_name.to_ascii_lowercase();
    if lower.contains("ps-controller") || lower.contains("dualsense") {
        "PlayStation Controller".to_owned()
    } else if lower.contains("sony_controller") || lower.contains("dualshock") {
        "DualShock Controller".to_owned()
    } else if lower.contains("xbox") {
        "Xbox Controller".to_owned()
    } else {
        entry_name.to_owned()
    }
}

/// Returns `true` when a `/sys/class/power_supply/<entry>` directory represents a peripheral
/// device battery (such as a controller) rather than the laptop's main `BAT0` or AC adapter.
#[must_use]
pub fn is_controller_power_supply(entry_name: &str, scope: &str, ps_type: &str) -> bool {
    let lower = entry_name.to_ascii_lowercase();
    let is_device_scope = scope.trim().eq_ignore_ascii_case("Device");
    let is_battery_type = ps_type.trim().eq_ignore_ascii_case("Battery");
    if !is_battery_type && !lower.contains("battery") {
        return false;
    }
    if lower.starts_with("bat") && !lower.contains("controller") {
        return false;
    }
    is_device_scope
        || lower.starts_with("ps-controller-battery-")
        || lower.starts_with("sony_controller_battery_")
        || lower.starts_with("hid-")
        || lower.contains("controller")
        || lower.contains("dualsense")
        || lower.contains("dualshock")
        || lower.contains("xbox")
}

/// Scales an `0..=255` RGB value to a sysfs LED `max_brightness` ceiling.
#[must_use]
pub fn scale_channel(value: u8, max_brightness: u8) -> u8 {
    if max_brightness == 0 {
        return 0;
    }
    let scaled = (u16::from(value) * u16::from(max_brightness) + 127) / 255;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "scaled value is bounded by max_brightness (u8)"
    )]
    let out = scaled.min(u16::from(max_brightness)) as u8;
    out
}

/// Tracks stable zero-based player slots (`0` = Player 1, `1` = Player 2, ...) across hardware
/// scans so connecting a new controller (even one with a lexicographically smaller MAC address)
/// never steals Player 1 from an already-connected controller.
#[derive(Debug, Default, Clone)]
pub struct PlayerSlotTracker {
    assigned: HashMap<String, usize>,
}

impl PlayerSlotTracker {
    /// Updates slot assignments for `controllers`, keeping already-connected controllers pinned
    /// to their existing player slots, freeing disconnected slots, assigning lowest unused slots
    /// to newly connected controllers (ordered by Linux HID bus sequence when available), and
    /// sorting `controllers` by ascending `player_slot`.
    pub fn assign_slots(
        &mut self,
        controllers: &mut [ControllerHwInfo],
        hid_order: &HashMap<String, u32>,
        config: &ControllerConfig,
    ) {
        let present: std::collections::HashSet<String> =
            controllers.iter().map(|c| c.id.clone()).collect();
        self.assigned.retain(|id, _| present.contains(id));

        let mut used_slots: std::collections::HashSet<usize> =
            self.assigned.values().copied().collect();

        // Collect indices of newly connected controllers and order them by kernel HID instance
        // number (monotonically increasing per connection) before falling back to ID.
        let mut new_indices: Vec<usize> = controllers
            .iter()
            .enumerate()
            .filter(|(_, c)| !self.assigned.contains_key(&c.id))
            .map(|(idx, _)| idx)
            .collect();
        new_indices.sort_by(|&a, &b| {
            let ca = &controllers[a];
            let cb = &controllers[b];
            let ha = hid_order.get(&ca.id).copied().unwrap_or(u32::MAX);
            let hb = hid_order.get(&cb.id).copied().unwrap_or(u32::MAX);
            ha.cmp(&hb).then_with(|| ca.id.cmp(&cb.id))
        });

        for idx in new_indices {
            let mut slot = 0_usize;
            while used_slots.contains(&slot) {
                slot += 1;
            }
            used_slots.insert(slot);
            self.assigned.insert(controllers[idx].id.clone(), slot);
        }

        for ctrl in controllers.iter_mut() {
            let slot = self.assigned.get(&ctrl.id).copied().unwrap_or(0);
            ctrl.player_slot = slot;
            if ctrl.supports_led {
                let profile_key = ctrl.mac.as_deref().unwrap_or(ctrl.id.as_str());
                ctrl.current_color_rgb =
                    Some(config.effective_lightbar_color(Some(profile_key), slot));
            }
        }

        controllers.sort_by_key(|c| c.player_slot);
    }
}

/// Scans `power_supply_dir` and `leds_dir` (normally `/sys/class/power_supply` and
/// `/sys/class/leds`) and returns connected controller hardware snapshots sorted deterministically
/// into player slots `0, 1, 2, ...`.
#[must_use]
pub fn scan_controller_hardware(
    power_supply_dir: &Path,
    leds_dir: &Path,
    config: &ControllerConfig,
) -> Vec<ControllerHwInfo> {
    let mut tracker = PlayerSlotTracker::default();
    scan_controller_hardware_with_slots(power_supply_dir, leds_dir, config, &mut tracker)
}

/// Result of a full controller hardware scan, including cached sysfs battery directories
/// so steady-state battery polls avoid re-walking `/sys/class/leds`.
#[derive(Debug, Default)]
pub struct ControllerScanResult {
    /// Connected controller snapshots ordered by stable player slot.
    pub controllers: Vec<ControllerHwInfo>,
    /// Cached `/sys/class/power_supply/<entry>` paths keyed by controller `id`.
    pub battery_dirs: HashMap<String, PathBuf>,
}

/// Scans `power_supply_dir` and `leds_dir` while preserving existing player slot assignments in
/// `slot_tracker` and returning cached battery sysfs directories for fast steady-state polling.
#[must_use]
pub fn scan_controller_hardware_cached(
    power_supply_dir: &Path,
    leds_dir: &Path,
    config: &ControllerConfig,
    slot_tracker: &mut PlayerSlotTracker,
) -> ControllerScanResult {
    let mut by_id: BTreeMap<String, ControllerHwInfo> = BTreeMap::new();
    let mut battery_dirs: HashMap<String, PathBuf> = HashMap::new();
    let mut hid_key_to_id: HashMap<String, String> = HashMap::new();
    let mut hid_order: HashMap<String, u32> = HashMap::new();

    // 1. Discover controller batteries from `/sys/class/power_supply/*`.
    if let Ok(entries) = std::fs::read_dir(power_supply_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let entry_name = entry.file_name().to_string_lossy().into_owned();
            let scope = read_trimmed(&path.join("scope"));
            let ps_type = read_trimmed(&path.join("type"));
            if !is_controller_power_supply(&entry_name, &scope, &ps_type) {
                continue;
            }
            let ancestor = collect_ancestor_info(&path);
            let self_uevent = read_trimmed(&path.join("uevent"));
            let combined_uevent = format!("{}\n{self_uevent}", ancestor.combined_uevent);
            let mac = ancestor
                .mac
                .or_else(|| extract_mac_from_power_supply(&entry_name, &combined_uevent));
            let id = mac
                .clone()
                .or_else(|| ancestor.hid_key.clone())
                .unwrap_or_else(|| entry_name.clone());
            let name = parse_controller_name_from_uevent(&entry_name, &combined_uevent);
            let battery_percent = read_trimmed(&path.join("capacity"))
                .parse::<u8>()
                .ok()
                .map(|p| p.min(100));
            let status = read_trimmed(&path.join("status"));
            let charging = status.eq_ignore_ascii_case("Charging");

            if let Some(hid_key) = ancestor.hid_key {
                record_hid_order(&mut hid_order, &id, parse_hid_instance_number(&hid_key));
                hid_key_to_id.insert(hid_key, id.clone());
            }

            battery_dirs.insert(id.clone(), path);
            by_id.insert(
                id.clone(),
                ControllerHwInfo {
                    id,
                    mac,
                    name,
                    battery_percent,
                    charging,
                    player_slot: 0,
                    current_color_rgb: None,
                    supports_led: false,
                    led_target: None,
                },
            );
        }
    }

    // 2. Discover DualSense / DualShock RGB LEDs from `/sys/class/leds/*`.
    let discovered_leds = discover_controller_leds(leds_dir);
    for led in discovered_leds {
        let led_hid_seq = led.hid_key.as_deref().and_then(parse_hid_instance_number);
        // Prefer joining by MAC address first, then by shared parent HID device directory
        // (crucial for USB DualSense or kernels where `device/device/uevent` holds the HID node).
        let matched_key = led
            .mac
            .as_ref()
            .filter(|m| by_id.contains_key(*m))
            .cloned()
            .or_else(|| {
                led.hid_key
                    .as_ref()
                    .and_then(|hk| hid_key_to_id.get(hk))
                    .cloned()
            });

        if let Some(key) = matched_key
            && let Some(existing) = by_id.get_mut(&key)
        {
            record_hid_order(&mut hid_order, &key, led_hid_seq);
            existing.supports_led = true;
            existing.led_target = Some(led.target);
            if existing.mac.is_none() {
                existing.mac = led.mac;
            }
        } else {
            let key = led.mac.clone().or(led.hid_key).unwrap_or(led.fallback_id);
            record_hid_order(&mut hid_order, &key, led_hid_seq);
            by_id.insert(
                key.clone(),
                ControllerHwInfo {
                    id: key,
                    mac: led.mac,
                    name: led.ctrl_name,
                    battery_percent: None,
                    charging: false,
                    player_slot: 0,
                    current_color_rgb: None,
                    supports_led: true,
                    led_target: Some(led.target),
                },
            );
        }
    }

    // 3. Assign stable connection-ordered player slots and resolve target lightbar colors.
    let mut controllers: Vec<ControllerHwInfo> = by_id.into_values().collect();
    slot_tracker.assign_slots(&mut controllers, &hid_order, config);
    ControllerScanResult {
        controllers,
        battery_dirs,
    }
}

/// Scans `power_supply_dir` and `leds_dir` while preserving existing player slot assignments in
/// `slot_tracker` so newly connected controllers never reorder Player 1 / Player 2.
#[must_use]
pub fn scan_controller_hardware_with_slots(
    power_supply_dir: &Path,
    leds_dir: &Path,
    config: &ControllerConfig,
    slot_tracker: &mut PlayerSlotTracker,
) -> Vec<ControllerHwInfo> {
    scan_controller_hardware_cached(power_supply_dir, leds_dir, config, slot_tracker).controllers
}

/// Scans `/sys/class/power_supply` and `/sys/class/leds` on Linux using `slot_tracker`, returning
/// both controller snapshots and cached battery directories (empty on other platforms).
#[must_use]
pub fn scan_system_controllers_cached(
    config: &ControllerConfig,
    slot_tracker: &mut PlayerSlotTracker,
) -> ControllerScanResult {
    #[cfg(target_os = "linux")]
    {
        scan_controller_hardware_cached(
            Path::new("/sys/class/power_supply"),
            Path::new("/sys/class/leds"),
            config,
            slot_tracker,
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (config, slot_tracker);
        ControllerScanResult::default()
    }
}

/// Refreshes battery percentage and charging state in place from cached sysfs battery paths
/// without re-walking `/sys/class/leds`. Returns `false` if any cached battery directory
/// disappeared (signaling that the caller should run a full rescan).
pub fn refresh_controller_batteries_in_place<S: std::hash::BuildHasher>(
    controllers: &mut [ControllerHwInfo],
    battery_dirs: &HashMap<String, PathBuf, S>,
) -> bool {
    let mut all_valid = true;
    for ctrl in controllers {
        let Some(dir) = battery_dirs.get(&ctrl.id) else {
            continue;
        };
        if !dir.exists() {
            all_valid = false;
            continue;
        }
        let cap_raw = read_trimmed(&dir.join("capacity"));
        ctrl.battery_percent = cap_raw.parse::<u8>().ok().map(|p| p.min(100));
        let status = read_trimmed(&dir.join("status"));
        ctrl.charging = status.eq_ignore_ascii_case("Charging");
    }
    all_valid
}

/// Scans `/sys/class/power_supply` and `/sys/class/leds` on Linux using `slot_tracker` to keep
/// player slot assignments stable across hotplugs (empty on other platforms).
#[must_use]
pub fn scan_system_controllers_with_slots(
    config: &ControllerConfig,
    slot_tracker: &mut PlayerSlotTracker,
) -> Vec<ControllerHwInfo> {
    #[cfg(target_os = "linux")]
    {
        scan_controller_hardware_with_slots(
            Path::new("/sys/class/power_supply"),
            Path::new("/sys/class/leds"),
            config,
            slot_tracker,
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (config, slot_tracker);
        Vec::new()
    }
}

/// Scans `/sys/class/power_supply` and `/sys/class/leds` on Linux (empty on other platforms).
#[must_use]
pub fn scan_system_controllers(config: &ControllerConfig) -> Vec<ControllerHwInfo> {
    let mut tracker = PlayerSlotTracker::default();
    scan_system_controllers_with_slots(config, &mut tracker)
}

/// Resolves a stable per-controller profile key (normalized uppercase MAC address, HID bus key,
/// or `DEV-VID-PID` fallback) for a `gilrs` gamepad by matching `/sys/class/input/event*` entries.
#[must_use]
pub fn resolve_input_profile_key_in_dir(
    input_dir: &Path,
    vendor_id: Option<u16>,
    product_id: Option<u16>,
    os_name: &str,
    same_device_ordinal: usize,
) -> Option<String> {
    let mut events: Vec<(u32, PathBuf)> = std::fs::read_dir(input_dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let num = name
                .to_string_lossy()
                .strip_prefix("event")?
                .parse::<u32>()
                .ok()?;
            Some((num, entry.path()))
        })
        .collect();
    events.sort_by_key(|(num, _)| *num);

    let want_name = os_name.trim();
    let mut matches: Vec<String> = Vec::new();
    for (_, event_path) in events {
        let dev_path = event_path.join("device");
        if !dev_path.exists() {
            continue;
        }
        let dev_name = read_trimmed(&dev_path.join("name"));
        let dev_vendor = u16::from_str_radix(&read_trimmed(&dev_path.join("id/vendor")), 16).ok();
        let dev_product = u16::from_str_radix(&read_trimmed(&dev_path.join("id/product")), 16).ok();

        let vid_pid_match = vendor_id.is_some()
            && product_id.is_some()
            && dev_vendor == vendor_id
            && dev_product == product_id;
        let name_match = !want_name.is_empty() && dev_name.eq_ignore_ascii_case(want_name);
        if !vid_pid_match && !name_match {
            continue;
        }
        if vid_pid_match && !want_name.is_empty() && !dev_name.is_empty() && !name_match {
            continue;
        }

        let ancestor = collect_ancestor_info(&dev_path);
        if let Some(key) = ancestor.mac.or(ancestor.hid_key)
            && !matches.contains(&key)
        {
            matches.push(key);
        }
    }

    matches
        .get(same_device_ordinal)
        .or_else(|| matches.first())
        .cloned()
}

/// Resolves a stable per-controller profile key on Linux via `/sys/class/input`, falling back
/// to a deterministic `DEV-VID-PID` key when USB VID/PID are available.
#[must_use]
pub fn resolve_linux_input_profile_key(
    vendor_id: Option<u16>,
    product_id: Option<u16>,
    os_name: &str,
    same_device_ordinal: usize,
) -> Option<String> {
    #[cfg(target_os = "linux")]
    if let Some(key) = resolve_input_profile_key_in_dir(
        Path::new("/sys/class/input"),
        vendor_id,
        product_id,
        os_name,
        same_device_ordinal,
    ) {
        return Some(key);
    }

    #[cfg(not(target_os = "linux"))]
    let _ = os_name;

    match (vendor_id, product_id) {
        (Some(vid), Some(pid)) if same_device_ordinal == 0 => {
            Some(format!("DEV-{vid:04X}-{pid:04X}"))
        }
        (Some(vid), Some(pid)) => Some(format!(
            "DEV-{vid:04X}-{pid:04X}-{}",
            same_device_ordinal + 1
        )),
        _ => None,
    }
}

/// Writes an RGB color `[r, g, b]` to a discovered [`ControllerLedTarget`].
///
/// # Errors
///
/// Returns an `std::io::Error` if the sysfs node is missing or lacks write permission.
pub fn write_controller_led(target: &ControllerLedTarget, rgb: [u8; 3]) -> std::io::Result<()> {
    match target {
        ControllerLedTarget::MultiColor {
            dir,
            max_brightness,
            channel_order,
        } => {
            let scaled = [
                scale_channel(rgb[0], *max_brightness),
                scale_channel(rgb[1], *max_brightness),
                scale_channel(rgb[2], *max_brightness),
            ];
            let brightness = if rgb == [0, 0, 0] { 0 } else { *max_brightness };
            let intensity = format!(
                "{} {} {}",
                scaled[channel_order[0]], scaled[channel_order[1]], scaled[channel_order[2]]
            );
            std::fs::write(dir.join("multi_intensity"), intensity)?;
            std::fs::write(dir.join("brightness"), brightness.to_string())?;
            Ok(())
        }
        ControllerLedTarget::SeparateRgb {
            red_dir,
            green_dir,
            blue_dir,
            max_brightness,
        } => {
            let [r, g, b] = rgb;
            std::fs::write(
                red_dir.join("brightness"),
                scale_channel(r, *max_brightness).to_string(),
            )?;
            std::fs::write(
                green_dir.join("brightness"),
                scale_channel(g, *max_brightness).to_string(),
            )?;
            std::fs::write(
                blue_dir.join("brightness"),
                scale_channel(b, *max_brightness).to_string(),
            )?;
            Ok(())
        }
    }
}

struct DiscoveredLed {
    mac: Option<String>,
    hid_key: Option<String>,
    fallback_id: String,
    ctrl_name: String,
    target: ControllerLedTarget,
}

#[derive(Default)]
struct AncestorDeviceInfo {
    mac: Option<String>,
    hid_key: Option<String>,
    combined_uevent: String,
    is_sony_hid: bool,
}

/// Walks up to 4 nested `device/` sysfs parent links (e.g. `leds/input5:rgb:indicator/device` ->
/// `input5` -> `0005:054C:0CE6.0001`) to reliably gather `HID_UNIQ`, `uniq`, `HID_NAME`, and the
/// canonical HID parent directory key on all Linux kernel versions (`hid-playstation` / `hid-sony`).
fn collect_ancestor_info(base_path: &Path) -> AncestorDeviceInfo {
    let mut info = AncestorDeviceInfo::default();

    // Canonicalize at most once up front; the resolved sysfs path already contains every parent
    // HID bus directory component (e.g. `.../0005:054C:0CE6.0001/input/input5/...`).
    if let Some(hk) = extract_hid_bus_key(base_path) {
        if hk.contains(":054C:") {
            info.is_sony_hid = true;
        }
        info.hid_key = Some(hk);
    }

    let mut cur = base_path.to_path_buf();

    for depth in 0..=4 {
        if depth > 0 {
            cur = cur.join("device");
            if !cur.exists() {
                break;
            }
            if info.hid_key.is_none()
                && let Some(hk) = extract_hid_bus_key_from_path_components(&cur)
            {
                if hk.contains(":054C:") {
                    info.is_sony_hid = true;
                }
                info.hid_key = Some(hk);
            }
        }

        let uniq = read_trimmed(&cur.join("uniq"));
        if info.mac.is_none()
            && let Some(mac) = normalize_mac(&uniq)
        {
            info.mac = Some(mac);
        }

        let uevent = read_trimmed(&cur.join("uevent"));
        if !uevent.is_empty() {
            let lower = uevent.to_ascii_lowercase();
            if lower.contains("054c")
                || lower.contains("playstation")
                || lower.contains("dualsense")
                || lower.contains("dualshock")
                || lower.contains("sony")
            {
                info.is_sony_hid = true;
            }
            if info.mac.is_none() {
                info.mac = extract_mac_from_power_supply("", &uevent);
            }
            if !info.combined_uevent.is_empty() {
                info.combined_uevent.push('\n');
            }
            info.combined_uevent.push_str(&uevent);
        }
    }

    info
}

/// Extracts a canonical HID bus identifier (`0005:054C:0CE6.0001` or `0003:054C:0CE6.0002`) from
/// a sysfs path or its canonicalized symlink target.
fn extract_hid_bus_key(path: &Path) -> Option<String> {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    extract_hid_bus_key_from_path_components(&resolved)
}

fn extract_hid_bus_key_from_path_components(path: &Path) -> Option<String> {
    for comp in path.components().rev() {
        let s = comp.as_os_str().to_string_lossy();
        if looks_like_hid_bus_id(&s) {
            return Some(s.to_ascii_uppercase());
        }
    }
    None
}

fn record_hid_order(hid_order: &mut HashMap<String, u32>, key: &str, seq: Option<u32>) {
    if let Some(seq) = seq {
        hid_order
            .entry(key.to_owned())
            .and_modify(|cur| *cur = (*cur).min(seq))
            .or_insert(seq);
    }
}

fn parse_hid_instance_number(hid_key: &str) -> Option<u32> {
    let (_, suffix) = hid_key.split_once('.')?;
    u32::from_str_radix(suffix, 16).ok()
}

fn looks_like_hid_bus_id(name: &str) -> bool {
    // Matches Linux HID device directory names like `0005:054C:0CE6.0001` or `0003:054C:09CC.0002`.
    let Some((bus_vid_pid, suffix)) = name.split_once('.') else {
        return false;
    };
    if suffix.is_empty() || !suffix.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    let mut parts = bus_vid_pid.split(':');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(bus), Some(vid), Some(pid), None)
            if bus.len() == 4
                && vid.len() == 4
                && pid.len() == 4
                && bus.chars().all(|c| c.is_ascii_hexdigit())
                && vid.chars().all(|c| c.is_ascii_hexdigit())
                && pid.chars().all(|c| c.is_ascii_hexdigit())
    )
}

/// Parses Linux `multi_index` (typically `"red green blue"`) into indices into `[r, g, b]`.
fn parse_multi_index(raw: &str) -> [usize; 3] {
    let mut order = [0_usize, 1, 2];
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    if tokens.len() != 3 {
        return order;
    }
    for (slot, tok) in tokens.iter().enumerate() {
        match tok.to_ascii_lowercase().as_str() {
            "red" => order[slot] = 0,
            "green" => order[slot] = 1,
            "blue" => order[slot] = 2,
            _ => return [0, 1, 2],
        }
    }
    order
}

#[derive(Default)]
struct RgbGroup {
    mac: Option<String>,
    hid_key: Option<String>,
    ctrl_name: String,
    red_dir: Option<PathBuf>,
    green_dir: Option<PathBuf>,
    blue_dir: Option<PathBuf>,
    max_brightness: u8,
}

#[expect(
    clippy::too_many_lines,
    reason = "groups multi-color and single-channel RGB sysfs LED entries with cheap pre-filtering"
)]
fn discover_controller_leds(leds_dir: &Path) -> Vec<DiscoveredLed> {
    let Ok(entries) = std::fs::read_dir(leds_dir) else {
        return Vec::new();
    };

    let mut multi: Vec<DiscoveredLed> = Vec::new();
    let mut rgb_groups: BTreeMap<String, RgbGroup> = BTreeMap::new();

    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_ascii_lowercase();

        // Modern `hid-playstation` unified RGB LED (`*:rgb:indicator` or Sony multicolor LED).
        if path.join("multi_intensity").exists() {
            let ancestor = collect_ancestor_info(&path);
            let is_controller_rgb = lower.contains("rgb:indicator")
                || lower.contains("054c")
                || lower.contains("playstation")
                || lower.contains("dualsense")
                || lower.contains("dualshock")
                || ancestor.is_sony_hid;
            if is_controller_rgb {
                let mac = ancestor
                    .mac
                    .or_else(|| extract_mac_from_power_supply(&name, &ancestor.combined_uevent));
                let ctrl_name = parse_controller_name_from_uevent(&name, &ancestor.combined_uevent);
                let max_brightness = read_trimmed(&path.join("max_brightness"))
                    .parse::<u8>()
                    .ok()
                    .filter(|&v| v > 0)
                    .unwrap_or(255);
                let channel_order = parse_multi_index(&read_trimmed(&path.join("multi_index")));
                multi.push(DiscoveredLed {
                    mac,
                    hid_key: ancestor.hid_key,
                    fallback_id: name,
                    ctrl_name,
                    target: ControllerLedTarget::MultiColor {
                        dir: path,
                        max_brightness,
                        channel_order,
                    },
                });
                continue;
            }
        }

        // Legacy `hid-sony` separate `:red`, `:green`, `:blue` LEDs on DualShock 4.
        for (suffix, channel) in [(":red", 0), (":green", 1), (":blue", 2)] {
            if let Some(prefix) = lower.strip_suffix(suffix) {
                // Cheap pre-filter so SBC board status LEDs (e.g. `PWR:red`, `ACT:green`,
                // `orangepi:green:power`) never trigger ancestor sysfs walks.
                let name_hint = prefix.contains("054c")
                    || prefix.contains("sony")
                    || prefix.contains("dualshock")
                    || prefix.contains("dualsense")
                    || prefix.contains("playstation")
                    || prefix.contains("input")
                    || prefix.contains("hid");
                let symlink_hint = !name_hint
                    && std::fs::read_link(&path).is_ok_and(|target| {
                        let s = target.to_string_lossy();
                        s.contains("/hid")
                            || s.contains("054C")
                            || s.contains("054c")
                            || s.contains("/input")
                    });
                if !name_hint && !symlink_hint {
                    continue;
                }

                let ancestor = collect_ancestor_info(&path);
                if prefix.contains("054c")
                    || prefix.contains("sony")
                    || prefix.contains("dualshock")
                    || prefix.contains("dualsense")
                    || ancestor.is_sony_hid
                {
                    let mac = ancestor.mac.or_else(|| {
                        extract_mac_from_power_supply(prefix, &ancestor.combined_uevent)
                    });
                    let ctrl_name =
                        parse_controller_name_from_uevent(prefix, &ancestor.combined_uevent);
                    let max_b = read_trimmed(&path.join("max_brightness"))
                        .parse::<u8>()
                        .ok()
                        .filter(|&v| v > 0)
                        .unwrap_or(255);
                    let group = rgb_groups
                        .entry(prefix.to_owned())
                        .or_insert_with(|| RgbGroup {
                            mac,
                            hid_key: ancestor.hid_key,
                            ctrl_name,
                            max_brightness: max_b,
                            ..RgbGroup::default()
                        });
                    match channel {
                        0 => group.red_dir = Some(path.clone()),
                        1 => group.green_dir = Some(path.clone()),
                        _ => group.blue_dir = Some(path.clone()),
                    }
                }
            }
        }
    }

    for (prefix, group) in rgb_groups {
        if let (Some(red_dir), Some(green_dir), Some(blue_dir)) =
            (group.red_dir, group.green_dir, group.blue_dir)
        {
            multi.push(DiscoveredLed {
                mac: group.mac,
                hid_key: group.hid_key,
                fallback_id: prefix,
                ctrl_name: group.ctrl_name,
                target: ControllerLedTarget::SeparateRgb {
                    red_dir,
                    green_dir,
                    blue_dir,
                    max_brightness: group.max_brightness,
                },
            });
        }
    }

    multi
}

fn read_trimmed(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::time::{SystemTime, UNIX_EPOCH};

    #[cfg(unix)]
    fn temp_dir(tag: &str) -> PathBuf {
        let unique = format!(
            "gl-ctrl-hw-{tag}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn scale_channel_and_power_supply_filter_work_cross_platform() {
        assert_eq!(scale_channel(0, 255), 0);
        assert_eq!(scale_channel(255, 255), 255);
        assert_eq!(scale_channel(128, 100), 50);
        assert!(is_controller_power_supply(
            "ps-controller-battery-aa:bb:cc:dd:ee:ff",
            "Device",
            "Battery"
        ));
        assert!(!is_controller_power_supply("BAT0", "System", "Battery"));
        assert!(!is_controller_power_supply("AC", "System", "Mains"));
    }

    #[test]
    fn normalize_mac_and_extract_from_ps_entry() {
        assert_eq!(
            normalize_mac("aa-bb-cc-dd-ee-ff"),
            Some("AA:BB:CC:DD:EE:FF".to_owned())
        );
        assert_eq!(
            extract_mac_from_power_supply("ps-controller-battery-10:20:30:40:50:60", ""),
            Some("10:20:30:40:50:60".to_owned())
        );
        assert_eq!(
            extract_mac_from_power_supply("hid-00", "HID_UNIQ=de:ad:be:ef:00:01\n"),
            Some("DE:AD:BE:EF:00:01".to_owned())
        );
        assert_eq!(normalize_mac("00:00:00:00:00:00"), None);
        assert!(looks_like_hid_bus_id("0005:054C:0CE6.0001"));
        assert!(!looks_like_hid_bus_id("input12"));
        assert_eq!(parse_multi_index("red green blue"), [0, 1, 2]);
        assert_eq!(parse_multi_index("blue green red"), [2, 1, 0]);
    }

    #[test]
    fn ancestor_device_walk_finds_mac_two_levels_up_and_merges_battery_and_led() {
        let unique = format!(
            "gl-ctrl-hw-ancestor-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let ps = root.join("power_supply");
        let leds = root.join("leds");

        // Use colon-free dir names so this test runs on both Windows and Linux.
        let p1 = ps.join("ps-controller-battery-dualsense");
        std::fs::create_dir_all(p1.join("device/device")).unwrap();
        std::fs::write(p1.join("scope"), "Device\n").unwrap();
        std::fs::write(p1.join("type"), "Battery\n").unwrap();
        std::fs::write(p1.join("capacity"), "72\n").unwrap();
        std::fs::write(p1.join("status"), "Discharging\n").unwrap();
        std::fs::write(
            p1.join("device/device/uevent"),
            "HID_NAME=DualSense Wireless Controller\nHID_UNIQ=aa:bb:cc:dd:ee:01\n",
        )
        .unwrap();

        let l1 = leds.join("dualsense_indicator");
        std::fs::create_dir_all(l1.join("device/device")).unwrap();
        std::fs::write(l1.join("multi_intensity"), "0 0 255\n").unwrap();
        std::fs::write(l1.join("multi_index"), "red green blue\n").unwrap();
        std::fs::write(l1.join("brightness"), "255\n").unwrap();
        std::fs::write(l1.join("max_brightness"), "255\n").unwrap();
        // `device/uevent` has no MAC (just input layer), while `device/device/uevent` has HID_UNIQ.
        std::fs::write(l1.join("device/uevent"), "NAME=\"DualSense\"\n").unwrap();
        std::fs::write(
            l1.join("device/device/uevent"),
            "HID_ID=0005:0000054C:00000CE6\nHID_NAME=DualSense Wireless Controller\nHID_UNIQ=aa:bb:cc:dd:ee:01\n",
        )
        .unwrap();

        let mut cfg = ControllerConfig::default();
        cfg.set_controller_color("AA:BB:CC:DD:EE:01", Some([0, 220, 70]));

        let ctrls = scan_controller_hardware(&ps, &leds, &cfg);
        assert_eq!(ctrls.len(), 1);
        assert_eq!(ctrls[0].mac.as_deref(), Some("AA:BB:CC:DD:EE:01"));
        assert_eq!(ctrls[0].battery_percent, Some(72));
        assert!(ctrls[0].supports_led);
        assert_eq!(ctrls[0].current_color_rgb, Some([0, 220, 70]));

        write_controller_led(ctrls[0].led_target.as_ref().unwrap(), [0, 220, 70]).unwrap();
        assert_eq!(
            std::fs::read_to_string(l1.join("multi_intensity")).unwrap(),
            "0 220 70"
        );
        assert_eq!(
            std::fs::read_to_string(l1.join("brightness")).unwrap(),
            "255"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_input_profile_key_matches_multiple_identical_controllers_by_ordinal() {
        let unique = format!(
            "gl-ctrl-input-match-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let input_dir = std::env::temp_dir().join(unique);
        for (ev, mac) in [
            ("event3", "aa:11:22:33:44:01"),
            ("event12", "bb:11:22:33:44:02"),
        ] {
            let dev = input_dir.join(ev).join("device");
            std::fs::create_dir_all(dev.join("id")).unwrap();
            std::fs::write(dev.join("name"), "DualSense Wireless Controller\n").unwrap();
            std::fs::write(dev.join("id/vendor"), "054c\n").unwrap();
            std::fs::write(dev.join("id/product"), "0ce6\n").unwrap();
            std::fs::write(dev.join("uniq"), format!("{mac}\n")).unwrap();
        }

        let k0 = resolve_input_profile_key_in_dir(
            &input_dir,
            Some(0x054C),
            Some(0x0CE6),
            "DualSense Wireless Controller",
            0,
        );
        let k1 = resolve_input_profile_key_in_dir(
            &input_dir,
            Some(0x054C),
            Some(0x0CE6),
            "DualSense Wireless Controller",
            1,
        );
        assert_eq!(k0.as_deref(), Some("AA:11:22:33:44:01"));
        assert_eq!(k1.as_deref(), Some("BB:11:22:33:44:02"));

        let _ = std::fs::remove_dir_all(&input_dir);
    }

    #[cfg(unix)]
    #[test]
    fn scan_assigns_auto_colors_and_honors_remembered_custom_color() {
        let root = temp_dir("scan");
        let ps = root.join("power_supply");
        let leds = root.join("leds");

        // Controller 1: DualSense with remembered Purple color.
        let p1 = ps.join("ps-controller-battery-11:11:11:11:11:11");
        std::fs::create_dir_all(p1.join("device")).unwrap();
        std::fs::write(p1.join("scope"), "Device\n").unwrap();
        std::fs::write(p1.join("type"), "Battery\n").unwrap();
        std::fs::write(p1.join("capacity"), "85\n").unwrap();
        std::fs::write(p1.join("status"), "Discharging\n").unwrap();
        std::fs::write(
            p1.join("device/uevent"),
            "HID_NAME=DualSense Wireless Controller\nHID_UNIQ=11:11:11:11:11:11\n",
        )
        .unwrap();

        let l1 = leds.join("input10:rgb:indicator");
        std::fs::create_dir_all(l1.join("device")).unwrap();
        std::fs::write(l1.join("multi_intensity"), "0 0 255\n").unwrap();
        std::fs::write(l1.join("brightness"), "255\n").unwrap();
        std::fs::write(l1.join("max_brightness"), "255\n").unwrap();
        std::fs::write(l1.join("device/uniq"), "11:11:11:11:11:11\n").unwrap();

        // Controller 2: DualSense with NO saved color -> auto Red (Player 2).
        let p2 = ps.join("ps-controller-battery-22:22:22:22:22:22");
        std::fs::create_dir_all(p2.join("device")).unwrap();
        std::fs::write(p2.join("scope"), "Device\n").unwrap();
        std::fs::write(p2.join("type"), "Battery\n").unwrap();
        std::fs::write(p2.join("capacity"), "42\n").unwrap();
        std::fs::write(p2.join("status"), "Charging\n").unwrap();
        std::fs::write(
            p2.join("device/uevent"),
            "HID_NAME=DualSense Wireless Controller\nHID_UNIQ=22:22:22:22:22:22\n",
        )
        .unwrap();

        let l2 = leds.join("input11:rgb:indicator");
        std::fs::create_dir_all(l2.join("device")).unwrap();
        std::fs::write(l2.join("multi_intensity"), "0 0 255\n").unwrap();
        std::fs::write(l2.join("brightness"), "255\n").unwrap();
        std::fs::write(l2.join("max_brightness"), "255\n").unwrap();
        std::fs::write(l2.join("device/uniq"), "22:22:22:22:22:22\n").unwrap();

        // Laptop BAT0 should be ignored.
        let bat0 = ps.join("BAT0");
        std::fs::create_dir_all(&bat0).unwrap();
        std::fs::write(bat0.join("scope"), "System\n").unwrap();
        std::fs::write(bat0.join("type"), "Battery\n").unwrap();
        std::fs::write(bat0.join("capacity"), "99\n").unwrap();

        let mut cfg = ControllerConfig::default();
        cfg.set_controller_color("11:11:11:11:11:11", Some([150, 40, 255]));
        cfg.set_controller_name("11:11:11:11:11:11", Some("Living Room Pad".to_owned()));

        let ctrls = scan_controller_hardware(&ps, &leds, &cfg);
        assert_eq!(ctrls.len(), 2);
        assert_eq!(ctrls[0].mac.as_deref(), Some("11:11:11:11:11:11"));
        assert_eq!(ctrls[0].battery_percent, Some(85));
        assert!(!ctrls[0].charging);
        assert_eq!(ctrls[0].current_color_rgb, Some([150, 40, 255])); // remembered Purple
        assert_eq!(ctrls[1].mac.as_deref(), Some("22:22:22:22:22:22"));
        assert_eq!(ctrls[1].battery_percent, Some(42));
        assert!(ctrls[1].charging);
        assert_eq!(ctrls[1].current_color_rgb, Some([255, 25, 25])); // auto Player 2 Red

        // Verify writing unified RGB LED files works cleanly.
        write_controller_led(ctrls[1].led_target.as_ref().unwrap(), [255, 25, 25]).unwrap();
        assert_eq!(
            std::fs::read_to_string(l2.join("multi_intensity")).unwrap(),
            "255 25 25"
        );
        assert_eq!(
            std::fs::read_to_string(l2.join("brightness")).unwrap(),
            "255"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn separate_rgb_dualshock_led_layout_writes_all_channels() {
        let root = temp_dir("ds4");
        let ps = root.join("power_supply");
        let leds = root.join("leds");
        std::fs::create_dir_all(&ps).unwrap();
        for ch in ["red", "green", "blue"] {
            let dir = leds.join(format!("0005:054C:09CC.0001:{ch}"));
            std::fs::create_dir_all(dir.join("device")).unwrap();
            std::fs::write(dir.join("max_brightness"), "255\n").unwrap();
            std::fs::write(dir.join("brightness"), "0\n").unwrap();
            std::fs::write(dir.join("device/uniq"), "aa:bb:cc:dd:ee:ff\n").unwrap();
        }

        let cfg = ControllerConfig::default();
        let ctrls = scan_controller_hardware(&ps, &leds, &cfg);
        assert_eq!(ctrls.len(), 1);
        assert!(ctrls[0].supports_led);
        write_controller_led(ctrls[0].led_target.as_ref().unwrap(), [0, 80, 255]).unwrap();
        assert_eq!(
            std::fs::read_to_string(leds.join("0005:054C:09CC.0001:red/brightness")).unwrap(),
            "0"
        );
        assert_eq!(
            std::fs::read_to_string(leds.join("0005:054C:09CC.0001:green/brightness")).unwrap(),
            "80"
        );
        assert_eq!(
            std::fs::read_to_string(leds.join("0005:054C:09CC.0001:blue/brightness")).unwrap(),
            "255"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn player_slot_tracker_keeps_player1_pinned_when_second_dualsense_has_smaller_mac() {
        let cfg = ControllerConfig::default();
        let mut tracker = PlayerSlotTracker::default();
        let make_pad = |mac: &str| ControllerHwInfo {
            id: mac.to_owned(),
            mac: Some(mac.to_owned()),
            name: "DualSense Wireless Controller".to_owned(),
            battery_percent: Some(90),
            charging: false,
            player_slot: 0,
            current_color_rgb: None,
            supports_led: true,
            led_target: None,
        };

        // First DualSense connects with a lexicographically larger MAC -> Player 1 (slot 0, Blue).
        let mut scan1 = vec![make_pad("D0:BC:C1:AA:BB:01")];
        tracker.assign_slots(&mut scan1, &HashMap::new(), &cfg);
        assert_eq!(scan1[0].id, "D0:BC:C1:AA:BB:01");
        assert_eq!(scan1[0].player_slot, 0);

        // Second DualSense connects with a lexicographically SMALLER MAC -> MUST NOT steal Player 1!
        let mut scan2 = vec![make_pad("4C:B9:9B:00:11:02"), make_pad("D0:BC:C1:AA:BB:01")];
        tracker.assign_slots(&mut scan2, &HashMap::new(), &cfg);
        assert_eq!(scan2[0].id, "D0:BC:C1:AA:BB:01");
        assert_eq!(scan2[0].player_slot, 0);
        assert_eq!(scan2[1].id, "4C:B9:9B:00:11:02");
        assert_eq!(scan2[1].player_slot, 1);

        // If Player 1 disconnects, Player 2 stays on slot 1 while connected; a newly connecting
        // third controller receives the freed slot 0.
        let mut scan3 = vec![make_pad("4C:B9:9B:00:11:02")];
        tracker.assign_slots(&mut scan3, &HashMap::new(), &cfg);
        assert_eq!(scan3[0].id, "4C:B9:9B:00:11:02");
        assert_eq!(scan3[0].player_slot, 1);

        // Boot-time simultaneous discovery breaks ties by kernel HID instance number (.0001 < .0002).
        let mut boot_tracker = PlayerSlotTracker::default();
        let mut boot_scan = vec![make_pad("4C:B9:9B:00:11:02"), make_pad("D0:BC:C1:AA:BB:01")];
        let hid_order = HashMap::from([
            ("D0:BC:C1:AA:BB:01".to_owned(), 1_u32),
            ("4C:B9:9B:00:11:02".to_owned(), 2_u32),
        ]);
        boot_tracker.assign_slots(&mut boot_scan, &hid_order, &cfg);
        assert_eq!(boot_scan[0].id, "D0:BC:C1:AA:BB:01");
        assert_eq!(boot_scan[0].player_slot, 0);
        assert_eq!(boot_scan[1].id, "4C:B9:9B:00:11:02");
        assert_eq!(boot_scan[1].player_slot, 1);
    }
}
