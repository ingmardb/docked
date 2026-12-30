//! Bluetooth management via `bluetoothctl` with controller-first sorting, strict auto-pair
//! filtering, and a centralized deterministic [`BluetoothCoordinator`] state machine.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use tokio::task::JoinSet;

use crate::config::AutoPairDiscoveryMode;
use crate::error::SystemError;
use crate::system::run_linux_command;

const MAX_CONCURRENT_BT_INFO_QUERIES: usize = 4;

/// Polling cadence while manual live Bluetooth discovery is active.
pub const LIVE_BT_SCAN_POLL_INTERVAL: Duration = Duration::from_millis(1750);

/// Polling cadence while background controller auto-pair discovery is actively scanning.
pub const HUNT_BT_POLL_INTERVAL: Duration = Duration::from_secs(3);

/// Polite polling cadence for passive known-controller reconnection when discovery is off.
pub const PASSIVE_AUTO_CONNECT_POLL_INTERVAL: Duration = Duration::from_secs(15);

/// Backoff polling cadence for passive auto-connect when no paired controllers exist.
pub const PASSIVE_NO_PAIRED_POLL_INTERVAL: Duration = Duration::from_secs(60);

/// Bounded auto-pair discovery window duration on startup or external display wake (3 minutes).
pub const DISPLAY_WAKE_PAIR_WINDOW: Duration = Duration::from_secs(180);

/// Active scan slice duration in `Periodic (Always Ready)` duty-cycled mode.
pub const PERIODIC_SCAN_ON_DURATION: Duration = Duration::from_secs(10);

/// Quiet pause slice duration between scans in `Periodic (Always Ready)` duty-cycled mode.
pub const PERIODIC_SCAN_PAUSE_DURATION: Duration = Duration::from_secs(15);

/// Polling cadence for checking `/sys/class/drm/card*-*/status` in `On Display Wake` mode.
pub const DRM_WAKE_POLL_INTERVAL: Duration = Duration::from_secs(4);

/// Maximum continuous manual live discovery duration before auto-stopping.
pub const MAX_LIVE_BT_SCAN_SECS: u64 = 180;

const RECONNECT_BACKOFF_SECS: [u64; 4] = [8, 15, 25, 45];
const PAIR_FAIL_BACKOFF_FIRST: Duration = Duration::from_secs(60);
const PAIR_FAIL_BACKOFF_REPEAT: Duration = Duration::from_secs(180);

/// Case-insensitive name substrings identifying game controllers during Bluetooth discovery.
const CONTROLLER_NAME_MARKERS: [&str; 10] = [
    "dualsense",
    "dualshock",
    "wireless controller",
    "xbox",
    "gamepad",
    "controller",
    "pro controller",
    "joy-con",
    "8bitdo",
    "stadia",
];

/// Non-controller `BlueZ` icon prefixes that must never be auto-paired.
const NON_CONTROLLER_ICON_PREFIXES: [&str; 7] = [
    "audio-",
    "phone",
    "computer",
    "video-",
    "input-keyboard",
    "input-mouse",
    "camera-",
];

/// Detailed metadata parsed from `bluetoothctl info <MAC>`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedDeviceInfo {
    /// Whether the device is paired.
    pub paired: bool,
    /// Whether the device is trusted.
    pub trusted: bool,
    /// Whether the device is currently connected.
    pub connected: bool,
    /// Optional `BlueZ` icon name (e.g. `"input-gaming"`, `"audio-headset"`).
    pub icon: Option<String>,
    /// Optional 24-bit Bluetooth Class of Device (`CoD`), e.g. `0x002508`.
    pub class: Option<u32>,
    /// Optional live RSSI signal strength (present only while actively advertising).
    pub rssi: Option<i16>,
    /// Optional battery percentage (`0..=100`) reported by `BlueZ` (`org.bluez.Battery1`).
    pub battery_percent: Option<u8>,
}

/// A Bluetooth device reported by `bluetoothctl`.
#[expect(
    clippy::struct_excessive_bools,
    reason = "represents independent BlueZ device flags (paired, connected, is_controller, auto_pair_eligible)"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothDevice {
    /// Device Bluetooth MAC address (`AA:BB:CC:DD:EE:FF`).
    pub mac: String,
    /// Human-readable device name.
    pub name: String,
    /// Whether the device is paired.
    pub paired: bool,
    /// Whether the device is currently connected.
    pub connected: bool,
    /// Whether the device is identified as a game controller (by `BlueZ` icon, class, or name).
    pub is_controller: bool,
    /// Live RSSI if the device is actively advertising right now.
    pub rssi: Option<i16>,
    /// Whether this device passes the strict controller-only auto-pair filter.
    pub auto_pair_eligible: bool,
    /// Optional battery percentage (`0..=100`) reported by `BlueZ`.
    pub battery_percent: Option<u8>,
}

/// Snapshot of Bluetooth adapter power state and known devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothSnapshot {
    /// Whether the default Bluetooth controller is powered on.
    pub powered: bool,
    /// Paired and discovered devices sorted with controllers first.
    pub devices: Vec<BluetoothDevice>,
}

/// Inputs driving the centralized [`BluetoothCoordinator`] state machine.
#[expect(
    clippy::struct_excessive_bools,
    reason = "models independent Bluetooth gating flags cleanly"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BluetoothContext {
    /// Number of currently connected gamepads reported by `gilrs`.
    pub connected_gamepads: usize,
    /// Whether the Bluetooth adapter is powered ON.
    pub adapter_powered: bool,
    /// `true` while the user is viewing `Settings -> Controllers & Bluetooth`.
    pub manual_ui_active: bool,
    /// `true` when the user manually started a live scan in the Bluetooth UI.
    pub manual_scan_requested: bool,
    /// `true` while a Moonlight stream or addon is running.
    pub stream_active: bool,
    /// User toggle: automatically reconnect known paired controllers.
    pub auto_connect_enabled: bool,
    /// Background auto-pair discovery strategy (`OnDisplayWake`, `Periodic`, or `ManualOnly`).
    pub auto_pair_mode: AutoPairDiscoveryMode,
}

/// Operating mode computed by [`BluetoothCoordinator`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BluetoothMode {
    /// No discovery or background reconnect active.
    Idle,
    /// Manual Bluetooth UI owns discovery and pairing exclusively.
    ManualUi {
        /// Whether live discovery is currently running for the UI list.
        scanning: bool,
    },
    /// Background controller management (`connected_gamepads == 0`, powered, not in UI, not streaming).
    BackgroundHunt {
        /// Reconnect known paired controllers with polite backoff (zero scanning).
        auto_connect: bool,
        /// Actively run `bluetoothctl scan on` discovery and auto-pair newly advertising controllers.
        auto_pair_scanning: bool,
        /// `true` when `Periodic` mode is currently in its quiet pause slice between scans.
        periodic_paused: bool,
    },
}

/// Duty-cycle phase tracked when [`AutoPairDiscoveryMode::Periodic`] is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeriodicScanPhase {
    /// Actively scanning via `bluetoothctl scan on` until `until`.
    Scanning {
        /// Instant when this active scan slice ends.
        until: Instant,
    },
    /// Quiet pause with `bluetoothctl` stopped until `until`.
    Paused {
        /// Instant when the next active scan slice begins.
        until: Instant,
    },
}

/// Next background action selected by [`BluetoothCoordinator::next_hunt_action`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HuntAction {
    /// Nothing due right now.
    None,
    /// Attempt non-destructive reconnect to a known paired controller.
    ConnectKnown {
        /// Device MAC address.
        mac: String,
        /// Device display name.
        name: String,
    },
    /// Remove a stale bond and re-pair a known controller that is actively advertising and failed
    /// multiple reconnect attempts.
    RemoveAndRepairKnown {
        /// Device MAC address.
        mac: String,
        /// Device display name.
        name: String,
    },
    /// Pause discovery and auto-pair a newly discovered, actively advertising game controller.
    AutoPairNew {
        /// Device MAC address.
        mac: String,
        /// Device display name.
        name: String,
    },
}

#[derive(Debug, Clone, Copy)]
struct BackoffState {
    attempts: u32,
    next_try_at: Instant,
}

/// Centralized, deterministic state machine coordinating manual Bluetooth UI scans,
/// background known-controller reconnection, and smart event-driven controller auto-pairing.
#[derive(Debug, Default)]
pub struct BluetoothCoordinator {
    ctx: BluetoothContext,
    wake_window_expires_at: Option<Instant>,
    pending_disconnect_wake: bool,
    periodic_phase: Option<PeriodicScanPhase>,
    session_ignored_macs: HashSet<String>,
    reconnect_backoff: HashMap<String, BackoffState>,
    pair_backoff: HashMap<String, BackoffState>,
    stale_bond_failures: HashMap<String, u32>,
}

impl BluetoothCoordinator {
    /// Updates the coordinator's external gating context, immediately cancelling any active
    /// timed wake window or periodic duty cycle when gamepads connect, streaming starts,
    /// Bluetooth powers off, manual Bluetooth UI opens, or the mode changes.
    ///
    /// When the last connected controller disconnects (`connected_gamepads` transitions `> 0 -> 0`),
    /// arms `pending_disconnect_wake` so [`Self::tick`] automatically opens a fresh discovery
    /// window as soon as background hunting is eligible.
    pub fn update_context(&mut self, ctx: BluetoothContext) {
        if self.ctx.connected_gamepads > 0 && ctx.connected_gamepads == 0 {
            self.pending_disconnect_wake = true;
        }
        if !ctx.adapter_powered || ctx.connected_gamepads > 0 {
            self.reconnect_backoff.clear();
            self.pending_disconnect_wake = false;
        }
        let bg_allowed = ctx.adapter_powered
            && !ctx.stream_active
            && !ctx.manual_ui_active
            && ctx.connected_gamepads == 0;
        if !bg_allowed || ctx.auto_pair_mode != AutoPairDiscoveryMode::OnDisplayWake {
            self.wake_window_expires_at = None;
        }
        if !bg_allowed || ctx.auto_pair_mode != AutoPairDiscoveryMode::Periodic {
            self.periodic_phase = None;
        }
        self.ctx = ctx;
    }

    /// Returns the current [`BluetoothContext`].
    #[must_use]
    pub const fn context(&self) -> BluetoothContext {
        self.ctx
    }

    /// Starts or refreshes the bounded 3-minute [`DISPLAY_WAKE_PAIR_WINDOW`] when in
    /// [`AutoPairDiscoveryMode::OnDisplayWake`] with no connected gamepads, powered adapter,
    /// no active stream, and manual Bluetooth UI closed.
    pub fn trigger_display_wake_window(&mut self, now: Instant) -> bool {
        if !self.ctx.adapter_powered
            || self.ctx.stream_active
            || self.ctx.manual_ui_active
            || self.ctx.connected_gamepads > 0
            || self.ctx.auto_pair_mode != AutoPairDiscoveryMode::OnDisplayWake
        {
            return false;
        }
        self.pending_disconnect_wake = false;
        self.wake_window_expires_at = Some(now + DISPLAY_WAKE_PAIR_WINDOW);
        true
    }

    /// Advances timed discovery windows and periodic duty-cycle phases to `now`.
    pub fn tick(&mut self, now: Instant) {
        if let Some(exp) = self.wake_window_expires_at
            && now >= exp
        {
            self.wake_window_expires_at = None;
        }

        let bg_allowed = self.ctx.adapter_powered
            && !self.ctx.stream_active
            && !self.ctx.manual_ui_active
            && self.ctx.connected_gamepads == 0;

        if self.pending_disconnect_wake && bg_allowed {
            self.pending_disconnect_wake = false;
            if self.ctx.auto_pair_mode == AutoPairDiscoveryMode::OnDisplayWake {
                self.wake_window_expires_at = Some(now + DISPLAY_WAKE_PAIR_WINDOW);
            }
        }

        let periodic_eligible =
            bg_allowed && self.ctx.auto_pair_mode == AutoPairDiscoveryMode::Periodic;

        if !periodic_eligible {
            self.periodic_phase = None;
            return;
        }

        self.periodic_phase = match self.periodic_phase {
            None => Some(PeriodicScanPhase::Scanning {
                until: now + PERIODIC_SCAN_ON_DURATION,
            }),
            Some(PeriodicScanPhase::Scanning { until }) if now >= until => {
                Some(PeriodicScanPhase::Paused {
                    until: now + PERIODIC_SCAN_PAUSE_DURATION,
                })
            }
            Some(PeriodicScanPhase::Paused { until }) if now >= until => {
                Some(PeriodicScanPhase::Scanning {
                    until: now + PERIODIC_SCAN_ON_DURATION,
                })
            }
            other => other,
        };
    }

    /// Computes the active [`BluetoothMode`] at `now`, enforcing strict mutual exclusion between
    /// manual UI discovery, background discovery, streaming, and connected gamepads.
    #[must_use]
    pub fn mode_at(&self, now: Instant) -> BluetoothMode {
        if !self.ctx.adapter_powered || self.ctx.stream_active {
            return BluetoothMode::Idle;
        }
        if self.ctx.manual_ui_active {
            return BluetoothMode::ManualUi {
                scanning: self.ctx.manual_scan_requested,
            };
        }
        if self.ctx.connected_gamepads > 0 {
            return BluetoothMode::Idle;
        }

        let (auto_pair_scanning, periodic_paused) = match self.ctx.auto_pair_mode {
            AutoPairDiscoveryMode::OnDisplayWake => (
                self.wake_window_expires_at.is_some_and(|exp| now < exp),
                false,
            ),
            AutoPairDiscoveryMode::Periodic => match self.periodic_phase {
                Some(PeriodicScanPhase::Scanning { until }) if now < until => (true, false),
                Some(PeriodicScanPhase::Paused { until }) if now < until => (false, true),
                _ => (false, false),
            },
            AutoPairDiscoveryMode::ManualOnly => (false, false),
        };

        if self.ctx.auto_connect_enabled || auto_pair_scanning || periodic_paused {
            return BluetoothMode::BackgroundHunt {
                auto_connect: self.ctx.auto_connect_enabled,
                auto_pair_scanning,
                periodic_paused,
            };
        }
        BluetoothMode::Idle
    }

    /// Returns the expiration instant of an active timed `On Display Wake` pairing window at `now`.
    #[must_use]
    pub fn pairing_window_expires_at(&self, now: Instant) -> Option<Instant> {
        if self.ctx.auto_pair_mode != AutoPairDiscoveryMode::OnDisplayWake {
            return None;
        }
        if matches!(
            self.mode_at(now),
            BluetoothMode::BackgroundHunt {
                auto_pair_scanning: true,
                ..
            }
        ) {
            self.wake_window_expires_at.filter(|&exp| now < exp)
        } else {
            None
        }
    }

    /// Returns the next phase/window transition deadline (`Some(instant)`) if one is scheduled.
    #[must_use]
    pub fn next_transition_at(&self, now: Instant) -> Option<Instant> {
        match self.ctx.auto_pair_mode {
            AutoPairDiscoveryMode::OnDisplayWake => self.wake_window_expires_at.map(|t| t.max(now)),
            AutoPairDiscoveryMode::Periodic => match self.periodic_phase {
                Some(
                    PeriodicScanPhase::Scanning { until } | PeriodicScanPhase::Paused { until },
                ) => Some(until.max(now)),
                None => None,
            },
            AutoPairDiscoveryMode::ManualOnly => None,
        }
    }

    /// Returns the current [`PeriodicScanPhase`], if any.
    #[must_use]
    pub const fn periodic_phase(&self) -> Option<PeriodicScanPhase> {
        self.periodic_phase
    }

    /// Marks `mac` as intentionally disconnected or forgotten by the user for this session so
    /// background hunting will not immediately re-grab it.
    pub fn mark_manual_ignored(&mut self, mac: &str) {
        self.session_ignored_macs.insert(mac.to_ascii_uppercase());
    }

    /// Clears `mac` from the session ignore set (e.g. when the user manually clicks Connect).
    pub fn clear_manual_ignored(&mut self, mac: &str) {
        let key = mac.to_ascii_uppercase();
        self.session_ignored_macs.remove(&key);
        self.reconnect_backoff.remove(&key);
        self.pair_backoff.remove(&key);
        self.stale_bond_failures.remove(&key);
    }

    /// Selects the next background hunt action due at `now`, respecting cooldowns, backoff,
    /// strict controller-only filtering, and stale-bond safety guards.
    #[must_use]
    pub fn next_hunt_action(
        &self,
        now: Instant,
        devices: &[BluetoothDevice],
        known_macs: &[String],
    ) -> HuntAction {
        let BluetoothMode::BackgroundHunt {
            auto_connect,
            auto_pair_scanning: auto_pair,
            ..
        } = self.mode_at(now)
        else {
            return HuntAction::None;
        };

        // 1. Prioritize newly advertising unpaired game controllers when auto-pair is enabled.
        if auto_pair {
            for dev in devices {
                let key = dev.mac.to_ascii_uppercase();
                if dev.paired
                    || dev.connected
                    || dev.rssi.is_none()
                    || !dev.auto_pair_eligible
                    || self.session_ignored_macs.contains(&key)
                {
                    continue;
                }
                if self
                    .pair_backoff
                    .get(&key)
                    .is_some_and(|entry| now < entry.next_try_at)
                {
                    continue;
                }
                return HuntAction::AutoPairNew {
                    mac: dev.mac.clone(),
                    name: dev.name.clone(),
                };
            }
        }

        // 2. Reconnect known paired controllers with polite backoff.
        if auto_connect {
            let known_set: HashSet<String> =
                known_macs.iter().map(|m| m.to_ascii_uppercase()).collect();
            for dev in devices {
                let key = dev.mac.to_ascii_uppercase();
                if !dev.paired || dev.connected || self.session_ignored_macs.contains(&key) {
                    continue;
                }
                if !dev.is_controller && !known_set.contains(&key) {
                    continue;
                }
                if self
                    .reconnect_backoff
                    .get(&key)
                    .is_some_and(|entry| now < entry.next_try_at)
                {
                    continue;
                }

                // Only remove & re-pair a stale bond if the device is actively advertising right
                // now AND has failed connect cleanly >= 2 times. Never wipe offline controllers.
                let stale_fails = self.stale_bond_failures.get(&key).copied().unwrap_or(0);
                if dev.rssi.is_some() && stale_fails >= 2 && auto_pair {
                    return HuntAction::RemoveAndRepairKnown {
                        mac: dev.mac.clone(),
                        name: dev.name.clone(),
                    };
                }

                return HuntAction::ConnectKnown {
                    mac: dev.mac.clone(),
                    name: dev.name.clone(),
                };
            }
        }

        HuntAction::None
    }

    /// Records the outcome of a background `connect` attempt for a known paired controller.
    pub fn record_connect_result(
        &mut self,
        mac: &str,
        ok: bool,
        is_advertising: bool,
        now: Instant,
    ) {
        let key = mac.to_ascii_uppercase();
        if ok {
            self.reconnect_backoff.remove(&key);
            self.stale_bond_failures.remove(&key);
            return;
        }

        let attempts = self
            .reconnect_backoff
            .get(&key)
            .map_or(0, |b| b.attempts.saturating_add(1));
        let idx = (attempts as usize).min(RECONNECT_BACKOFF_SECS.len() - 1);
        let delay = Duration::from_secs(RECONNECT_BACKOFF_SECS[idx]);
        self.reconnect_backoff.insert(
            key.clone(),
            BackoffState {
                attempts,
                next_try_at: now + delay,
            },
        );

        if is_advertising {
            let entry = self.stale_bond_failures.entry(key).or_insert(0);
            *entry = entry.saturating_add(1);
        }
    }

    /// Records the outcome of a background auto-pair or stale-bond repair attempt.
    pub fn record_pair_result(&mut self, mac: &str, ok: bool, now: Instant) {
        let key = mac.to_ascii_uppercase();
        self.stale_bond_failures.remove(&key);
        if ok {
            self.pair_backoff.remove(&key);
            self.reconnect_backoff.remove(&key);
            return;
        }

        let attempts = self
            .pair_backoff
            .get(&key)
            .map_or(1, |b| b.attempts.saturating_add(1));
        let delay = if attempts >= 2 {
            PAIR_FAIL_BACKOFF_REPEAT
        } else {
            PAIR_FAIL_BACKOFF_FIRST
        };
        self.pair_backoff.insert(
            key,
            BackoffState {
                attempts,
                next_try_at: now + delay,
            },
        );
    }
}

/// Formats the remaining duration of a timed `On Display Wake` auto-pair window
/// (e.g. `"Pairing window active (2m 40s)"` or `"Pairing window active (45s)"`).
#[must_use]
pub fn format_pairing_window_remaining(remaining: Duration) -> String {
    let total_secs = remaining.as_secs();
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if mins > 0 {
        format!("Pairing window active ({mins}m {secs:02}s)")
    } else {
        format!("Pairing window active ({secs}s)")
    }
}

/// Parses `Powered: yes|no` from `bluetoothctl show`.
#[must_use]
pub fn parse_controller_powered(stdout: &str) -> bool {
    stdout
        .lines()
        .map(str::trim)
        .any(|line| line.eq_ignore_ascii_case("Powered: yes"))
}

/// Parses `Device <MAC> <Name>` lines from `bluetoothctl devices`.
#[must_use]
pub fn parse_device_lines(stdout: &str) -> Vec<(String, String)> {
    let mut devices = Vec::new();
    for line in stdout.lines() {
        let Some(rest) = line.trim().strip_prefix("Device ") else {
            continue;
        };
        let mut parts = rest.splitn(2, ' ');
        let Some(mac) = parts.next() else {
            continue;
        };
        let name = parts.next().unwrap_or(mac).trim();
        if !mac.is_empty() {
            devices.push((mac.to_owned(), name.to_owned()));
        }
    }
    devices
}

/// Parses full `bluetoothctl info <MAC>` metadata including icon, class, and live RSSI.
#[must_use]
pub fn parse_device_details(stdout: &str) -> ParsedDeviceInfo {
    let mut info = ParsedDeviceInfo::default();
    for line in stdout.lines().map(str::trim) {
        if line.eq_ignore_ascii_case("Paired: yes") {
            info.paired = true;
        } else if line.eq_ignore_ascii_case("Trusted: yes") {
            info.trusted = true;
        } else if line.eq_ignore_ascii_case("Connected: yes") {
            info.connected = true;
        } else if let Some(val) = line.strip_prefix("Icon:") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                info.icon = Some(trimmed.to_ascii_lowercase());
            }
        } else if let Some(val) = line.strip_prefix("Class:") {
            let token = val.split_whitespace().next().unwrap_or("");
            let hex = token
                .strip_prefix("0x")
                .or_else(|| token.strip_prefix("0X"))
                .unwrap_or(token);
            if let Ok(parsed) = u32::from_str_radix(hex, 16) {
                info.class = Some(parsed);
            }
        } else if let Some(val) = line.strip_prefix("RSSI:") {
            // Format: "RSSI: 0xffffffcc (-52)" or "RSSI: -52"
            let num = val
                .split('(')
                .nth(1)
                .and_then(|s| s.split(')').next())
                .unwrap_or(val)
                .trim();
            if let Ok(rssi) = num.parse::<i16>() {
                info.rssi = Some(rssi);
            }
        } else if let Some(val) = line.strip_prefix("Battery Percentage:") {
            // Format: "Battery Percentage: 0x55 (85)" or "Battery Percentage: 85"
            let num = val
                .split('(')
                .nth(1)
                .and_then(|s| s.split(')').next())
                .unwrap_or(val)
                .trim();
            if let Ok(pct) = num.parse::<u8>() {
                info.battery_percent = Some(pct.min(100));
            }
        }
    }
    info
}

/// Parses `(paired, connected, has_gaming_icon)` booleans from `bluetoothctl info <MAC>`.
#[must_use]
pub fn parse_device_info(stdout: &str) -> (bool, bool, bool) {
    let details = parse_device_details(stdout);
    (
        details.paired,
        details.connected,
        details.icon.as_deref() == Some("input-gaming"),
    )
}

/// Parses `(paired, connected)` booleans from `bluetoothctl info <MAC>`.
#[must_use]
pub fn parse_device_flags(stdout: &str) -> (bool, bool) {
    let (paired, connected, _) = parse_device_info(stdout);
    (paired, connected)
}

/// Returns `true` if a Bluetooth Class of Device (`CoD`) indicates a HID Gamepad (`0x0508`) or
/// Joystick (`0x0504`), such as `0x002508` or `0x002504`.
#[must_use]
pub const fn is_gamepad_class(class: u32) -> bool {
    let major = class & 0x0000_1F00;
    let minor = class & 0x0000_003C;
    major == 0x0000_0500 && matches!(minor, 0x0000_0004 | 0x0000_0008)
}

/// Strict controller-only filter for background auto-pairing: rejects phones, headsets,
/// speakers, TVs, keyboards, mice, and unnamed MAC beacons.
#[must_use]
pub fn is_strict_auto_pair_controller(name: &str, icon: Option<&str>, class: Option<u32>) -> bool {
    if let Some(ic) = icon {
        if ic == "input-gaming" {
            return true;
        }
        if NON_CONTROLLER_ICON_PREFIXES
            .iter()
            .any(|prefix| ic.starts_with(prefix))
        {
            return false;
        }
    }

    if class.is_some_and(is_gamepad_class) {
        return true;
    }

    let lower = name.to_ascii_lowercase();
    CONTROLLER_NAME_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

/// Returns whether a Bluetooth device is a game controller based on `BlueZ` `Icon: input-gaming`
/// or well-known controller name substrings.
#[must_use]
pub fn is_controller_device(name: &str, has_gaming_icon: bool) -> bool {
    is_strict_auto_pair_controller(name, has_gaming_icon.then_some("input-gaming"), None)
}

/// Sorts Bluetooth devices with game controllers always prioritized at the top:
/// 1. Connected controllers
/// 2. Paired or discovered controllers (paired before unpaired)
/// 3. Other connected/paired devices
/// 4. Remaining discovered devices
pub fn sort_devices(devices: &mut [BluetoothDevice]) {
    devices.sort_by(|a, b| {
        device_sort_priority(a)
            .cmp(&device_sort_priority(b))
            .then_with(|| b.connected.cmp(&a.connected))
            .then_with(|| b.paired.cmp(&a.paired))
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
    });
}

const fn device_sort_priority(dev: &BluetoothDevice) -> u8 {
    if dev.is_controller && dev.connected {
        0
    } else if dev.is_controller {
        1
    } else if dev.connected || dev.paired {
        2
    } else {
        3
    }
}

/// Session-scoped cache of already-inspected unpaired non-controller Bluetooth devices so
/// active discovery scans do not re-spawn `bluetoothctl info <MAC>` for nearby BLE/audio
/// devices on every scan tick.
#[derive(Debug, Default)]
pub struct ScanNonControllerCache {
    entries: HashMap<String, BluetoothDevice>,
}

impl ScanNonControllerCache {
    /// Returns the cached non-controller [`BluetoothDevice`] for `mac`, if present.
    #[must_use]
    pub fn get(&self, mac: &str) -> Option<&BluetoothDevice> {
        let key = mac.trim().to_ascii_uppercase();
        self.entries.get(&key)
    }

    /// Records `dev` in the cache only if it is an unpaired, disconnected non-controller.
    ///
    /// Controllers, paired devices, and connected devices are never cached so their live RSSI,
    /// connection, and battery state are always queried fresh.
    pub fn record_if_non_controller(&mut self, dev: &BluetoothDevice) {
        if dev.is_controller || dev.paired || dev.connected {
            return;
        }
        let key = dev.mac.trim().to_ascii_uppercase();
        self.entries.insert(key, dev.clone());
    }

    /// Clears all cached non-controller entries (e.g. when a scan stops or BT powers off).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Returns the number of cached non-controller MAC addresses.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no non-controller devices are cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Reads Bluetooth adapter power state and controller-prioritized device list via `bluetoothctl`.
///
/// # Errors
///
/// Returns [`SystemError`] if `bluetoothctl` is unavailable or fails.
pub async fn get_snapshot() -> Result<BluetoothSnapshot, SystemError> {
    get_snapshot_cached(None).await
}

/// Reads Bluetooth adapter power state and device list via `bluetoothctl`, optionally reusing
/// `non_controller_cache` to skip redundant `bluetoothctl info <MAC>` subprocesses for already
/// inspected unpaired non-controller devices during an active scan session.
///
/// # Errors
///
/// Returns [`SystemError`] if `bluetoothctl` is unavailable or fails.
pub async fn get_snapshot_cached(
    non_controller_cache: Option<&mut ScanNonControllerCache>,
) -> Result<BluetoothSnapshot, SystemError> {
    let show_out = run_linux_command("bluetoothctl", &["show"]).await?;
    let powered = parse_controller_powered(&show_out);

    let devices_out = run_linux_command("bluetoothctl", &["devices"]).await?;
    let raw_devices = parse_device_lines(&devices_out);

    let devices = inspect_raw_devices(raw_devices, non_controller_cache).await;
    Ok(BluetoothSnapshot { powered, devices })
}

/// Reads only paired Bluetooth devices via `bluetoothctl devices Paired` (falling back to
/// [`get_snapshot`] on older `BlueZ` versions that do not support the `Paired` filter).
///
/// Used by passive background `auto_connect` mode so cached unpaired BLE beacons never trigger
/// `bluetoothctl info` subprocesses when no discovery scan is running.
///
/// # Errors
///
/// Returns [`SystemError`] if `bluetoothctl` is unavailable or fails.
pub async fn get_paired_snapshot() -> Result<BluetoothSnapshot, SystemError> {
    let show_out = run_linux_command("bluetoothctl", &["show"]).await?;
    let powered = parse_controller_powered(&show_out);
    if !powered {
        return Ok(BluetoothSnapshot {
            powered: false,
            devices: Vec::new(),
        });
    }

    let Ok(paired_out) = run_linux_command("bluetoothctl", &["devices", "Paired"]).await else {
        return get_snapshot().await;
    };
    let raw_devices = parse_device_lines(&paired_out);
    if raw_devices.is_empty() {
        return Ok(BluetoothSnapshot {
            powered,
            devices: Vec::new(),
        });
    }

    let devices = inspect_raw_devices(raw_devices, None).await;
    Ok(BluetoothSnapshot { powered, devices })
}

async fn inspect_raw_devices(
    raw_devices: Vec<(String, String)>,
    mut non_controller_cache: Option<&mut ScanNonControllerCache>,
) -> Vec<BluetoothDevice> {
    let mut devices = Vec::with_capacity(raw_devices.len());
    let mut in_flight = JoinSet::new();

    for (mac, name) in raw_devices {
        if let Some(cache) = non_controller_cache.as_deref()
            && !is_strict_auto_pair_controller(&name, None, None)
            && let Some(cached) = cache.get(&mac)
        {
            devices.push(cached.clone());
            continue;
        }

        if in_flight.len() >= MAX_CONCURRENT_BT_INFO_QUERIES
            && let Some(Ok(dev)) = in_flight.join_next().await
        {
            if let Some(cache) = non_controller_cache.as_deref_mut() {
                cache.record_if_non_controller(&dev);
            }
            devices.push(dev);
        }
        in_flight.spawn(async move {
            let details = match run_linux_command("bluetoothctl", &["info", &mac]).await {
                Ok(info_out) => parse_device_details(&info_out),
                Err(_) => ParsedDeviceInfo::default(),
            };
            let auto_pair_eligible =
                is_strict_auto_pair_controller(&name, details.icon.as_deref(), details.class);
            BluetoothDevice {
                mac,
                name,
                paired: details.paired,
                connected: details.connected,
                is_controller: auto_pair_eligible,
                rssi: details.rssi,
                auto_pair_eligible,
                battery_percent: details.battery_percent,
            }
        });
    }

    while let Some(res) = in_flight.join_next().await {
        if let Ok(dev) = res {
            if let Some(cache) = non_controller_cache.as_deref_mut() {
                cache.record_if_non_controller(&dev);
            }
            devices.push(dev);
        }
    }

    sort_devices(&mut devices);
    devices
}

/// Reads only the adapter power state for the lightweight top-bar status poller.
///
/// # Errors
///
/// Returns [`SystemError`] if `bluetoothctl` is unavailable or fails.
pub async fn is_powered() -> Result<bool, SystemError> {
    let show_out = run_linux_command("bluetoothctl", &["show"]).await?;
    Ok(parse_controller_powered(&show_out))
}

/// Toggles Bluetooth adapter power on or off.
///
/// # Errors
///
/// Returns [`SystemError`] if `bluetoothctl` fails.
pub async fn set_power(on: bool) -> Result<(), SystemError> {
    if !on {
        let _ = stop_scan().await;
    }
    let arg = if on { "on" } else { "off" };
    let _ = run_linux_command("bluetoothctl", &["power", arg]).await?;
    Ok(())
}

/// Explicitly stops any active `BlueZ` discovery scan.
///
/// # Errors
///
/// Returns [`SystemError`] if `bluetoothctl` is unavailable or fails.
pub async fn stop_scan() -> Result<(), SystemError> {
    let _ = run_linux_command("bluetoothctl", &["scan", "off"]).await?;
    Ok(())
}

fn validate_bt_mac(mac: &str) -> Result<String, SystemError> {
    if mac.chars().any(char::is_control) {
        return Err(SystemError::ParseError(
            "invalid Bluetooth MAC address".to_owned(),
        ));
    }
    crate::system::controller_hw::normalize_mac(mac)
        .ok_or_else(|| SystemError::ParseError(format!("invalid Bluetooth MAC address '{mac}'")))
}

/// Non-destructively trusts and connects an already-paired Bluetooth controller without removing
/// its bond if it is simply powered off.
///
/// # Errors
///
/// Returns [`SystemError`] if `mac` is invalid or `bluetoothctl connect` fails.
pub async fn connect_known_device(mac: &str) -> Result<(), SystemError> {
    let mac = validate_bt_mac(mac)?;
    let _ = run_linux_command("bluetoothctl", &["trust", &mac]).await;
    let _ = run_linux_command("bluetoothctl", &["connect", &mac]).await?;
    Ok(())
}

/// Removes a stale bond and runs the full `NoInputNoOutput` agent pair/trust/connect sequence.
///
/// # Errors
///
/// Returns [`SystemError`] if `mac` is invalid or pairing/connecting fails.
pub async fn remove_and_pair_connect(mac: &str) -> Result<(), SystemError> {
    let mac = validate_bt_mac(mac)?;
    let _ = stop_scan().await;
    let _ = run_linux_command("bluetoothctl", &["disconnect", &mac]).await;
    let _ = run_linux_command("bluetoothctl", &["remove", &mac]).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    pair_trust_connect(&mac).await
}

/// Pairs, trusts, and connects a Bluetooth device reliably for headless Debian controllers.
///
/// Stops any active scan first, registers a `NoInputNoOutput` default agent inside a single
/// `bluetoothctl` session while trusting and pairing, and retries cleanly if an existing stale
/// pairing fails to connect on the first attempt.
///
/// # Errors
///
/// Returns [`SystemError`] if `mac` is invalid or connecting fails after retry.
pub async fn pair_trust_connect(mac: &str) -> Result<(), SystemError> {
    let mac = validate_bt_mac(mac)?;
    let _ = stop_scan().await;

    let already_paired = run_linux_command("bluetoothctl", &["info", &mac])
        .await
        .is_ok_and(|out| parse_device_info(&out).0);

    if already_paired {
        let _ = run_linux_command("bluetoothctl", &["trust", &mac]).await;
        if run_linux_command("bluetoothctl", &["connect", &mac])
            .await
            .is_ok()
        {
            return Ok(());
        }
        let _ = run_linux_command("bluetoothctl", &["disconnect", &mac]).await;
        let _ = run_linux_command("bluetoothctl", &["remove", &mac]).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    run_bluetoothctl_agent_pair(&mac).await?;

    if run_linux_command("bluetoothctl", &["connect", &mac])
        .await
        .is_ok()
    {
        return Ok(());
    }

    tokio::time::sleep(Duration::from_millis(700)).await;
    let _ = run_linux_command("bluetoothctl", &["trust", &mac]).await;
    let _ = run_linux_command("bluetoothctl", &["connect", &mac]).await?;
    Ok(())
}

/// Runs `agent NoInputNoOutput`, `default-agent`, `trust <MAC>`, and `pair <MAC>` within a
/// single `bluetoothctl` process so the headless `BlueZ` pairing agent stays registered throughout.
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        clippy::unused_async,
        reason = "drives interactive bluetoothctl stdin asynchronously on Linux"
    )
)]
async fn run_bluetoothctl_agent_pair(mac: &str) -> Result<(), SystemError> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = mac;
        Err(SystemError::Unavailable(
            "'bluetoothctl' is only available on Linux".to_owned(),
        ))
    }

    #[cfg(target_os = "linux")]
    {
        use std::io::ErrorKind;
        use std::process::Stdio;
        use tokio::io::AsyncWriteExt;
        use tokio::process::Command;

        let mut child = Command::new("bluetoothctl")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| {
                if err.kind() == ErrorKind::NotFound {
                    SystemError::Unavailable("'bluetoothctl' is not installed".to_owned())
                } else {
                    SystemError::Io(err)
                }
            })?;

        if let Some(mut stdin) = child.stdin.take() {
            let script = format!(
                "agent NoInputNoOutput\ndefault-agent\ntrust {mac}\npair {mac}\nconnect {mac}\n"
            );
            let _ = stdin.write_all(script.as_bytes()).await;
            let _ = stdin.flush().await;
            tokio::time::sleep(Duration::from_secs(6)).await;
            let _ = stdin.write_all(b"quit\n").await;
            let _ = stdin.flush().await;
        }

        let _ = tokio::time::timeout(Duration::from_secs(8), child.wait_with_output()).await;
        Ok(())
    }
}

/// Disconnects a Bluetooth device by MAC address.
///
/// # Errors
///
/// Returns [`SystemError`] if `mac` is invalid or `bluetoothctl` fails.
pub async fn disconnect_device(mac: &str) -> Result<(), SystemError> {
    let mac = validate_bt_mac(mac)?;
    let _ = run_linux_command("bluetoothctl", &["disconnect", &mac]).await?;
    Ok(())
}

/// Removes/unpairs a Bluetooth device by MAC address.
///
/// # Errors
///
/// Returns [`SystemError`] if `mac` is invalid or `bluetoothctl` fails.
pub async fn remove_device(mac: &str) -> Result<(), SystemError> {
    let mac = validate_bt_mac(mac)?;
    let _ = run_linux_command("bluetoothctl", &["remove", &mac]).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dev(
        mac: &str,
        name: &str,
        paired: bool,
        connected: bool,
        is_controller: bool,
        rssi: Option<i16>,
    ) -> BluetoothDevice {
        BluetoothDevice {
            mac: mac.to_owned(),
            name: name.to_owned(),
            paired,
            connected,
            is_controller,
            rssi,
            auto_pair_eligible: is_controller,
            battery_percent: None,
        }
    }

    #[test]
    fn parse_controller_powered_detects_yes_and_no() {
        let on = "Controller AA:BB:CC:DD:EE:FF\n\tPowered: yes\n\tDiscoverable: no\n";
        let off = "Controller AA:BB:CC:DD:EE:FF\n\tPowered: no\n";
        assert!(parse_controller_powered(on));
        assert!(!parse_controller_powered(off));
    }

    #[test]
    fn parse_device_details_extracts_icon_class_and_rssi() {
        let info = "\
Device 11:22:33:44:55:66
\tClass: 0x00002508
\tIcon: input-gaming
\tPaired: yes
\tTrusted: yes
\tConnected: no
\tRSSI: 0xffffffcc (-52)
";
        let parsed = parse_device_details(info);
        assert!(parsed.paired);
        assert!(parsed.trusted);
        assert!(!parsed.connected);
        assert_eq!(parsed.icon.as_deref(), Some("input-gaming"));
        assert_eq!(parsed.class, Some(0x0000_2508));
        assert_eq!(parsed.rssi, Some(-52));
        assert_eq!(parsed.battery_percent, None);

        let with_bat = "Paired: yes\nConnected: yes\nBattery Percentage: 0x55 (85)\n";
        assert_eq!(parse_device_details(with_bat).battery_percent, Some(85));
    }

    #[test]
    fn strict_auto_pair_filter_accepts_controllers_and_rejects_non_controllers() {
        assert!(is_strict_auto_pair_controller(
            "DualSense Wireless Controller",
            Some("input-gaming"),
            Some(0x0000_2508)
        ));
        assert!(is_strict_auto_pair_controller(
            "Mystery HID",
            None,
            Some(0x0000_2508)
        ));
        assert!(is_strict_auto_pair_controller("8BitDo Pro 2", None, None));
        assert!(!is_strict_auto_pair_controller(
            "Sony WH-1000XM5",
            Some("audio-headset"),
            None
        ));
        assert!(!is_strict_auto_pair_controller(
            "iPhone",
            Some("phone"),
            None
        ));
        assert!(!is_strict_auto_pair_controller(
            "Living Room TV",
            Some("video-display"),
            None
        ));
        assert!(!is_strict_auto_pair_controller(
            "Keychron K2",
            Some("input-keyboard"),
            None
        ));
    }

    #[test]
    fn coordinator_gates_hunting_on_gamepads_ui_stream_and_adapter() {
        let t0 = Instant::now();
        let mut coord = BluetoothCoordinator::default();
        let mut ctx = BluetoothContext {
            connected_gamepads: 0,
            adapter_powered: true,
            manual_ui_active: false,
            manual_scan_requested: false,
            stream_active: false,
            auto_connect_enabled: true,
            auto_pair_mode: AutoPairDiscoveryMode::OnDisplayWake,
        };
        coord.update_context(ctx);
        // Without a wake trigger, OnDisplayWake does NOT scan 24/7.
        assert_eq!(
            coord.mode_at(t0),
            BluetoothMode::BackgroundHunt {
                auto_connect: true,
                auto_pair_scanning: false,
                periodic_paused: false,
            }
        );

        // Triggering display wake opens a 3-minute discovery window.
        assert!(coord.trigger_display_wake_window(t0));
        assert_eq!(
            coord.mode_at(t0 + Duration::from_secs(10)),
            BluetoothMode::BackgroundHunt {
                auto_connect: true,
                auto_pair_scanning: true,
                periodic_paused: false,
            }
        );
        assert_eq!(
            coord.pairing_window_expires_at(t0 + Duration::from_secs(10)),
            Some(t0 + DISPLAY_WAKE_PAIR_WINDOW)
        );

        // Entering manual Bluetooth UI hands exclusive control to ManualUi and cancels wake window.
        ctx.manual_ui_active = true;
        coord.update_context(ctx);
        assert_eq!(
            coord.mode_at(t0 + Duration::from_secs(11)),
            BluetoothMode::ManualUi { scanning: false }
        );
        assert_eq!(
            coord.pairing_window_expires_at(t0 + Duration::from_secs(11)),
            None
        );

        // Leaving UI with connected_gamepads >= 1 stops hunting immediately.
        ctx.manual_ui_active = false;
        ctx.connected_gamepads = 1;
        coord.update_context(ctx);
        assert_eq!(
            coord.mode_at(t0 + Duration::from_secs(12)),
            BluetoothMode::Idle
        );

        // Streaming stops hunting even with 0 gamepads.
        ctx.connected_gamepads = 0;
        ctx.stream_active = true;
        coord.update_context(ctx);
        assert_eq!(
            coord.mode_at(t0 + Duration::from_secs(13)),
            BluetoothMode::Idle
        );

        // Adapter off stops everything.
        ctx.stream_active = false;
        ctx.adapter_powered = false;
        coord.update_context(ctx);
        assert_eq!(
            coord.mode_at(t0 + Duration::from_secs(14)),
            BluetoothMode::Idle
        );
    }

    #[test]
    fn timed_wake_window_expires_cleanly_and_manual_only_never_scans_in_background() {
        let t0 = Instant::now();
        let mut coord = BluetoothCoordinator::default();
        coord.update_context(BluetoothContext {
            connected_gamepads: 0,
            adapter_powered: true,
            manual_ui_active: false,
            manual_scan_requested: false,
            stream_active: false,
            auto_connect_enabled: false,
            auto_pair_mode: AutoPairDiscoveryMode::OnDisplayWake,
        });

        assert!(coord.trigger_display_wake_window(t0));
        assert_eq!(
            coord.mode_at(t0 + Duration::from_secs(179)),
            BluetoothMode::BackgroundHunt {
                auto_connect: false,
                auto_pair_scanning: true,
                periodic_paused: false,
            }
        );

        // At 180s the window expires cleanly and drops back to Idle.
        coord.tick(t0 + DISPLAY_WAKE_PAIR_WINDOW);
        assert_eq!(
            coord.mode_at(t0 + DISPLAY_WAKE_PAIR_WINDOW),
            BluetoothMode::Idle
        );
        assert_eq!(
            coord.pairing_window_expires_at(t0 + DISPLAY_WAKE_PAIR_WINDOW),
            None
        );

        // ManualOnly ignores wake triggers and never scans in background.
        coord.update_context(BluetoothContext {
            connected_gamepads: 0,
            adapter_powered: true,
            manual_ui_active: false,
            manual_scan_requested: false,
            stream_active: false,
            auto_connect_enabled: true,
            auto_pair_mode: AutoPairDiscoveryMode::ManualOnly,
        });
        assert!(!coord.trigger_display_wake_window(t0 + Duration::from_secs(200)));
        assert_eq!(
            coord.mode_at(t0 + Duration::from_secs(200)),
            BluetoothMode::BackgroundHunt {
                auto_connect: true,
                auto_pair_scanning: false,
                periodic_paused: false,
            }
        );
    }

    #[test]
    fn periodic_mode_duty_cycles_and_cancels_on_gamepad_or_manual_ui() {
        let t0 = Instant::now();
        let mut coord = BluetoothCoordinator::default();
        let mut ctx = BluetoothContext {
            connected_gamepads: 0,
            adapter_powered: true,
            manual_ui_active: false,
            manual_scan_requested: false,
            stream_active: false,
            auto_connect_enabled: true,
            auto_pair_mode: AutoPairDiscoveryMode::Periodic,
        };
        coord.update_context(ctx);

        // Starts in Scanning phase for 10s.
        coord.tick(t0);
        assert_eq!(
            coord.periodic_phase(),
            Some(PeriodicScanPhase::Scanning {
                until: t0 + PERIODIC_SCAN_ON_DURATION
            })
        );
        assert_eq!(
            coord.mode_at(t0 + Duration::from_secs(5)),
            BluetoothMode::BackgroundHunt {
                auto_connect: true,
                auto_pair_scanning: true,
                periodic_paused: false,
            }
        );

        // After 10s -> transitions to Paused for 15s.
        let t1 = t0 + PERIODIC_SCAN_ON_DURATION;
        coord.tick(t1);
        assert_eq!(
            coord.periodic_phase(),
            Some(PeriodicScanPhase::Paused {
                until: t1 + PERIODIC_SCAN_PAUSE_DURATION
            })
        );
        assert_eq!(
            coord.mode_at(t1 + Duration::from_secs(5)),
            BluetoothMode::BackgroundHunt {
                auto_connect: true,
                auto_pair_scanning: false,
                periodic_paused: true,
            }
        );

        // After 15s pause -> transitions back to Scanning for 10s.
        let t2 = t1 + PERIODIC_SCAN_PAUSE_DURATION;
        coord.tick(t2);
        assert_eq!(
            coord.periodic_phase(),
            Some(PeriodicScanPhase::Scanning {
                until: t2 + PERIODIC_SCAN_ON_DURATION
            })
        );

        // Connecting a gamepad immediately cancels periodic cycle.
        ctx.connected_gamepads = 1;
        coord.update_context(ctx);
        assert_eq!(coord.periodic_phase(), None);
        assert_eq!(
            coord.mode_at(t2 + Duration::from_secs(1)),
            BluetoothMode::Idle
        );

        // Re-arming and entering manual BT UI also cancels periodic cycle.
        ctx.connected_gamepads = 0;
        coord.update_context(ctx);
        coord.tick(t2 + Duration::from_secs(2));
        assert!(coord.periodic_phase().is_some());
        ctx.manual_ui_active = true;
        coord.update_context(ctx);
        assert_eq!(coord.periodic_phase(), None);
        assert_eq!(
            coord.mode_at(t2 + Duration::from_secs(3)),
            BluetoothMode::ManualUi { scanning: false }
        );
    }

    #[test]
    fn format_pairing_window_remaining_formats_minutes_and_seconds() {
        assert_eq!(
            format_pairing_window_remaining(Duration::from_secs(160)),
            "Pairing window active (2m 40s)"
        );
        assert_eq!(
            format_pairing_window_remaining(Duration::from_secs(45)),
            "Pairing window active (45s)"
        );
    }

    #[test]
    fn coordinator_respects_manual_ignore_and_stale_bond_guard() {
        let t0 = Instant::now();
        let mut coord = BluetoothCoordinator::default();
        coord.update_context(BluetoothContext {
            connected_gamepads: 0,
            adapter_powered: true,
            manual_ui_active: false,
            manual_scan_requested: false,
            stream_active: false,
            auto_connect_enabled: true,
            auto_pair_mode: AutoPairDiscoveryMode::OnDisplayWake,
        });
        assert!(coord.trigger_display_wake_window(t0));

        let offline_pad = sample_dev(
            "AA:BB:CC:DD:EE:01",
            "DualSense Wireless Controller",
            true,
            false,
            true,
            None,
        );
        // Offline paired controller: tries ConnectKnown, never removes bond even after failures.
        assert_eq!(
            coord.next_hunt_action(t0, std::slice::from_ref(&offline_pad), &[]),
            HuntAction::ConnectKnown {
                mac: "AA:BB:CC:DD:EE:01".to_owned(),
                name: "DualSense Wireless Controller".to_owned(),
            }
        );
        coord.record_connect_result("AA:BB:CC:DD:EE:01", false, false, t0);
        coord.record_connect_result(
            "AA:BB:CC:DD:EE:01",
            false,
            false,
            t0 + Duration::from_secs(20),
        );
        // Still ConnectKnown after backoff, NEVER RemoveAndRepairKnown while offline!
        assert_eq!(
            coord.next_hunt_action(
                t0 + Duration::from_secs(80),
                std::slice::from_ref(&offline_pad),
                &[]
            ),
            HuntAction::ConnectKnown {
                mac: "AA:BB:CC:DD:EE:01".to_owned(),
                name: "DualSense Wireless Controller".to_owned(),
            }
        );

        // If actively advertising AND fails connect twice -> triggers RemoveAndRepairKnown.
        let advertising_pad = sample_dev(
            "AA:BB:CC:DD:EE:01",
            "DualSense Wireless Controller",
            true,
            false,
            true,
            Some(-48),
        );
        coord.record_connect_result(
            "AA:BB:CC:DD:EE:01",
            false,
            true,
            t0 + Duration::from_secs(81),
        );
        coord.record_connect_result(
            "AA:BB:CC:DD:EE:01",
            false,
            true,
            t0 + Duration::from_secs(140),
        );
        assert!(coord.trigger_display_wake_window(t0 + Duration::from_secs(200)));
        assert_eq!(
            coord.next_hunt_action(
                t0 + Duration::from_secs(200),
                std::slice::from_ref(&advertising_pad),
                &[]
            ),
            HuntAction::RemoveAndRepairKnown {
                mac: "AA:BB:CC:DD:EE:01".to_owned(),
                name: "DualSense Wireless Controller".to_owned(),
            }
        );

        // Manual disconnect/forget adds session ignore so hunter stops touching it.
        coord.mark_manual_ignored("AA:BB:CC:DD:EE:01");
        assert_eq!(
            coord.next_hunt_action(
                t0 + Duration::from_secs(260),
                std::slice::from_ref(&advertising_pad),
                &[]
            ),
            HuntAction::None
        );
    }

    #[test]
    fn sort_devices_prioritizes_controllers_above_other_devices() {
        let mut devices = vec![
            sample_dev(
                "00:00:00:00:00:01",
                "AA Random Beacon",
                false,
                false,
                false,
                None,
            ),
            sample_dev("00:00:00:00:00:02", "AirPods Pro", true, true, false, None),
            sample_dev(
                "00:00:00:00:00:03",
                "Xbox Wireless Controller",
                false,
                false,
                true,
                Some(-55),
            ),
            sample_dev(
                "00:00:00:00:00:04",
                "DualSense Wireless Controller",
                true,
                true,
                true,
                None,
            ),
        ];

        sort_devices(&mut devices);

        assert_eq!(devices[0].name, "DualSense Wireless Controller");
        assert_eq!(devices[1].name, "Xbox Wireless Controller");
        assert_eq!(devices[2].name, "AirPods Pro");
        assert_eq!(devices[3].name, "AA Random Beacon");
    }

    #[test]
    fn last_controller_disconnect_automatically_starts_discovery_window() {
        let mut coord = BluetoothCoordinator::default();
        let t0 = Instant::now();

        // Start with 1 controller connected in default OnDisplayWake mode -> Idle.
        let mut ctx = BluetoothContext {
            adapter_powered: true,
            connected_gamepads: 1,
            stream_active: false,
            manual_ui_active: false,
            manual_scan_requested: false,
            auto_connect_enabled: true,
            auto_pair_mode: AutoPairDiscoveryMode::OnDisplayWake,
        };
        coord.update_context(ctx);
        coord.tick(t0);
        assert_eq!(coord.mode_at(t0), BluetoothMode::Idle);

        // Last controller disconnects (1 -> 0) -> automatically opens 3-min discovery window.
        ctx.connected_gamepads = 0;
        coord.update_context(ctx);
        coord.tick(t0 + Duration::from_secs(1));
        assert_eq!(
            coord.mode_at(t0 + Duration::from_secs(1)),
            BluetoothMode::BackgroundHunt {
                auto_connect: true,
                auto_pair_scanning: true,
                periodic_paused: false,
            }
        );
        assert!(
            coord
                .pairing_window_expires_at(t0 + Duration::from_secs(1))
                .is_some()
        );

        // Connecting a new controller cancels discovery immediately; if it disconnects while
        // manual Bluetooth UI is open, discovery automatically starts once manual UI closes.
        ctx.connected_gamepads = 1;
        ctx.manual_ui_active = true;
        coord.update_context(ctx);
        coord.tick(t0 + Duration::from_secs(10));

        ctx.connected_gamepads = 0;
        coord.update_context(ctx);
        coord.tick(t0 + Duration::from_secs(11));
        assert_eq!(
            coord.mode_at(t0 + Duration::from_secs(11)),
            BluetoothMode::ManualUi { scanning: false }
        );

        ctx.manual_ui_active = false;
        coord.update_context(ctx);
        coord.tick(t0 + Duration::from_secs(12));
        assert_eq!(
            coord.mode_at(t0 + Duration::from_secs(12)),
            BluetoothMode::BackgroundHunt {
                auto_connect: true,
                auto_pair_scanning: true,
                periodic_paused: false,
            }
        );
    }

    #[test]
    fn scan_non_controller_cache_caches_only_unpaired_non_controllers() {
        let mut cache = ScanNonControllerCache::default();
        let tv = BluetoothDevice {
            mac: "11:22:33:44:55:66".to_owned(),
            name: "Living Room TV".to_owned(),
            paired: false,
            connected: false,
            rssi: Some(-60),
            is_controller: false,
            auto_pair_eligible: false,
            battery_percent: None,
        };
        let paired_audio = BluetoothDevice {
            mac: "AA:BB:CC:DD:EE:01".to_owned(),
            name: "Headphones".to_owned(),
            paired: true,
            connected: false,
            rssi: None,
            is_controller: false,
            auto_pair_eligible: false,
            battery_percent: None,
        };
        let controller = BluetoothDevice {
            mac: "AA:BB:CC:DD:EE:02".to_owned(),
            name: "DualSense Wireless Controller".to_owned(),
            paired: false,
            connected: false,
            rssi: Some(-48),
            is_controller: true,
            auto_pair_eligible: true,
            battery_percent: None,
        };

        cache.record_if_non_controller(&tv);
        cache.record_if_non_controller(&paired_audio);
        cache.record_if_non_controller(&controller);

        assert!(cache.get("11:22:33:44:55:66").is_some());
        assert!(cache.get("AA:BB:CC:DD:EE:01").is_none());
        assert!(cache.get("AA:BB:CC:DD:EE:02").is_none());

        cache.clear();
        assert!(cache.get("11:22:33:44:55:66").is_none());
    }
}
