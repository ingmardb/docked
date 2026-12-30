//! Core application state, library tile generation, pairing modal, and controller routing.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::addons::InstalledAddon;
use crate::addons::service::AddonEvent;
use crate::config::{
    AppConfig, AppLanguage, BindableAction, CountryRegion, HostConfig, HotkeyAction,
};
use crate::input::{
    ActiveGamepadInfo, ButtonGlyphs, ControllerLiveState, ControllerModel, DetectedControllerType,
    Direction, NavAction,
};
use crate::moonlight::AppsLoadError;
use crate::moonlight::discovery::{
    DiscoveredHost, ReconcileOutcome, reconcile_discovered_host, upsert_discovered_host,
};
use crate::moonlight::health::{
    PostStreamReport, PreStreamFlightReport, VaapiCapabilities, evaluate_hardware_decode,
    evaluate_refresh_rate_match,
};
use crate::moonlight::service::{MoonlightEvent, PendingStreamLaunch};
use crate::moonlight::wol::MacAddress;
use crate::state::navigation::{
    AddonDetailItem, AddonsPage, FocusRegion, GridMoveResult, HostDetailItem, LibraryView,
    SettingsCategory, SettingsPane, SettingsSubPage, StreamingSettingRow, TopBarButton,
    move_grid_focus,
};
use crate::state::osk::{InputVisibility, OskKey, OskOutcome, OskState, OskTarget};
use crate::system::ToolResult;
use crate::system::audio::{AudioDiagnosticsReport, AudioSnapshot};
use crate::system::bluetooth::BluetoothSnapshot;
use crate::system::controller_hw::ControllerHwInfo;
use crate::system::display::DisplayOutput;
use crate::system::nettest::NetworkTestReport;
use crate::system::power::{BatteryInfo, PowerAction};
use crate::system::resources::SystemResourcesSnapshot;
use crate::system::ssh::SshStatus;
use crate::system::updater::ReleaseInfo;
use crate::system::wifi::{DeviceNetworkInfo, WifiSnapshot};

/// Hold duration required on the `Back` button to exit the interactive Controller Tester.
pub const TESTER_HOLD_EXIT_DURATION: Duration = Duration::from_secs(1);

pub mod navigation;
pub mod osk;
mod system_actions;

/// Distinguishes built-in Moonlight tiles, setup prompts, and GitHub Addon tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileKind {
    /// Built-in Moonlight streaming entry.
    Moonlight,
    /// Nearby Moonlight / Sunshine PC discovered automatically on the LAN via `mDNS`.
    Discovered,
    /// Empty-state setup action tile.
    Setup,
    /// Community-installed GitHub addon entry.
    Addon,
}

impl TileKind {
    /// Short uppercase badge label rendered on each tile.
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Moonlight => "MOONLIGHT",
            Self::Discovered => "NEARBY PC",
            Self::Setup => "SETUP",
            Self::Addon => "ADDON",
        }
    }
}

/// Availability status shown on a library tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileStatus {
    /// Streaming host is reachable.
    Online,
    /// An application is currently running on the host and can be resumed.
    Running,
    /// Streaming host is offline.
    Offline,
    /// Wake-on-LAN magic packet was sent and launcher is waiting for host to come online.
    Waking,
    /// Local addon or setup action is ready.
    Ready,
}

impl TileStatus {
    /// Human-readable status label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Online => "Online",
            Self::Running => "Running",
            Self::Offline => "Offline",
            Self::Waking => "Waking...",
            Self::Ready => "Ready",
        }
    }
}

/// Active streaming session tracking per Moonlight host (`Resume` vs `Stream`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActiveHostSession {
    /// Currently running application ID reported by `/serverinfo` (`0` when idle).
    pub current_game_id: u32,
    /// Whether the host currently reports an active/busy session.
    pub is_busy: bool,
    /// Most recently launched app name from this launcher while the session stays active.
    pub last_launched_app: Option<String>,
}

impl ActiveHostSession {
    /// Returns `true` when an app is currently running on the host and can be resumed.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.is_busy || self.current_game_id != 0
    }
}

/// Identifies which Settings dropdown picker modal is currently open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropdownKind {
    /// Choose active Wayland display output (`wlr-randr`).
    DisplayOutput,
    /// Choose deduplicated display resolution (`WxH`).
    DisplayResolution,
    /// Choose refresh rate supported by the active resolution.
    DisplayRefreshRate,
    /// Choose Global Default or a specific controller profile in `Hotkeys & Button Remapping`.
    RemapProfile,
    /// Choose target for Network Diagnostics (Internet download/upload or a paired PC).
    NetworkTestTarget,
    /// Quick actions (`Settings` / `Disconnect`) for a gamepad selected in the top status bar.
    GamepadActions,
}

/// Summary of a connected controller displayed as a selectable chip in the top status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopBarControllerEntry {
    /// Stable profile key (normalized MAC or hardware ID) used to open `ControllerDetail`.
    pub profile_key: String,
    /// Normalized Bluetooth MAC address if known (enables direct `Disconnect`).
    pub bt_mac: Option<String>,
    /// Friendly display name honoring saved `ControllerConfig::display_name`.
    pub display_name: String,
    /// Zero-based player slot (`0` = P1, `1` = P2, ...).
    pub player_slot: usize,
    /// Optional battery percentage (`0..=100`).
    pub battery_percent: Option<u8>,
    /// Whether this controller is currently charging.
    pub charging: bool,
    /// Optional lightbar accent RGB swatch.
    pub color_rgb: Option<[u8; 3]>,
}

/// A single selectable entry inside [`DropdownModalState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropdownOption {
    /// Primary label displayed in the dropdown list.
    pub label: String,
    /// Optional secondary description.
    pub subtitle: Option<String>,
    /// Underlying value applied when selected (output name, `WxH`, or exact `refresh_hz`).
    pub value: String,
    /// Whether this entry is currently active.
    pub active: bool,
}

/// Controller-navigable dropdown picker modal state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropdownModalState {
    /// Which setting this picker applies to.
    pub kind: DropdownKind,
    /// Modal header title.
    pub title: String,
    /// Selectable options.
    pub options: Vec<DropdownOption>,
    /// Currently highlighted option index.
    pub selected_index: usize,
}

/// Action executed when a [`LibraryTile`] is activated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TileAction {
    /// Open the built-in Moonlight streaming PC selector (`Home -> Moonlight`).
    OpenMoonlightHosts,
    /// Open the installed Moonlight apps list for a specific streaming PC (`Moonlight -> PC`).
    OpenMoonlightHost {
        /// Configured host ID.
        host_id: String,
    },
    /// Stream a Moonlight application from the given host.
    LaunchMoonlightApp {
        /// Configured host ID.
        host_id: String,
        /// Application title returned by `moonlight list`.
        app_name: String,
    },
    /// Terminate the active remote Moonlight application/session on the given host.
    QuitMoonlightApp {
        /// Configured host ID.
        host_id: String,
        /// Host display name.
        host_name: String,
        /// Optional name of the running app.
        app_name: Option<String>,
    },
    /// Send a Wake-on-LAN magic packet to an offline host.
    WakeHost {
        /// Configured host ID.
        host_id: String,
    },
    /// Trigger `moonlight list` for an online host with no cached apps yet.
    RefreshHost {
        /// Configured host ID.
        host_id: String,
    },
    /// Start `moonlight pair` for an online host that is not paired yet.
    PairHost {
        /// Configured host ID.
        host_id: String,
    },
    /// Open Settings -> Hosts & Moonlight to add a streaming host.
    OpenHostSettings,
    /// Immediately add a nearby `mDNS`-discovered PC (auto-filling hostname, IP, `WoL` MAC) and
    /// launch the Moonlight PIN pairing modal.
    AddAndPairDiscovered {
        /// Discovered host IP address.
        address: String,
    },
    /// Open the Add Streaming PC sub-page (showing Nearby PCs above manual IP entry).
    OpenAddHost,
    /// Trigger an `mDNS` refresh for nearby Moonlight/Sunshine PCs.
    RefreshNearbyHosts,
    /// Launch an installed GitHub addon.
    LaunchAddon {
        /// Installed addon ID.
        addon_id: String,
    },
}

/// A single launchable tile in the main library grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryTile {
    /// Stable identifier for the tile.
    pub id: String,
    /// Primary title displayed on the tile.
    pub title: String,
    /// Secondary subtitle (e.g. host name or addon version).
    pub subtitle: String,
    /// Whether this tile is a Moonlight app, setup prompt, or GitHub addon.
    pub kind: TileKind,
    /// Current availability status.
    pub status: TileStatus,
    /// RGB accent stripe color.
    pub accent_rgb: [u8; 3],
    /// Optional path to a validated local PNG/JPG icon.
    pub icon_path: Option<PathBuf>,
    /// Action performed when the user activates this tile.
    pub action: TileAction,
}

/// Live reachability state for a configured Moonlight host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostReachability {
    /// Host has not been polled yet.
    Unknown,
    /// Host did not respond to TCP probe.
    Offline,
    /// Wake-on-LAN packet sent; waiting for host to respond.
    Waking,
    /// Host is reachable on the Moonlight port.
    Online,
}

impl HostReachability {
    /// Converts reachability into a [`TileStatus`].
    #[must_use]
    pub const fn to_tile_status(self) -> TileStatus {
        match self {
            Self::Online => TileStatus::Online,
            Self::Waking => TileStatus::Waking,
            Self::Unknown | Self::Offline => TileStatus::Offline,
        }
    }
}

/// Modal state shown while `moonlight pair` is in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingModal {
    /// Identifier of the host being paired.
    pub host_id: String,
    /// Display name of the host being paired.
    pub host_name: String,
    /// 4-digit PIN extracted from Moonlight output, once available.
    pub pin: Option<String>,
    /// Human-readable status line shown inside the modal.
    pub status_message: String,
}

/// Side-effect commands emitted by [`AppState`] and executed by the UI shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppCommand {
    /// Persist `AppState::config` to disk.
    SaveConfig,
    /// Sync updated hosts and Moonlight binary path to the background poller.
    SyncConfig,
    /// Sync Performance Mode state to background services so telemetry intervals adjust.
    SyncPerformanceMode(bool),
    /// Atomically sync global Moonlight streaming preferences to `Moonlight.conf`.
    SyncMoonlightConf,
    /// Push updated controller/UI/auto-pair context to the centralized Bluetooth manager.
    UpdateBluetoothContext,
    /// Push updated saved controller names/colors to the hardware LED sync worker.
    SyncControllerProfiles,
    /// Trigger an immediate controller battery & player-slot LED refresh.
    RefreshControllerHardware,
    /// Enable or disable the background HDMI-CEC TV remote listener immediately.
    SetHdmiCecEnabled(bool),
    /// Push updated Power & Sleep inhibitor policy to the background power manager.
    UpdatePowerPolicy,
    /// Blank (`true`) or restore (`false`) the display for idle screen-off.
    SetScreenBlanked(bool),
    /// Apply the selected system language via `localectl`.
    ApplyLanguage(AppLanguage),
    /// Apply the selected country/region timezone and Wi-Fi regulatory domain.
    ApplyCountry(CountryRegion),
    /// Send a Wake-on-LAN packet to the host with `host_id`.
    WakeHost {
        /// Configured host ID.
        host_id: String,
    },
    /// Run the configured remote shutdown command for the host with `host_id`.
    ShutdownHost {
        /// Configured host ID.
        host_id: String,
    },
    /// Run `moonlight list` for `host_id`.
    RefreshHostApps {
        /// Configured host ID.
        host_id: String,
    },
    /// Spawn `moonlight pair` for `host_id`.
    StartPair {
        /// Configured host ID.
        host_id: String,
    },
    /// Terminate the active `moonlight pair` child process.
    CancelPair,
    /// Start a bounded `mDNS` browse for nearby `_nvstream._tcp.local.` streaming PCs.
    StartHostDiscovery,
    /// Stop any active `mDNS` host discovery browse cleanly.
    StopHostDiscovery,
    /// Launch `moonlight stream` for `app_name` on `host_id`.
    LaunchStream {
        /// Configured host ID.
        host_id: String,
        /// Application title.
        app_name: String,
    },
    /// Run the Layer 1 Pre-Stream Flight Check asynchronously (quick pre-launch check when
    /// `pending_launch` is `Some`, or full on-demand check with LAN jitter probe when `None`).
    RunStreamHealthCheck {
        /// Optional target host ID to probe or launch against.
        host_id: Option<String>,
        /// Optional pending Moonlight launch awaiting pre-flight check completion.
        pending_launch: Option<PendingStreamLaunch>,
    },
    /// Run `moonlight quit` to end the currently running remote app/session on `host_id`.
    QuitHostApp {
        /// Configured host ID.
        host_id: String,
    },
    /// Clone and install a GitHub addon from `repo_url`.
    InstallAddon {
        /// GitHub URL or `owner/repo` shorthand.
        repo_url: String,
    },
    /// Update an installed addon via `git pull --ff-only`.
    UpdateAddon {
        /// Installed addon ID.
        addon_id: String,
    },
    /// Uninstall an installed addon and delete its directory.
    UninstallAddon {
        /// Installed addon ID.
        addon_id: String,
    },
    /// Launch an installed addon's `launch_cmd`.
    LaunchAddon {
        /// Installed addon ID.
        addon_id: String,
    },
    /// Scan Wi-Fi radio state and networks via `nmcli` (`rescan = true` forces a fresh hardware scan).
    RefreshWifi {
        /// Whether to force a fresh AP rescan (`--rescan yes`) instead of `--rescan auto`.
        rescan: bool,
    },
    /// Turn the Wi-Fi radio on or off via `nmcli radio wifi on|off`.
    SetWifiPower(bool),
    /// Refresh local device IPv4/IPv6 and MAC address details.
    RefreshDeviceNetworkInfo,
    /// Collect a one-shot foreground system resource snapshot (CPU, RAM, GPU, Storage).
    RefreshResources {
        /// Whether to also query filesystem storage capacity (`df -kP`).
        include_storage: bool,
    },
    /// Query `OpenSSH` server installation and service status.
    RefreshSshStatus,
    /// Enable (installing `openssh-server` if missing) or disable SSH access.
    SetSshEnabled(bool),
    /// Connect to a Wi-Fi network via `nmcli`.
    ConnectWifi {
        /// Target SSID.
        ssid: String,
        /// Optional password for secured networks.
        password: Option<String>,
    },
    /// Disconnect active Wi-Fi connection.
    DisconnectWifi,
    /// Forget a saved Wi-Fi connection profile.
    ForgetWifi {
        /// Saved SSID to forget.
        ssid: String,
    },
    /// Refresh Bluetooth adapter power and device list.
    RefreshBluetooth,
    /// Toggle Bluetooth adapter power.
    SetBluetoothPower(bool),
    /// Start continuous live Bluetooth discovery.
    StartBluetoothScan,
    /// Stop any active live Bluetooth discovery scan.
    StopBluetoothScan,
    /// Pair, trust, and connect a Bluetooth device.
    PairConnectBluetooth {
        /// Target device MAC address.
        mac: String,
    },
    /// Disconnect a Bluetooth device.
    DisconnectBluetooth {
        /// Target device MAC address.
        mac: String,
    },
    /// Remove/unpair a Bluetooth device.
    RemoveBluetooth {
        /// Target device MAC address.
        mac: String,
    },
    /// Refresh Wayland display outputs and laptop brightness.
    RefreshDisplay,
    /// Apply a display mode via `wlr-randr`.
    ApplyDisplayMode {
        /// Output connector name.
        output: String,
        /// Mode string (`WxH@Hz`).
        mode_arg: String,
    },
    /// Set laptop backlight brightness percentage.
    SetBrightness(u8),
    /// Adjust laptop backlight brightness relatively (used by hardware Fn keys and hotkeys).
    StepBrightness(i8),
    /// Refresh `PipeWire` audio sinks and volume.
    RefreshAudio,
    /// Switch default `PipeWire` audio sink.
    SetDefaultAudioSink(u32),
    /// Set `PipeWire` default sink volume percentage.
    SetAudioVolume(u8),
    /// Adjust `PipeWire` default sink volume relatively (used by hardware Fn keys and hotkeys).
    StepAudioVolume(i8),
    /// Toggle `PipeWire` default sink mute.
    ToggleAudioMute,
    /// Play a single short test tone on the active default audio output.
    PlayTestTone,
    /// Run read-only audio diagnostics and save the full report to a user log file.
    RunAudioDiagnostics,
    /// Safely restart the user's `PipeWire` / `WirePlumber` stack without root privileges.
    RestartAudioStack,
    /// Back up `~/.local/state/wireplumber` to a timestamped directory and restart the audio stack.
    ResetWirePlumberState,
    /// Run the asynchronous network diagnostics test (latency, jitter, packet loss, and speed).
    RunNetworkTest {
        /// Optional `(host_name, host_address)` to test latency/jitter against.
        host_target: Option<(String, String)>,
    },
    /// Execute a `systemctl` power action.
    ExecutePowerAction(PowerAction),
    /// Cleanly close the launcher with exit code 0 to return to a terminal.
    ExitToTerminal,
    /// Query GitHub Releases for a newer launcher version.
    CheckForUpdates {
        /// Whether initiated manually by the user (displays toast on up-to-date/error).
        manual: bool,
    },
    /// Download, verify, and install a release update via the root-safe helper.
    InstallUpdate {
        /// Target release tag (e.g. `"v0.2.0"`).
        tag: String,
    },
    /// Cleanly restart the launcher into the newly installed binary.
    RestartLauncher,
}

/// Live state for the interactive `Settings -> Controller -> Test Controller` sub-view.
#[derive(Debug, Clone, PartialEq)]
pub struct ControllerTesterState {
    /// Active controller silhouette rendered in the diagram.
    pub preview_model: ControllerModel,
    /// Latest live button, trigger, and analog stick telemetry from `gilrs`.
    pub live: ControllerLiveState,
    /// Timestamp when the `Back` button began being held to exit the tester.
    pub back_held_since: Option<Instant>,
}

/// Controller-navigable modal state when a newer launcher release is available or installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateModalState {
    /// Release metadata fetched from GitHub Releases.
    pub release: ReleaseInfo,
    /// `true` = primary button (`Update Now` / `Restart Now`) focused, `false` = `Later` focused.
    pub update_focused: bool,
    /// Active installation stage while the update helper runs (`None` before starting / after done).
    pub progress: Option<String>,
    /// `true` once the update finished installing and the user is being asked whether to restart.
    pub restart_ready: bool,
}

/// Action awaiting explicit user confirmation before execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    /// Power off the system.
    PowerOff,
    /// Reboot the system.
    Reboot,
    /// Suspend the system to RAM.
    Suspend,
    /// Remove a configured Moonlight host.
    RemoveHost {
        /// Zero-based index into `AppConfig::hosts`.
        host_index: usize,
        /// Display name of the host to remove.
        host_name: String,
    },
    /// Shut down a remote Moonlight streaming host PC using its configured command.
    ShutdownHost {
        /// Configured host ID.
        host_id: String,
        /// Display name of the host to shut down.
        host_name: String,
    },
    /// End the currently running remote app/session on a Moonlight host via `moonlight quit`.
    QuitHostApp {
        /// Configured host ID.
        host_id: String,
        /// Display name of the host.
        host_name: String,
        /// Optional name of the running app.
        app_name: Option<String>,
    },
    /// Forget a saved Wi-Fi connection profile.
    ForgetWifi {
        /// SSID to forget.
        ssid: String,
    },
    /// Disconnect the active Wi-Fi connection.
    DisconnectWifi,
    /// Turn off the Wi-Fi radio.
    DisableWifi,
    /// Uninstall an installed GitHub addon and delete its directory.
    UninstallAddon {
        /// Addon manifest ID.
        addon_id: String,
        /// Display name of the addon.
        addon_name: String,
    },
    /// Reset global controller glyphs and button bindings to defaults.
    ResetControllerDefaults,
    /// Restore a single controller's custom button mappings back to Global Default.
    ResetControllerProfileMappings {
        /// Normalized controller MAC / ID key.
        profile_key: String,
        /// Friendly controller name for status messages.
        display_name: String,
    },
    /// Reset Moonlight stream settings and executable path to defaults.
    ResetMoonlightDefaults,
    /// Disconnect a connected Bluetooth device.
    DisconnectBluetooth {
        /// Device MAC address.
        mac: String,
        /// Device display name.
        name: String,
    },
    /// Unpair and remove a Bluetooth device.
    RemoveBluetooth {
        /// Device MAC address.
        mac: String,
        /// Device display name.
        name: String,
    },
    /// Turn off the Bluetooth adapter (disconnects wireless Bluetooth controllers).
    DisableBluetooth,
    /// Back up `~/.local/state/wireplumber` to a timestamped directory and restart the audio stack.
    ResetWirePlumberState,
}

impl ConfirmAction {
    /// Short dialog heading for modal confirmation prompts.
    #[must_use]
    pub const fn modal_title(&self) -> &'static str {
        match self {
            Self::PowerOff => "Shut Down System?",
            Self::Reboot => "Restart System?",
            Self::Suspend => "Suspend System?",
            Self::RemoveHost { .. } => "Remove Streaming Host?",
            Self::ShutdownHost { .. } => "Shut Down Host PC?",
            Self::QuitHostApp { .. } => "End Game / Task?",
            Self::ForgetWifi { .. } => "Forget Wi-Fi Network?",
            Self::DisconnectWifi => "Disconnect Wi-Fi?",
            Self::DisableWifi => "Turn Off Wi-Fi?",
            Self::UninstallAddon { .. } => "Uninstall Addon?",
            Self::ResetControllerDefaults => "Reset Controller Settings?",
            Self::ResetControllerProfileMappings { .. } => "Restore Default Mappings?",
            Self::ResetMoonlightDefaults => "Reset Moonlight Settings?",
            Self::DisconnectBluetooth { .. } => "Disconnect Bluetooth Device?",
            Self::RemoveBluetooth { .. } => "Forget Bluetooth Device?",
            Self::DisableBluetooth => "Turn Off Bluetooth?",
            Self::ResetWirePlumberState => "Reset WirePlumber State?",
        }
    }

    /// Descriptive body sentence shown inside a confirmation modal.
    #[must_use]
    pub fn modal_message(&self) -> String {
        match self {
            Self::PowerOff => "The console will shut down immediately.".to_owned(),
            Self::Reboot => "The console will restart immediately.".to_owned(),
            Self::Suspend => "The console will enter low-power sleep mode.".to_owned(),
            Self::RemoveHost { host_name, .. } => {
                format!("Remove '{host_name}' and its Wake-on-LAN settings from configuration?")
            }
            Self::ShutdownHost { host_name, .. } => {
                format!("Run the remote shutdown command for '{host_name}'?")
            }
            Self::QuitHostApp {
                host_name,
                app_name,
                ..
            } => match app_name.as_deref() {
                Some(app) => format!(
                    "End '{app}' running on '{host_name}'? Any unsaved progress in the remote app may be lost."
                ),
                None => format!(
                    "End the active game or task running on '{host_name}'? Any unsaved progress may be lost."
                ),
            },
            Self::ForgetWifi { ssid } => {
                format!("Disconnect from '{ssid}' and delete the saved Wi-Fi password?")
            }
            Self::DisconnectWifi => "Drop the current wireless connection?".to_owned(),
            Self::DisableWifi => {
                "Turning off Wi-Fi will disconnect this device from your wireless network."
                    .to_owned()
            }
            Self::UninstallAddon { addon_name, .. } => {
                format!("Run cleanup and permanently delete '{addon_name}' from disk?")
            }
            Self::ResetControllerDefaults => {
                "Restore default glyph style and all global button bindings?".to_owned()
            }
            Self::ResetControllerProfileMappings { display_name, .. } => {
                format!(
                    "Restore '{display_name}' to Global Default button mappings? Name and lightbar color are kept."
                )
            }
            Self::ResetMoonlightDefaults => {
                "Restore default Moonlight video, audio, input, and executable settings?".to_owned()
            }
            Self::DisconnectBluetooth { name, .. } => {
                format!(
                    "Disconnect '{name}'? If this is your active controller, navigation may stop."
                )
            }
            Self::RemoveBluetooth { name, .. } => {
                format!("Unpair and remove '{name}' from Bluetooth devices?")
            }
            Self::DisableBluetooth => {
                "Turning off Bluetooth will disconnect all wireless Bluetooth controllers. You may need a keyboard, mouse, or USB controller to turn it back on."
                    .to_owned()
            }
            Self::ResetWirePlumberState => {
                "Move ~/.local/state/wireplumber to a timestamped backup folder and restart PipeWire & WirePlumber? Your saved audio defaults will be cleared cleanly without deleting the backup."
                    .to_owned()
            }
        }
    }

    /// Action label displayed on the destructive Confirm button.
    #[must_use]
    pub const fn confirm_button_label(&self) -> &'static str {
        match self {
            Self::PowerOff | Self::ShutdownHost { .. } => "Shut Down",
            Self::QuitHostApp { .. } => "End Task",
            Self::Reboot => "Restart",
            Self::Suspend => "Suspend",
            Self::RemoveHost { .. } => "Remove Host",
            Self::ForgetWifi { .. } => "Forget Wi-Fi",
            Self::DisconnectWifi | Self::DisconnectBluetooth { .. } => "Disconnect",
            Self::DisableWifi => "Turn Off Wi-Fi",
            Self::DisableBluetooth => "Turn Off Bluetooth",
            Self::ResetWirePlumberState => "Backup & Reset",
            Self::UninstallAddon { .. } => "Uninstall",
            Self::ResetControllerDefaults
            | Self::ResetControllerProfileMappings { .. }
            | Self::ResetMoonlightDefaults => "Reset",
            Self::RemoveBluetooth { .. } => "Forget Device",
        }
    }
}

/// Unified destructive-action confirmation state, cleared automatically on focus/page changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingConfirm {
    /// Inline two-step confirmation on a sidebar row (press Confirm again to proceed).
    Inline(ConfirmAction),
    /// Centered high-impact confirmation modal with Cancel focused by default.
    Modal {
        /// Action to run if the user confirms.
        action: ConfirmAction,
        /// `false` = Cancel focused (safe default), `true` = Confirm focused.
        confirm_focused: bool,
    },
}

/// Pre-launch warning modal displayed when Layer 1 detects a critical stream mismatch
/// (such as 60 FPS on a 30 Hz display or missing VA-API hardware decode for the selected codec).
#[derive(Debug, Clone, PartialEq)]
pub struct StreamWarningModalState {
    /// Target host ID.
    pub host_id: String,
    /// Target Moonlight app name.
    pub app_name: String,
    /// Layer 1 flight check report containing the critical findings.
    pub report: PreStreamFlightReport,
    /// Zero-based focused button index:
    /// - With FPS fix: `0 = Cancel`, `1 = Launch Anyway`, `2 = Match FPS & Launch`.
    /// - Without FPS fix: `0 = Cancel`, `1 = Launch Anyway`.
    pub focused_button: usize,
}

impl StreamWarningModalState {
    /// Creates a new pre-stream warning modal, defaulting focus to `Match FPS & Launch` when a
    /// safe 1-click FPS fix is available, or `Cancel` otherwise.
    #[must_use]
    pub const fn new(host_id: String, app_name: String, report: PreStreamFlightReport) -> Self {
        let focused_button = if report.suggested_match_fps.is_some() {
            2
        } else {
            0
        };
        Self {
            host_id,
            app_name,
            report,
            focused_button,
        }
    }

    /// Number of action buttons shown in this warning modal (`2` or `3`).
    #[must_use]
    pub const fn button_count(&self) -> usize {
        if self.report.suggested_match_fps.is_some() {
            3
        } else {
            2
        }
    }
}

/// Active hotkey capture state when adding or remapping a binding in Settings -> Hotkeys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemapCapture {
    /// Action waiting for the next gamepad button, gamepad combo, or keyboard/hardware key.
    pub action: HotkeyAction,
    /// When `true` and `action` is a `Nav` action, a single gamepad button replaces the primary
    /// button binding; when `false`, any captured input is appended as an additional hotkey.
    pub replace_primary: bool,
    /// Deadline after which capture times out automatically.
    pub expires_at: Instant,
}

/// Flattened display mode row cached for zero-allocation rendering in Settings -> Display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayModeRow {
    /// Output connector name (e.g. `"HDMI-A-1"`).
    pub output: String,
    /// Raw mode argument passed to `wlr-randr --mode`.
    pub mode_arg: String,
    /// Pre-formatted row label (e.g. `"HDMI-A-1: 1920x1080 @ 60 Hz"`).
    pub label: String,
    /// Whether this mode is currently active.
    pub current: bool,
}

/// Cached UI state for native Linux system settings sub-views.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "tracks independent live async UI states (BT scan, BT hunting, BT pairing busy, network test)"
)]
pub struct SystemUiState {
    /// Latest Wi-Fi radio state and scan result.
    pub wifi: ToolResult<WifiSnapshot>,
    /// Latest Bluetooth snapshot.
    pub bluetooth: ToolResult<BluetoothSnapshot>,
    /// Whether a manual Bluetooth discovery scan is currently running.
    pub bluetooth_scanning: bool,
    /// Whether background controller hunting is actively running (`connected_gamepads == 0`).
    pub bluetooth_hunting: bool,
    /// Expiration instant of an active timed `On Display Wake` auto-pair discovery window.
    pub bluetooth_pairing_window_until: Option<Instant>,
    /// Whether Bluetooth pairing/connecting is currently in progress (suppresses idle sleep).
    pub bluetooth_pairing_busy: bool,
    /// Latest `wlr-randr` display outputs.
    pub display_outputs: ToolResult<Vec<DisplayOutput>>,
    /// Pre-flattened display mode entries corresponding to [`Self::display_outputs`].
    pub display_mode_rows: Vec<DisplayModeRow>,
    /// Currently selected display output name in `Settings -> Display & Audio`.
    pub selected_display_output: Option<String>,
    /// Whether the persisted [`crate::config::DisplayConfig`] mode has been checked/restored
    /// during this session (ensures we only auto-apply once after startup).
    pub display_mode_restored: bool,
    /// Current laptop backlight percentage (`None` if no backlight device is present).
    pub brightness_percent: Option<u8>,
    /// Latest `PipeWire` audio snapshot.
    pub audio: ToolResult<AudioSnapshot>,
    /// Whether read-only audio diagnostics are currently running.
    pub audio_diagnostics_running: bool,
    /// Latest completed read-only audio diagnostics report, if any.
    pub audio_diagnostics_report: Option<AudioDiagnosticsReport>,
    /// Whether a safe audio recovery action (`Restart` / `Reset`) is currently in flight.
    pub audio_recovery_busy: bool,
    /// SSID awaiting password entry via the masked On-Screen Keyboard.
    pub pending_wifi_ssid: Option<String>,
    /// Whether an asynchronous network diagnostics test is currently running.
    pub network_testing: bool,
    /// Live status message while the network diagnostics test is running.
    pub network_test_progress: Option<String>,
    /// Latest completed network diagnostics report, if any.
    pub network_test_report: Option<NetworkTestReport>,
    /// Selected target host ID for Network Diagnostics (`None` = pure Internet download & upload).
    pub network_test_target_host_id: Option<String>,
    /// Whether the Bluetooth device list under the Bluetooth toggle is currently expanded.
    pub bluetooth_devices_expanded: bool,
    /// Whether the Wi-Fi networks list under `Settings -> Network` is currently expanded.
    pub wifi_networks_expanded: bool,
    /// Whether a manual Wi-Fi scan is currently running.
    pub wifi_scanning: bool,
    /// Cached local device IPv4/IPv6 and MAC address details.
    pub device_network_info: Option<DeviceNetworkInfo>,
    /// Latest foreground snapshot displayed inside `Settings -> System -> Resource Monitor`.
    pub resources: Option<SystemResourcesSnapshot>,
    /// Latest `OpenSSH` server installation/service state.
    pub ssh_status: ToolResult<SshStatus>,
    /// Whether an SSH install/enable/disable operation is currently in progress.
    pub ssh_busy: bool,
    /// Live connected controller battery percentages, player slots, and LED targets.
    pub controllers_hw: Vec<ControllerHwInfo>,
    /// Controller MAC/ID awaiting rename via the On-Screen Keyboard.
    pub pending_controller_mac: Option<String>,
    /// Live HDMI-CEC adapter/backend status label shown in `Settings -> Controllers & Bluetooth`.
    pub hdmi_cec_status: Option<String>,
    /// Cached VA-API hardware decode capabilities probed once per app session on Linux.
    pub vaapi_caps: Option<VaapiCapabilities>,
    /// Whether an on-demand Layer 1 Stream Health Check is currently running.
    pub stream_health_running: bool,
    /// Most recent Layer 1 Pre-Stream Flight Check report, if any.
    pub last_flight_check: Option<PreStreamFlightReport>,
    /// Most recent Layer 2 Post-Stream Moonlight Telemetry Analysis report, if any.
    pub last_stream_report: Option<PostStreamReport>,
}

impl Default for SystemUiState {
    fn default() -> Self {
        Self {
            wifi: ToolResult::Unavailable("Not scanned yet".to_owned()),
            bluetooth: ToolResult::Unavailable("Not loaded yet".to_owned()),
            bluetooth_scanning: false,
            bluetooth_hunting: false,
            bluetooth_pairing_window_until: None,
            bluetooth_pairing_busy: false,
            display_outputs: ToolResult::Unavailable("Not loaded yet".to_owned()),
            display_mode_rows: Vec::new(),
            selected_display_output: None,
            display_mode_restored: false,
            brightness_percent: None,
            audio: ToolResult::Unavailable("Not loaded yet".to_owned()),
            audio_diagnostics_running: false,
            audio_diagnostics_report: None,
            audio_recovery_busy: false,
            pending_wifi_ssid: None,
            network_testing: false,
            network_test_progress: None,
            network_test_report: None,
            network_test_target_host_id: None,
            bluetooth_devices_expanded: false,
            wifi_networks_expanded: false,
            wifi_scanning: false,
            device_network_info: None,
            resources: None,
            ssh_status: ToolResult::Unavailable("Not checked yet".to_owned()),
            ssh_busy: false,
            controllers_hw: Vec::new(),
            pending_controller_mac: None,
            hdmi_cec_status: None,
            vaapi_caps: None,
            stream_health_running: false,
            last_flight_check: None,
            last_stream_report: None,
        }
    }
}

/// Live system indicators shown in the top status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemStatus {
    /// Network label (e.g. `"Wi-Fi: Home"`, `"Ethernet"`, `"Offline"`, or `"Desktop"`).
    pub network_label: String,
    /// Whether Bluetooth is currently powered on (`None` if unavailable).
    pub bluetooth_powered: Option<bool>,
    /// Optional battery status (`None` on desktops/SBCs without a battery).
    pub battery: Option<BatteryInfo>,
    /// Number of currently connected gamepads reported by `gilrs`.
    pub connected_gamepads: usize,
}

impl Default for SystemStatus {
    fn default() -> Self {
        Self {
            network_label: "Offline".to_owned(),
            bluetooth_powered: None,
            battery: None,
            connected_gamepads: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum PowerOrigin {
    #[default]
    Settings,
    TopBar,
}

/// Complete mutable state of the launcher UI.
#[derive(Debug)]
pub struct AppState {
    /// User configuration (Performance Mode, grid columns, Moonlight hosts & stream settings).
    pub config: AppConfig,
    /// Tiles displayed in the main library grid.
    pub tiles: Vec<LibraryTile>,
    /// Currently focused UI region.
    pub focus: FocusRegion,
    /// Active drill-down view inside the main Library / Apps launcher area.
    pub library_view: LibraryView,
    /// Optional drill-down sub-page inside fullscreen Settings.
    pub settings_sub_page: SettingsSubPage,
    /// Selected controller MAC/ID when [`SettingsSubPage::ControllerDetail`] is open.
    pub controller_detail_id: Option<String>,
    /// Target controller MAC/ID when editing button mappings (`None` = Global Default).
    pub remap_profile_id: Option<String>,
    pub(super) remap_from_controller_detail: bool,
    /// Active sub-page inside the Addons overlay.
    pub addons_page: AddonsPage,
    pub(super) power_origin: PowerOrigin,
    /// Unified confirmation state (inline or centered modal), cleared on focus/page changes.
    pub pending_confirm: Option<PendingConfirm>,
    /// Effective column count currently rendered by the library grid (synced by `library::show`).
    pub effective_grid_columns: usize,
    /// Live progress message while an addon is cloning, installing, or updating.
    pub addon_progress: Option<String>,
    /// Installed GitHub addons loaded from disk.
    pub installed_addons: Vec<InstalledAddon>,
    /// Remembers the last focused library tile when returning from top bar, Settings, or Addons.
    pub last_library_index: usize,
    last_home_index: usize,
    last_hosts_index: usize,
    /// Active On-Screen Keyboard state, if open.
    pub osk: Option<OskState>,
    /// Active Moonlight pairing modal, if open.
    pub pairing_modal: Option<PairingModal>,
    /// Interactive Controller Tester sub-view state, if open.
    pub controller_tester: Option<ControllerTesterState>,
    /// Self-update prompt modal, if open.
    pub update_modal: Option<UpdateModalState>,
    /// Layer 1 pre-stream critical mismatch warning modal, if open.
    pub stream_warning_modal: Option<StreamWarningModalState>,
    /// Controller-navigable dropdown picker modal (Display Output / Resolution / Refresh Rate).
    pub dropdown_modal: Option<DropdownModalState>,
    /// Controller targeted by an open [`DropdownKind::GamepadActions`] modal.
    pub topbar_gamepad_target: Option<TopBarControllerEntry>,
    /// Latest discovered update newer than the running binary, if any.
    pub available_update: Option<ReleaseInfo>,
    /// Release info for an update that already finished installing and is waiting for restart.
    pub pending_restart_release: Option<ReleaseInfo>,
    /// Whether a manual or background update check is currently in flight.
    pub checking_updates: bool,
    /// Live reachability status per configured host ID.
    pub host_status: HashMap<String, HostReachability>,
    /// Active streaming session state per configured host ID (`Resume` vs `Stream`).
    pub host_sessions: HashMap<String, ActiveHostSession>,
    /// Cached Moonlight application titles per configured host ID.
    pub host_apps: HashMap<String, Vec<String>>,
    /// Configured host IDs known to be unpaired with this Moonlight client.
    pub unpaired_hosts: HashSet<String>,
    /// Nearby not-yet-added Moonlight/Sunshine hosts discovered over `mDNS`.
    pub discovered_hosts: Vec<DiscoveredHost>,
    /// `true` while an `mDNS` `_nvstream._tcp.local.` browse burst is actively running.
    pub host_discovery_active: bool,
    /// Top bar system status indicators.
    pub status: SystemStatus,
    /// Metadata for the currently active connected gamepad, if any.
    pub active_gamepad: Option<ActiveGamepadInfo>,
    /// Bitmask of currently held controller buttons (used for multi-button combo hotkeys).
    pub held_gamepad_buttons: u16,
    /// Active button-capture state when remapping an action in Settings -> Controller.
    pub remap_capture: Option<RemapCapture>,
    /// Controllers temporarily allowed to navigate the Docked UI for the current session only
    /// (normalized uppercase MAC/ID; never persisted to `config.toml`, cleared on disconnect).
    pub session_ui_control_ids: HashSet<String>,
    /// Normalized uppercase profile keys of all currently connected `gilrs` gamepads.
    pub connected_gamepad_keys: HashSet<String>,
    /// Cached UI state for native Linux system settings sub-views.
    pub system_ui: SystemUiState,
    /// Cached resolved path of the Moonlight CLI executable (computed off the UI thread).
    pub resolved_moonlight_bin: String,
    /// Sample text field value used to test the OSK from Settings in Phase 1.
    pub demo_input_text: String,
    /// GitHub repository URL entered in the Addons sidebar.
    pub addon_repo_url: String,
    /// Transient feedback banner displayed at the bottom of the library.
    pub status_banner: Option<String>,
    pending_commands: Vec<AppCommand>,
    next_host_seq: usize,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new(AppConfig::default())
    }
}

impl AppState {
    /// Creates a new [`AppState`] from `config`, initializing host statuses and library tiles.
    #[must_use]
    pub fn new(config: AppConfig) -> Self {
        let mut host_status = HashMap::new();
        for host in &config.hosts {
            let initial = if host.auto_wol_on_boot && host.mac_address.is_some() {
                HostReachability::Waking
            } else {
                HostReachability::Offline
            };
            host_status.insert(host.id.clone(), initial);
        }

        let next_host_seq = config.hosts.len() + 1;
        let resolved_moonlight_bin = config.effective_moonlight_bin().to_owned();
        let effective_grid_columns = config.effective_grid_columns();
        let mut state = Self {
            config,
            tiles: Vec::new(),
            focus: FocusRegion::Library { index: 0 },
            library_view: LibraryView::Home,
            settings_sub_page: SettingsSubPage::None,
            controller_detail_id: None,
            remap_profile_id: None,
            remap_from_controller_detail: false,
            addons_page: AddonsPage::Root,
            power_origin: PowerOrigin::Settings,
            pending_confirm: None,
            effective_grid_columns,
            addon_progress: None,
            installed_addons: Vec::new(),
            last_library_index: 0,
            last_home_index: 0,
            last_hosts_index: 0,
            osk: None,
            pairing_modal: None,
            controller_tester: None,
            update_modal: None,
            stream_warning_modal: None,
            dropdown_modal: None,
            topbar_gamepad_target: None,
            available_update: None,
            pending_restart_release: None,
            checking_updates: false,
            host_status,
            host_sessions: HashMap::new(),
            host_apps: HashMap::new(),
            unpaired_hosts: HashSet::new(),
            discovered_hosts: Vec::new(),
            host_discovery_active: false,
            status: SystemStatus::default(),
            active_gamepad: None,
            held_gamepad_buttons: 0,
            remap_capture: None,
            session_ui_control_ids: HashSet::new(),
            connected_gamepad_keys: HashSet::new(),
            system_ui: SystemUiState::default(),
            resolved_moonlight_bin,
            demo_input_text: String::new(),
            addon_repo_url: String::new(),
            status_banner: None,
            pending_commands: Vec::new(),
            next_host_seq,
        };
        state.rebuild_tiles();
        state
    }

    /// Drains all queued side-effect [`AppCommand`]s.
    pub fn drain_commands(&mut self) -> Vec<AppCommand> {
        std::mem::take(&mut self.pending_commands)
    }

    /// Returns the effective UI control permission mode (`Off`, `For This Session`, or `Always`)
    /// for `profile_key`.
    #[must_use]
    pub fn controller_ui_control_mode(
        &self,
        profile_key: &str,
    ) -> crate::config::ControllerUiControlMode {
        let key = profile_key.trim().to_ascii_uppercase();
        if self.config.controller.ui_control_always(&key) {
            crate::config::ControllerUiControlMode::Always
        } else if self.session_ui_control_ids.contains(&key) {
            crate::config::ControllerUiControlMode::ForThisSession
        } else {
            crate::config::ControllerUiControlMode::Off
        }
    }

    /// Sets the UI control permission mode for `profile_key`.
    ///
    /// - `Off`: removes temporary session permission and clears persistent `Always` flag.
    /// - `ForThisSession`: grants temporary in-memory permission without writing it to disk
    ///   (clears any prior `Always` flag).
    /// - `Always`: saves persistent permission to `config.toml` by MAC/ID.
    pub fn set_controller_ui_control_mode(
        &mut self,
        profile_key: &str,
        mode: crate::config::ControllerUiControlMode,
    ) {
        let key = profile_key.trim().to_ascii_uppercase();
        if key.is_empty() {
            return;
        }
        let config_changed = match mode {
            crate::config::ControllerUiControlMode::Off => {
                self.session_ui_control_ids.remove(&key);
                self.config.controller.set_ui_control_always(&key, false)
            }
            crate::config::ControllerUiControlMode::ForThisSession => {
                self.session_ui_control_ids.insert(key.clone());
                self.config.controller.set_ui_control_always(&key, false)
            }
            crate::config::ControllerUiControlMode::Always => {
                self.session_ui_control_ids.remove(&key);
                self.config.controller.set_ui_control_always(&key, true)
            }
        };
        if config_changed {
            self.pending_commands.push(AppCommand::SaveConfig);
        }
    }

    /// Updates the set of connected `gilrs` gamepad profile keys and prunes expired temporary
    /// `For This Session` permissions for any controller that disconnected.
    pub fn update_connected_gamepad_keys(&mut self, keys: Vec<String>) {
        self.connected_gamepad_keys = keys
            .into_iter()
            .map(|k| k.trim().to_ascii_uppercase())
            .filter(|k| !k.is_empty())
            .collect();
        self.prune_session_ui_control_ids();
    }

    /// Drops any `For This Session` UI control grants belonging to controllers that are no longer
    /// connected in either `gilrs` or sysfs hardware telemetry.
    pub(super) fn prune_session_ui_control_ids(&mut self) {
        if self.session_ui_control_ids.is_empty() {
            return;
        }
        let hw = &self.system_ui.controllers_hw;
        let gilrs_keys = &self.connected_gamepad_keys;
        if hw.is_empty() && gilrs_keys.is_empty() {
            if self.status.connected_gamepads == 0 {
                self.session_ui_control_ids.clear();
            }
            return;
        }
        self.session_ui_control_ids.retain(|key| {
            gilrs_keys.contains(key)
                || hw.iter().any(|c| {
                    c.id.eq_ignore_ascii_case(key)
                        || c.mac
                            .as_deref()
                            .is_some_and(|m| m.eq_ignore_ascii_case(key))
                })
        });
    }

    /// Returns `true` while the user is actively viewing `Settings -> System -> Resource Monitor`
    /// (so foreground polling only runs while this view is visible).
    #[must_use]
    pub const fn is_resource_monitor_open(&self) -> bool {
        matches!(
            self.focus,
            FocusRegion::Settings {
                category: SettingsCategory::System,
                ..
            }
        ) && matches!(self.settings_sub_page, SettingsSubPage::ResourceMonitor)
    }

    /// Returns whether the controller identified by `(source_key, is_primary_gamepad)` is allowed
    /// to navigate the Docked UI right now.
    ///
    /// Player 1 (lowest connected player slot), a sole connected controller, Controller Tester,
    /// and button remap capture are always permitted so the user can never be locked out.
    #[must_use]
    pub fn is_controller_permitted_for_ui(
        &self,
        source_key: Option<&str>,
        is_primary_gamepad: bool,
    ) -> bool {
        if self.controller_tester.is_some() || self.remap_capture.is_some() {
            return true;
        }
        if self.status.connected_gamepads <= 1 {
            return true;
        }

        if let Some(raw_key) = source_key {
            let key = raw_key.trim();
            if !key.is_empty() {
                if let Some(min_slot) = self
                    .system_ui
                    .controllers_hw
                    .iter()
                    .map(|c| c.player_slot)
                    .min()
                    && let Some(hw) = self.system_ui.controllers_hw.iter().find(|c| {
                        c.id.eq_ignore_ascii_case(key)
                            || c.mac
                                .as_deref()
                                .is_some_and(|m| m.eq_ignore_ascii_case(key))
                    })
                {
                    if hw.player_slot == min_slot {
                        return true;
                    }
                    return self.controller_ui_control_mode(key)
                        != crate::config::ControllerUiControlMode::Off;
                }

                if is_primary_gamepad {
                    return true;
                }
                return self.controller_ui_control_mode(key)
                    != crate::config::ControllerUiControlMode::Off;
            }
        }

        is_primary_gamepad
    }

    /// Resolves the stable profile key (normalized MAC / ID) of the currently active connected
    /// controller, if known, so per-controller button mappings apply automatically.
    #[must_use]
    pub fn active_controller_profile_key(&self) -> Option<&str> {
        if let Some(key) = self
            .active_gamepad
            .as_ref()
            .and_then(|gp| gp.profile_key.as_deref())
            .filter(|k| !k.trim().is_empty())
        {
            return Some(key);
        }
        if self.system_ui.controllers_hw.len() == 1 {
            let c = &self.system_ui.controllers_hw[0];
            return Some(c.mac.as_deref().unwrap_or(c.id.as_str()));
        }
        if let Some(gp) = &self.active_gamepad {
            let gp_lower = gp.name.to_ascii_lowercase();
            let mut matches = self.system_ui.controllers_hw.iter().filter(|c| {
                let hw_lower = c.name.to_ascii_lowercase();
                hw_lower == gp_lower || hw_lower.contains(&gp_lower) || gp_lower.contains(&hw_lower)
            });
            if let (Some(first), None) = (matches.next(), matches.next()) {
                return Some(first.mac.as_deref().unwrap_or(first.id.as_str()));
            }
        }
        None
    }

    /// Returns a friendly display label for a controller profile key (`MAC` or `ID`).
    #[must_use]
    pub fn remap_profile_display_name(&self, profile_key: &str) -> String {
        if let Some(custom) = self
            .config
            .controller
            .profile(profile_key)
            .and_then(|p| p.custom_name.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            return custom.to_owned();
        }
        if let Some(hw) = self.system_ui.controllers_hw.iter().find(|c| {
            c.mac
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case(profile_key))
                || c.id.eq_ignore_ascii_case(profile_key)
        }) {
            return format!("{} (P{})", hw.name, hw.player_slot + 1);
        }
        if let Some(gp) = self.active_gamepad.as_ref().filter(|gp| {
            gp.profile_key
                .as_deref()
                .is_some_and(|k| k.eq_ignore_ascii_case(profile_key))
        }) {
            return gp.name.clone();
        }
        profile_key.to_owned()
    }

    /// Resolves dynamic button prompt glyphs for the active controller and user preferences,
    /// falling back to keyboard keycaps when no controller is connected in `Auto` mode.
    #[must_use]
    pub fn glyphs(&self) -> ButtonGlyphs<'_> {
        self.glyphs_for_profile(self.active_controller_profile_key())
    }

    /// Resolves button prompt glyphs using a specific mapping profile (`None` = Global Default).
    #[must_use]
    pub fn glyphs_for_profile<'a>(&'a self, profile_key: Option<&'a str>) -> ButtonGlyphs<'a> {
        let detected = self
            .active_gamepad
            .as_ref()
            .map_or(DetectedControllerType::Xbox, |gp| gp.detected_type);
        ButtonGlyphs::resolve_for_controller(
            &self.config.controller,
            detected,
            self.status.connected_gamepads,
            profile_key,
        )
    }

    /// Opens the interactive Controller Tester sub-view initialized to the connected controller's
    /// silhouette (or Xbox if no controller is connected).
    pub fn open_controller_tester(&mut self) {
        self.pending_confirm = None;
        let preview_model = self
            .active_gamepad
            .as_ref()
            .map_or(ControllerModel::Xbox, |gp| gp.model);
        self.controller_tester = Some(ControllerTesterState {
            preview_model,
            live: ControllerLiveState::default(),
            back_held_since: None,
        });
    }

    /// Closes the interactive Controller Tester sub-view.
    pub fn close_controller_tester(&mut self) {
        self.controller_tester = None;
        self.clamp_settings_and_addons_focus();
    }

    /// Updates live Controller Tester telemetry and checks for 1-second hold-to-exit on `Back`.
    pub fn apply_live_controller_state(&mut self, live: ControllerLiveState, now: Instant) {
        let back_button = self
            .config
            .controller
            .effective_button_for(self.active_controller_profile_key(), BindableAction::Back);
        let Some(tester) = self.controller_tester.as_mut() else {
            return;
        };
        tester.live = live;
        if live.is_button_pressed(back_button) {
            let started = *tester.back_held_since.get_or_insert(now);
            if now.saturating_duration_since(started) >= TESTER_HOLD_EXIT_DURATION {
                self.controller_tester = None;
            }
        } else {
            tester.back_held_since = None;
        }
    }

    /// Advances the Controller Tester hold-to-exit timer even when no new gamepad event arrives.
    pub fn tick_controller_tester(&mut self, now: Instant) {
        if let Some(tester) = &self.controller_tester
            && let Some(started) = tester.back_held_since
            && now.saturating_duration_since(started) >= TESTER_HOLD_EXIT_DURATION
        {
            self.controller_tester = None;
        }
    }

    /// Starts installing the update shown in [`Self::update_modal`], or restarts immediately if
    /// the update has already finished installing.
    pub fn start_modal_update(&mut self) {
        let Some(modal) = self.update_modal.as_mut() else {
            return;
        };
        if modal.restart_ready {
            self.update_modal = None;
            self.pending_commands.push(AppCommand::RestartLauncher);
            return;
        }
        if modal.progress.is_some() {
            return;
        }
        let tag = modal.release.tag.clone();
        modal.progress = Some("Downloading update...".to_owned());
        self.pending_commands
            .push(AppCommand::InstallUpdate { tag });
    }

    /// Dismisses [`Self::update_modal`] if no installation is currently running.
    pub fn dismiss_update_modal(&mut self) {
        let was_restart_ready = self.update_modal.as_ref().is_some_and(|m| m.restart_ready);
        if self
            .update_modal
            .as_ref()
            .is_some_and(|m| m.progress.is_none())
        {
            self.update_modal = None;
            if was_restart_ready {
                self.status_banner =
                    Some("Update installed — restart Docked later to apply".to_owned());
            }
            self.clamp_settings_and_addons_focus();
        }
    }

    pub(super) fn stop_bt_scan_if_active(&mut self) {
        if self.system_ui.bluetooth_scanning {
            self.system_ui.bluetooth_scanning = false;
            if self.status_banner.as_deref() == Some("Scanning for Bluetooth devices...") {
                self.status_banner = None;
            }
            self.pending_commands.push(AppCommand::StopBluetoothScan);
        }
    }

    pub(super) fn clear_remap_capture_if_active(&mut self) {
        if self.remap_capture.take().is_some()
            && self.status_banner.as_deref().is_some_and(|msg| {
                msg.starts_with("Press gamepad button")
                    || msg.starts_with("Press primary controller button")
            })
        {
            self.status_banner = None;
        }
    }

    /// Applies an asynchronous [`MoonlightEvent`] from the background service.
    #[expect(
        clippy::too_many_lines,
        reason = "flat dispatch over all MoonlightEvent variants"
    )]
    pub fn apply_moonlight_event(&mut self, event: MoonlightEvent) {
        match event {
            MoonlightEvent::BinaryResolved(path) => {
                self.resolved_moonlight_bin = path;
            }
            MoonlightEvent::HostStatusChanged { host_id, online } => {
                let next = if online {
                    HostReachability::Online
                } else {
                    self.host_sessions.remove(&host_id);
                    HostReachability::Offline
                };
                self.host_status.insert(host_id, next);
                self.rebuild_tiles();
            }
            MoonlightEvent::HostSessionChanged {
                host_id,
                current_game_id,
                is_busy,
            } => {
                let entry = self.host_sessions.entry(host_id).or_default();
                entry.current_game_id = current_game_id;
                entry.is_busy = is_busy;
                if !entry.is_active() {
                    entry.last_launched_app = None;
                }
                self.rebuild_tiles();
            }
            MoonlightEvent::AppsLoaded { host_id, apps } => {
                self.apply_host_apps_loaded(host_id, apps);
            }
            MoonlightEvent::WolSent {
                host_id,
                host_name,
                result,
            } => match result {
                Ok(()) => {
                    self.host_status.insert(host_id, HostReachability::Waking);
                    self.status_banner = Some(format!("Wake-on-LAN sent to {host_name}"));
                    self.rebuild_tiles();
                }
                Err(err) => {
                    self.host_status.insert(host_id, HostReachability::Offline);
                    self.status_banner = Some(format!("WoL failed for {host_name}: {err}"));
                    self.rebuild_tiles();
                }
            },
            MoonlightEvent::HostShutdownFinished {
                host_id: _,
                host_name,
                result,
            } => {
                self.status_banner = Some(match result {
                    Ok(()) => format!("Shutdown command sent to {host_name}"),
                    Err(err) => format!("Shutdown failed for {host_name}: {err}"),
                });
            }
            MoonlightEvent::QuitFinished {
                host_id,
                host_name,
                result,
            } => match result {
                Ok(()) => {
                    if let Some(sess) = self.host_sessions.get_mut(&host_id) {
                        sess.current_game_id = 0;
                        sess.is_busy = false;
                        sess.last_launched_app = None;
                    }
                    self.status_banner = Some(format!("Ended running task on {host_name}"));
                    self.rebuild_tiles();
                }
                Err(err) => {
                    self.status_banner = Some(format!("Could not end task on {host_name}: {err}"));
                }
            },
            MoonlightEvent::PairPin { host_id, pin } => {
                if let Some(modal) = self.pairing_modal.as_mut()
                    && modal.host_id == host_id
                {
                    modal.pin = Some(pin);
                    "Enter this PIN on your host PC (Sunshine / Apollo / GeForce Experience)"
                        .clone_into(&mut modal.status_message);
                }
            }
            MoonlightEvent::PairFinished {
                host_id,
                host_name,
                result,
            } => {
                if self
                    .pairing_modal
                    .as_ref()
                    .is_some_and(|m| m.host_id == host_id)
                {
                    self.pairing_modal = None;
                }
                match result {
                    Ok(()) => {
                        self.unpaired_hosts.remove(&host_id);
                        self.status_banner = Some(format!("Paired with {host_name}"));
                        self.rebuild_tiles();
                        self.pending_commands
                            .push(AppCommand::RefreshHostApps { host_id });
                    }
                    Err(err) => {
                        self.status_banner = Some(format!("Pairing {host_name}: {err}"));
                    }
                }
            }
            MoonlightEvent::StreamFinished {
                host_id,
                app_name,
                error,
            } => {
                if error.is_some()
                    && let Some(sess) = self.host_sessions.get_mut(&host_id)
                    && sess.current_game_id == 0
                {
                    sess.is_busy = false;
                    sess.last_launched_app = None;
                    self.rebuild_tiles();
                }
                self.status_banner = Some(match error {
                    Some(err) => format!("Stream '{app_name}' error: {err}"),
                    None => format!("Stream '{app_name}' ended"),
                });
            }
            MoonlightEvent::MacDiscovered { host_id, mac } => {
                if let Some(host) = self.config.hosts.iter_mut().find(|h| h.id == host_id)
                    && host.mac_address.is_none()
                {
                    host.mac_address = Some(mac.clone());
                    let host_name = host.name.clone();
                    self.status_banner = Some(format!("Auto-detected MAC {mac} for {host_name}"));
                    self.rebuild_tiles();
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::SyncConfig);
                }
            }
            MoonlightEvent::UniqueIdDiscovered { host_id, unique_id } => {
                if let Some(host) = self.config.hosts.iter_mut().find(|h| h.id == host_id)
                    && host.unique_id.is_none()
                {
                    host.unique_id = Some(unique_id.clone());
                    self.discovered_hosts.retain(|d| {
                        !d.unique_id
                            .as_deref()
                            .is_some_and(|u| u.eq_ignore_ascii_case(&unique_id))
                    });
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::SyncConfig);
                }
            }
            MoonlightEvent::DiscoveryStateChanged(active) => {
                self.host_discovery_active = active;
                if self.config.hosts.is_empty() {
                    self.rebuild_tiles();
                }
            }
            MoonlightEvent::HostDiscovered(discovered) => {
                self.apply_discovered_host(discovered);
            }
            MoonlightEvent::VaapiCapabilitiesLoaded(caps) => {
                self.system_ui.vaapi_caps = Some(caps);
            }
            MoonlightEvent::PreStreamCheckFinished {
                report,
                pending_launch,
            } => {
                self.system_ui.stream_health_running = false;
                self.system_ui.last_flight_check = Some(report.clone());
                if let Some(pending) = pending_launch {
                    if self.config.stream_health.warnings_enabled() && report.has_critical() {
                        self.status_banner = None;
                        self.stream_warning_modal = Some(StreamWarningModalState::new(
                            pending.host_id,
                            pending.app_name,
                            report,
                        ));
                    } else {
                        self.dispatch_moonlight_launch(pending.host_id, pending.app_name);
                    }
                } else {
                    let (crit, warn, ok) = report.summary_counts();
                    self.status_banner = Some(format!(
                        "Stream Health Check: {ok} OK • {warn} warning(s) • {crit} critical"
                    ));
                    self.clamp_settings_and_addons_focus();
                }
            }
            MoonlightEvent::PostStreamReportReady(report) => {
                let alert = self
                    .config
                    .stream_health
                    .alerts_enabled()
                    .then(|| report.alert_toast_message())
                    .flatten();
                self.system_ui.last_stream_report = Some(report);
                if let Some(msg) = alert {
                    self.status_banner = Some(msg);
                }
                self.clamp_settings_and_addons_focus();
            }
        }
    }

    fn apply_discovered_host(&mut self, discovered: DiscoveredHost) {
        match reconcile_discovered_host(&mut self.config.hosts, &discovered) {
            ReconcileOutcome::UpdatedExisting {
                host_index,
                changed,
                ip_changed,
            } => {
                self.prune_discovered_matching(&discovered);
                if changed {
                    if ip_changed && let Some(host) = self.config.hosts.get(host_index) {
                        self.status_banner =
                            Some(format!("Updated IP for {} to {}", host.name, host.address));
                    }
                    self.rebuild_tiles();
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::SyncConfig);
                }
            }
            ReconcileOutcome::NewHost => {
                upsert_discovered_host(&mut self.discovered_hosts, discovered);
                self.rebuild_tiles();
                self.clamp_settings_and_addons_focus();
            }
        }
    }

    fn prune_discovered_matching(&mut self, target: &DiscoveredHost) {
        self.discovered_hosts.retain(|entry| {
            let same_uid = target.unique_id.as_deref().is_some_and(|u| {
                entry
                    .unique_id
                    .as_deref()
                    .is_some_and(|eu| eu.eq_ignore_ascii_case(u))
            });
            let same_addr = entry.address.eq_ignore_ascii_case(&target.address);
            !(same_uid || same_addr)
        });
    }

    /// Opens the `Settings -> Streaming -> Add Streaming PC` sub-page (showing Nearby PCs above
    /// manual IP entry) and starts a bounded `mDNS` discovery scan.
    pub fn open_add_host_screen(&mut self) {
        if let FocusRegion::Library { index } = self.focus {
            self.last_library_index = index;
        }
        let was_bt = self.is_bluetooth_manual_ui_active();
        if was_bt {
            self.stop_bt_scan_if_active();
        }
        self.clear_remap_capture_if_active();
        self.pending_confirm = None;
        self.settings_sub_page = SettingsSubPage::AddHost;
        self.power_origin = PowerOrigin::Settings;
        self.focus = FocusRegion::Settings {
            category: SettingsCategory::Streaming,
            pane: SettingsPane::Content { index: 0 },
        };
        self.pending_commands.push(AppCommand::StartHostDiscovery);
        if was_bt {
            self.pending_commands
                .push(AppCommand::UpdateBluetoothContext);
        }
    }

    /// Adds a nearby `mDNS`-discovered host (auto-filling hostname, IP, `unique_id`, and `WoL` MAC)
    /// and immediately starts the Moonlight PIN pairing modal.
    pub fn add_and_pair_discovered_host(&mut self, address: &str) {
        let Some(pos) = self
            .discovered_hosts
            .iter()
            .position(|d| d.address.eq_ignore_ascii_case(address))
        else {
            return;
        };
        let discovered = self.discovered_hosts.remove(pos);

        let host_id = match reconcile_discovered_host(&mut self.config.hosts, &discovered) {
            ReconcileOutcome::UpdatedExisting {
                host_index,
                changed,
                ..
            } => {
                if changed {
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::SyncConfig);
                }
                self.config.hosts[host_index].id.clone()
            }
            ReconcileOutcome::NewHost => {
                let id = format!("host-{}", self.next_host_seq);
                self.next_host_seq += 1;
                let mut host =
                    HostConfig::new(id.clone(), discovered.hostname.clone(), discovered.address);
                host.unique_id = discovered.unique_id;
                host.mac_address = discovered.mac_address;
                let host_index = self.config.hosts.len();
                self.host_status
                    .insert(id.clone(), HostReachability::Online);
                self.config.hosts.push(host);
                if self.settings_sub_page == SettingsSubPage::AddHost {
                    self.settings_sub_page = SettingsSubPage::HostDetail { host_index };
                    self.focus = FocusRegion::Settings {
                        category: SettingsCategory::Streaming,
                        pane: SettingsPane::Content { index: 0 },
                    };
                    self.pending_commands.push(AppCommand::StopHostDiscovery);
                }
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands.push(AppCommand::SyncConfig);
                id
            }
        };

        self.rebuild_tiles();
        self.start_pairing_host(&host_id);
    }

    fn apply_host_apps_loaded(
        &mut self,
        host_id: String,
        apps: Result<Vec<String>, AppsLoadError>,
    ) {
        let host_name = self
            .config
            .hosts
            .iter()
            .find(|h| h.id == host_id)
            .map_or_else(|| host_id.clone(), |h| h.name.clone());
        match apps {
            Ok(list) => {
                self.unpaired_hosts.remove(&host_id);
                let count = list.len();
                self.host_apps.insert(host_id, list);
                self.status_banner = Some(if count == 0 {
                    format!("No apps returned from {host_name} (check pairing)")
                } else {
                    format!("Loaded {count} app(s) from {host_name}")
                });
                self.rebuild_tiles();
            }
            Err(AppsLoadError::Unpaired(_)) => {
                self.host_apps.remove(&host_id);
                self.unpaired_hosts.insert(host_id);
                self.status_banner = Some(format!(
                    "{host_name} is not paired — select Pair PC to pair"
                ));
                self.rebuild_tiles();
            }
            Err(AppsLoadError::Failed(err)) => {
                self.unpaired_hosts.remove(&host_id);
                self.status_banner = Some(format!("Moonlight list failed: {err}"));
                self.rebuild_tiles();
            }
        }
    }

    /// Applies an asynchronous [`AddonEvent`] from the background addon manager.
    pub fn apply_addon_event(&mut self, event: AddonEvent) {
        match event {
            AddonEvent::CatalogLoaded(addons) => {
                self.installed_addons = addons;
                self.rebuild_tiles();
                self.clamp_settings_and_addons_focus();
            }
            AddonEvent::Progress(msg) => {
                self.addon_progress = Some(msg.clone());
                self.status_banner = Some(msg);
            }
            AddonEvent::InstallFinished(result) => {
                self.addon_progress = None;
                match result {
                    Ok(addon) => {
                        let name = addon.manifest.name.clone();
                        self.installed_addons
                            .retain(|existing| existing.manifest.id != addon.manifest.id);
                        self.installed_addons.push(addon);
                        self.installed_addons
                            .sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
                        self.status_banner = Some(format!("Installed addon '{name}'"));
                        self.rebuild_tiles();
                        self.clamp_settings_and_addons_focus();
                    }
                    Err(err) => {
                        self.status_banner = Some(format!("Addon install failed: {err}"));
                    }
                }
            }
            AddonEvent::UpdateFinished {
                addon_id,
                name,
                result,
            } => {
                self.addon_progress = None;
                match result {
                    Ok(updated) => {
                        let ver = updated.manifest.version.clone();
                        if let Some(slot) = self
                            .installed_addons
                            .iter_mut()
                            .find(|a| a.manifest.id == addon_id)
                        {
                            *slot = updated;
                        }
                        self.status_banner = Some(format!("Updated '{name}' (v{ver})"));
                        self.rebuild_tiles();
                        self.clamp_settings_and_addons_focus();
                    }
                    Err(err) => {
                        self.status_banner = Some(format!("Update '{name}' failed: {err}"));
                    }
                }
            }
            AddonEvent::UninstallFinished {
                addon_id,
                name,
                result,
            } => {
                self.pending_confirm = None;
                match result {
                    Ok(()) => {
                        self.installed_addons.retain(|a| a.manifest.id != addon_id);
                        self.addons_page = AddonsPage::Root;
                        if matches!(self.settings_sub_page, SettingsSubPage::AddonDetail { .. }) {
                            self.settings_sub_page = SettingsSubPage::None;
                            self.focus = FocusRegion::Settings {
                                category: SettingsCategory::Addons,
                                pane: SettingsPane::Content { index: 0 },
                            };
                        }
                        self.status_banner = Some(format!("Uninstalled addon '{name}'"));
                        self.rebuild_tiles();
                        self.clamp_settings_and_addons_focus();
                    }
                    Err(err) => {
                        self.status_banner = Some(format!("Uninstall '{name}' failed: {err}"));
                    }
                }
            }
            AddonEvent::LaunchFinished { name, error } => {
                self.status_banner = Some(match error {
                    Some(err) => format!("Addon '{name}' error: {err}"),
                    None => format!("Addon '{name}' exited"),
                });
            }
        }
    }

    /// Routes a [`NavAction`] to the Controller Tester, OSK, update/confirm/pairing modals,
    /// strict global shortcuts (`Menu` = Settings, `ToggleAddons` = Addons), or focused region.
    pub fn handle_action(&mut self, action: NavAction) {
        if self.handle_overlay_modal_action(action) {
            return;
        }

        // Strict non-duplicated global shortcuts:
        // Options/Menu/F1/O -> ONLY Settings; Share/Create/View/F2 -> ONLY Addons.
        // Bumpers (L1/R1 / LB/RB) NEVER open Settings or Addons from the Library.
        match action {
            NavAction::Menu => {
                self.toggle_settings();
                return;
            }
            NavAction::ToggleAddons => {
                self.toggle_addons();
                return;
            }
            _ => {}
        }

        match self.focus {
            FocusRegion::TopBar(button) => self.handle_top_bar_action(button, action),
            FocusRegion::Library { index } => self.handle_library_action(index, action),
            FocusRegion::Settings { category, pane } => {
                self.handle_settings_action(category, pane, action);
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "flat priority dispatch over active overlay modals (tester, update, OSK, stream warning, dropdown, confirm, remap, pairing)"
    )]
    fn handle_overlay_modal_action(&mut self, action: NavAction) -> bool {
        if let Some(tester) = self.controller_tester.as_mut() {
            match action {
                NavAction::Back => self.controller_tester = None,
                NavAction::Left => tester.preview_model = tester.preview_model.prev(),
                NavAction::Right => tester.preview_model = tester.preview_model.next(),
                _ => {}
            }
            return true;
        }

        if let Some(modal) = self.update_modal.as_mut() {
            if modal.progress.is_some() {
                return true;
            }
            match action {
                NavAction::Left | NavAction::Right => modal.update_focused = !modal.update_focused,
                NavAction::Back => self.dismiss_update_modal(),
                NavAction::Confirm => {
                    if modal.update_focused {
                        self.start_modal_update();
                    } else {
                        self.dismiss_update_modal();
                    }
                }
                _ => {}
            }
            return true;
        }

        if let Some(osk) = self.osk.as_mut() {
            match osk.handle_action(action) {
                OskOutcome::Continue => {}
                OskOutcome::Submitted { target, text } => {
                    self.apply_osk_submission(target, text);
                    self.osk = None;
                }
                OskOutcome::Cancelled => self.cancel_osk(),
            }
            return true;
        }

        if let Some(modal) = self.stream_warning_modal.as_mut() {
            let count = modal.button_count();
            match action {
                NavAction::Left => {
                    modal.focused_button = modal.focused_button.saturating_sub(1);
                }
                NavAction::Right => {
                    modal.focused_button = (modal.focused_button + 1).min(count.saturating_sub(1));
                }
                NavAction::Back => self.dismiss_stream_warning_modal(),
                NavAction::Confirm => match modal.focused_button {
                    0 => self.dismiss_stream_warning_modal(),
                    1 => self.stream_warning_launch_anyway(),
                    _ => self.stream_warning_match_fps_and_launch(),
                },
                _ => {}
            }
            return true;
        }

        if let Some(modal) = self.dropdown_modal.as_mut() {
            let len = modal.options.len();
            match action {
                NavAction::Up if len > 0 => {
                    modal.selected_index = modal.selected_index.saturating_sub(1);
                }
                NavAction::Down if len > 0 => {
                    modal.selected_index = (modal.selected_index + 1).min(len - 1);
                }
                NavAction::Back => {
                    self.dropdown_modal = None;
                    self.topbar_gamepad_target = None;
                }
                NavAction::Confirm => {
                    let chosen = modal.selected_index;
                    self.select_dropdown_option(chosen);
                }
                _ => {}
            }
            return true;
        }

        if let Some(PendingConfirm::Modal {
            confirm_focused, ..
        }) = self.pending_confirm.as_mut()
        {
            match action {
                NavAction::Left | NavAction::Right => *confirm_focused = !*confirm_focused,
                NavAction::Back => self.pending_confirm = None,
                NavAction::Confirm => {
                    if let Some(PendingConfirm::Modal {
                        action: confirmed,
                        confirm_focused: should_execute,
                    }) = self.pending_confirm.take()
                        && should_execute
                    {
                        self.execute_confirmed_action(confirmed);
                    }
                }
                _ => {}
            }
            return true;
        }

        if self.remap_capture.is_some() {
            if action == NavAction::Back {
                self.remap_capture = None;
                self.status_banner = Some("Button remap cancelled".to_owned());
            }
            return true;
        }

        if self.pairing_modal.is_some() {
            if matches!(action, NavAction::Back | NavAction::Confirm) {
                self.cancel_pairing();
            }
            return true;
        }

        false
    }

    /// Returns `true` when focus is on the top-level Home app launcher grid with no modal,
    /// OSK, or tester open (used so pressing `Esc` on a keyboard opens Settings from Home while
    /// still acting as Back/Cancel inside Moonlight sub-menus, Settings, Addons, and modals).
    #[must_use]
    pub const fn is_at_library_root(&self) -> bool {
        matches!(self.focus, FocusRegion::Library { .. })
            && matches!(self.library_view, LibraryView::Home)
            && self.osk.is_none()
            && self.pairing_modal.is_none()
            && self.controller_tester.is_none()
            && self.update_modal.is_none()
            && self.stream_warning_modal.is_none()
            && self.dropdown_modal.is_none()
            && self.pending_confirm.is_none()
            && self.remap_capture.is_none()
    }

    /// Cancels the active On-Screen Keyboard and clears any pending Wi-Fi SSID state.
    pub fn cancel_osk(&mut self) {
        self.osk = None;
        self.system_ui.pending_wifi_ssid = None;
        self.system_ui.pending_controller_mac = None;
        self.clamp_settings_and_addons_focus();
    }

    /// Activates a specific [`OskKey`] (shared by controller `Confirm` and mouse clicks).
    pub fn activate_osk_key(&mut self, key: OskKey) {
        let Some(osk) = self.osk.as_mut() else {
            return;
        };

        match osk.activate_key(key) {
            OskOutcome::Continue => {}
            OskOutcome::Submitted { target, text } => {
                self.apply_osk_submission(target, text);
                self.osk = None;
            }
            OskOutcome::Cancelled => {
                self.cancel_osk();
            }
        }
    }

    /// Opens a centered high-impact confirmation modal with Cancel focused by default.
    pub fn open_confirm_modal(&mut self, action: ConfirmAction) {
        self.pending_confirm = Some(PendingConfirm::Modal {
            action,
            confirm_focused: false,
        });
    }

    /// Dismisses any active inline or modal confirmation prompt.
    pub fn dismiss_confirm(&mut self) {
        self.pending_confirm = None;
        self.clamp_settings_and_addons_focus();
    }

    /// Executes a confirmed destructive [`ConfirmAction`].
    #[expect(
        clippy::too_many_lines,
        reason = "flat dispatch over all confirmed destructive ConfirmAction variants"
    )]
    pub fn execute_confirmed_action(&mut self, action: ConfirmAction) {
        self.pending_confirm = None;
        match action {
            ConfirmAction::PowerOff => {
                self.pending_commands
                    .push(AppCommand::ExecutePowerAction(PowerAction::PowerOff));
            }
            ConfirmAction::Reboot => {
                self.pending_commands
                    .push(AppCommand::ExecutePowerAction(PowerAction::Reboot));
            }
            ConfirmAction::Suspend => {
                self.pending_commands
                    .push(AppCommand::ExecutePowerAction(PowerAction::Suspend));
            }
            ConfirmAction::ShutdownHost { host_id, host_name } => {
                self.status_banner = Some(format!("Sending shutdown command to {host_name}..."));
                self.pending_commands
                    .push(AppCommand::ShutdownHost { host_id });
            }
            ConfirmAction::QuitHostApp {
                host_id, host_name, ..
            } => {
                self.status_banner = Some(format!("Ending running task on {host_name}..."));
                self.pending_commands
                    .push(AppCommand::QuitHostApp { host_id });
            }
            ConfirmAction::RemoveHost { host_index, .. } => {
                if host_index < self.config.hosts.len() {
                    let removed = self.config.hosts.remove(host_index);
                    self.host_status.remove(&removed.id);
                    self.host_sessions.remove(&removed.id);
                    self.host_apps.remove(&removed.id);
                    self.unpaired_hosts.remove(&removed.id);
                    self.status_banner = Some(format!("Removed host {}", removed.name));
                    self.settings_sub_page = SettingsSubPage::None;
                    self.focus = FocusRegion::Settings {
                        category: SettingsCategory::Streaming,
                        pane: SettingsPane::Content { index: 0 },
                    };
                    self.rebuild_tiles();
                    self.clamp_settings_and_addons_focus();
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::SyncConfig);
                }
            }
            ConfirmAction::ForgetWifi { ssid } => {
                self.status_banner = Some(format!("Forgetting '{ssid}'..."));
                self.pending_commands.push(AppCommand::ForgetWifi { ssid });
            }
            ConfirmAction::DisconnectWifi => {
                self.pending_commands.push(AppCommand::DisconnectWifi);
            }
            ConfirmAction::DisableWifi => {
                self.system_ui.wifi_networks_expanded = false;
                self.system_ui.wifi_scanning = false;
                self.clamp_settings_and_addons_focus();
                self.status_banner = Some("Turning Wi-Fi off...".to_owned());
                self.pending_commands.push(AppCommand::SetWifiPower(false));
            }
            ConfirmAction::UninstallAddon {
                addon_id,
                addon_name,
            } => {
                self.status_banner = Some(format!("Uninstalling {addon_name}..."));
                self.pending_commands
                    .push(AppCommand::UninstallAddon { addon_id });
            }
            ConfirmAction::ResetControllerDefaults => {
                self.config.controller.reset_to_defaults();
                self.status_banner =
                    Some("Global controller settings reset to defaults".to_owned());
                self.pending_commands.push(AppCommand::SaveConfig);
            }
            ConfirmAction::ResetControllerProfileMappings {
                profile_key,
                display_name,
            } => {
                self.config
                    .controller
                    .reset_controller_mappings(&profile_key);
                self.status_banner = Some(format!(
                    "Restored '{display_name}' to Global Default mappings"
                ));
                self.pending_commands.push(AppCommand::SaveConfig);
            }
            ConfirmAction::ResetMoonlightDefaults => {
                self.reset_moonlight_defaults();
            }
            ConfirmAction::DisconnectBluetooth { mac, name } => {
                self.status_banner = Some(format!("Disconnecting {name}..."));
                self.pending_commands
                    .push(AppCommand::DisconnectBluetooth { mac });
            }
            ConfirmAction::RemoveBluetooth { mac, name } => {
                self.status_banner = Some(format!("Forgetting Bluetooth device '{name}'..."));
                self.pending_commands
                    .push(AppCommand::RemoveBluetooth { mac });
            }
            ConfirmAction::DisableBluetooth => {
                self.stop_bt_scan_if_active();
                self.system_ui.bluetooth_devices_expanded = false;
                self.clamp_settings_and_addons_focus();
                self.status_banner = Some("Turning Bluetooth off...".to_owned());
                self.pending_commands
                    .push(AppCommand::SetBluetoothPower(false));
                self.pending_commands
                    .push(AppCommand::UpdateBluetoothContext);
            }
            ConfirmAction::ResetWirePlumberState => {
                self.system_ui.audio_recovery_busy = true;
                self.status_banner =
                    Some("Backing up WirePlumber state and restarting audio...".to_owned());
                self.pending_commands
                    .push(AppCommand::ResetWirePlumberState);
            }
        }
    }

    /// Starts `moonlight pair` for `host_id` and opens the pairing PIN modal.
    pub fn start_pairing_host(&mut self, host_id: &str) {
        let Some(host) = self.config.hosts.iter().find(|h| h.id == host_id) else {
            return;
        };
        self.pending_confirm = None;
        self.pairing_modal = Some(PairingModal {
            host_id: host.id.clone(),
            host_name: host.name.clone(),
            pin: None,
            status_message: "Starting Moonlight pairing...".to_owned(),
        });
        self.pending_commands.push(AppCommand::StartPair {
            host_id: host.id.clone(),
        });
    }

    /// Opens (or toggles closed) the Power category directly from the top bar.
    pub fn open_power_menu(&mut self) {
        if matches!(
            self.focus,
            FocusRegion::Settings {
                category: SettingsCategory::Power,
                ..
            }
        ) && self.power_origin == PowerOrigin::TopBar
        {
            self.return_to_library();
            return;
        }
        if let FocusRegion::Library { index } = self.focus {
            self.last_library_index = index;
        }
        self.stop_bt_scan_if_active();
        self.clear_remap_capture_if_active();
        self.pending_confirm = None;
        self.settings_sub_page = SettingsSubPage::None;
        self.power_origin = PowerOrigin::TopBar;
        self.focus = FocusRegion::Settings {
            category: SettingsCategory::Power,
            pane: SettingsPane::Content { index: 0 },
        };
        self.pending_commands
            .push(AppCommand::UpdateBluetoothContext);
    }

    /// Opens the fullscreen Settings view on `category`, refreshing category data as needed.
    pub fn open_settings_category(&mut self, category: SettingsCategory, pane: SettingsPane) {
        if let FocusRegion::Library { index } = self.focus {
            self.last_library_index = index;
        }
        let was_bt = self.is_bluetooth_manual_ui_active();
        if was_bt && category != SettingsCategory::ControllersAndBluetooth {
            self.stop_bt_scan_if_active();
        }
        if self.settings_sub_page == SettingsSubPage::AddHost {
            self.pending_commands.push(AppCommand::StopHostDiscovery);
        }
        self.clear_remap_capture_if_active();
        self.remap_profile_id = None;
        self.remap_from_controller_detail = false;
        self.settings_sub_page = SettingsSubPage::None;
        self.addons_page = AddonsPage::Root;
        self.power_origin = PowerOrigin::Settings;
        self.pending_confirm = None;
        self.focus = FocusRegion::Settings { category, pane };
        self.clamp_settings_and_addons_focus();
        self.request_category_refresh(category);
        if was_bt || category == SettingsCategory::ControllersAndBluetooth {
            self.pending_commands
                .push(AppCommand::UpdateBluetoothContext);
        }
    }

    /// Opens or closes the fullscreen Settings view.
    pub fn toggle_settings(&mut self) {
        if matches!(self.focus, FocusRegion::Settings { .. }) {
            self.return_to_library();
        } else {
            self.open_settings_category(SettingsCategory::Streaming, SettingsPane::Categories);
        }
    }

    /// Opens `Settings -> Addons` directly at its root page.
    pub fn open_addons(&mut self) {
        self.open_settings_category(SettingsCategory::Addons, SettingsPane::Content { index: 0 });
    }

    /// Opens or closes `Settings -> Addons`.
    pub fn toggle_addons(&mut self) {
        if matches!(
            self.focus,
            FocusRegion::Settings {
                category: SettingsCategory::Addons,
                ..
            }
        ) {
            self.return_to_library();
        } else {
            self.open_addons();
        }
    }

    fn request_category_refresh(&mut self, category: SettingsCategory) {
        match category {
            SettingsCategory::DisplayAndAudio => {
                self.pending_commands.push(AppCommand::RefreshAudio);
                self.pending_commands.push(AppCommand::RefreshDisplay);
            }
            SettingsCategory::Network => {
                self.pending_commands
                    .push(AppCommand::RefreshWifi { rescan: false });
                self.pending_commands
                    .push(AppCommand::RefreshDeviceNetworkInfo);
            }
            SettingsCategory::ControllersAndBluetooth => {
                self.pending_commands.push(AppCommand::RefreshBluetooth);
            }
            SettingsCategory::System => {
                self.pending_commands.push(AppCommand::RefreshSshStatus);
                self.pending_commands
                    .push(AppCommand::RefreshDeviceNetworkInfo);
            }
            SettingsCategory::Streaming | SettingsCategory::Addons | SettingsCategory::Power => {}
        }
    }

    /// Returns the remaining duration of an active timed `On Display Wake` pairing window,
    /// or `None` when a controller is connected, manual Bluetooth UI is open, or the window expired.
    #[must_use]
    pub fn bluetooth_pairing_window_remaining(&self, now: Instant) -> Option<Duration> {
        if self.status.connected_gamepads > 0 || self.is_bluetooth_manual_ui_active() {
            return None;
        }
        let until = self.system_ui.bluetooth_pairing_window_until?;
        until.checked_duration_since(now).filter(|d| !d.is_zero())
    }

    /// Returns the ordered list of connected controllers to display as selectable chips in the
    /// home screen top status bar.
    #[must_use]
    pub fn top_bar_controllers(&self) -> Vec<TopBarControllerEntry> {
        let mut entries: Vec<TopBarControllerEntry> = Vec::new();
        let mut seen_keys: Vec<String> = Vec::new();

        for hw in &self.system_ui.controllers_hw {
            let profile_key = hw.mac.clone().unwrap_or_else(|| hw.id.clone());
            let norm = profile_key.trim().to_ascii_uppercase();
            if norm.is_empty() || seen_keys.contains(&norm) {
                continue;
            }
            seen_keys.push(norm);
            let display_name = self
                .config
                .controller
                .display_name(Some(&profile_key), &hw.name)
                .to_owned();
            let bt_mac = hw
                .mac
                .clone()
                .or_else(|| self.find_connected_bt_mac_for_controller(&profile_key, &hw.name));
            entries.push(TopBarControllerEntry {
                profile_key,
                bt_mac,
                display_name,
                player_slot: hw.player_slot,
                battery_percent: hw.battery_percent,
                charging: hw.charging,
                color_rgb: hw.current_color_rgb,
            });
        }

        if let ToolResult::Available(snap) = &self.system_ui.bluetooth {
            for dev in snap
                .devices
                .iter()
                .filter(|d| d.connected && d.is_controller)
            {
                let norm = dev.mac.trim().to_ascii_uppercase();
                if norm.is_empty() || seen_keys.contains(&norm) {
                    continue;
                }
                seen_keys.push(norm);
                let slot = entries.len();
                let display_name = self
                    .config
                    .controller
                    .display_name(Some(&dev.mac), &dev.name)
                    .to_owned();
                entries.push(TopBarControllerEntry {
                    profile_key: dev.mac.clone(),
                    bt_mac: Some(dev.mac.clone()),
                    display_name,
                    player_slot: slot,
                    battery_percent: dev.battery_percent,
                    charging: false,
                    color_rgb: None,
                });
            }
        }

        if entries.is_empty() && self.status.connected_gamepads > 0 {
            let (profile_key, raw_name) = self.active_gamepad.as_ref().map_or_else(
                || ("gamepad-1".to_owned(), "Controller".to_owned()),
                |gp| {
                    (
                        gp.profile_key
                            .clone()
                            .unwrap_or_else(|| "gamepad-1".to_owned()),
                        gp.name.clone(),
                    )
                },
            );
            let bt_mac = crate::system::controller_hw::normalize_mac(&profile_key)
                .or_else(|| self.find_connected_bt_mac_for_controller(&profile_key, &raw_name));
            let display_name = self
                .config
                .controller
                .display_name(Some(&profile_key), &raw_name)
                .to_owned();
            entries.push(TopBarControllerEntry {
                profile_key,
                bt_mac,
                display_name,
                player_slot: 0,
                battery_percent: None,
                charging: false,
                color_rgb: None,
            });
        }

        entries
    }

    fn find_connected_bt_mac_for_controller(
        &self,
        profile_key: &str,
        name: &str,
    ) -> Option<String> {
        let ToolResult::Available(snap) = &self.system_ui.bluetooth else {
            return None;
        };
        if let Some(dev) = snap
            .devices
            .iter()
            .find(|d| d.connected && d.mac.eq_ignore_ascii_case(profile_key))
        {
            return Some(dev.mac.clone());
        }
        let lower = name.to_ascii_lowercase();
        snap.devices
            .iter()
            .find(|d| {
                d.connected
                    && d.is_controller
                    && (d.name.eq_ignore_ascii_case(name)
                        || d.name.to_ascii_lowercase().contains(&lower)
                        || lower.contains(&d.name.to_ascii_lowercase()))
            })
            .map(|d| d.mac.clone())
    }

    /// Opens the quick-action menu (`Settings` / `Disconnect`) for the top-bar gamepad at `index`.
    pub fn open_topbar_gamepad_menu(&mut self, index: usize) {
        let controllers = self.top_bar_controllers();
        let Some(entry) = controllers.get(index).cloned() else {
            return;
        };
        self.pending_confirm = None;
        let disconnect_sub = if entry.bt_mac.is_some() {
            "Disconnect this Bluetooth controller".to_owned()
        } else {
            "Bluetooth disconnect unavailable (wired controller)".to_owned()
        };
        let title = format!("{} (P{})", entry.display_name, entry.player_slot + 1);
        self.topbar_gamepad_target = Some(entry);
        self.dropdown_modal = Some(DropdownModalState {
            kind: DropdownKind::GamepadActions,
            title,
            options: vec![
                DropdownOption {
                    label: "Settings".to_owned(),
                    subtitle: Some(
                        "Open controller name, lightbar color & button mappings".to_owned(),
                    ),
                    value: "settings".to_owned(),
                    active: false,
                },
                DropdownOption {
                    label: "Disconnect".to_owned(),
                    subtitle: Some(disconnect_sub),
                    value: "disconnect".to_owned(),
                    active: false,
                },
            ],
            selected_index: 0,
        });
    }

    /// Clamps Settings, Addons, and Library focus after async list updates or modal dismissals
    /// so focus never lands on an invalid or out-of-bounds item.
    pub fn clamp_settings_and_addons_focus(&mut self) {
        if let SettingsSubPage::HostDetail { host_index } = self.settings_sub_page
            && host_index >= self.config.hosts.len()
        {
            self.settings_sub_page = SettingsSubPage::None;
            self.pending_confirm = None;
            if matches!(self.focus, FocusRegion::Settings { .. }) {
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::Streaming,
                    pane: SettingsPane::Content { index: 0 },
                };
            }
        }

        if self.settings_sub_page == SettingsSubPage::ControllerDetail
            && self.controller_detail_id.is_none()
        {
            self.settings_sub_page = SettingsSubPage::None;
            self.pending_confirm = None;
            if matches!(self.focus, FocusRegion::Settings { .. }) {
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::ControllersAndBluetooth,
                    pane: SettingsPane::Content { index: 0 },
                };
            }
        }

        if let SettingsSubPage::AddonDetail { addon_index } = self.settings_sub_page
            && addon_index >= self.installed_addons.len()
        {
            self.settings_sub_page = SettingsSubPage::None;
            self.addons_page = AddonsPage::Root;
            self.pending_confirm = None;
            if matches!(self.focus, FocusRegion::Settings { .. }) {
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::Addons,
                    pane: SettingsPane::Content { index: 0 },
                };
            }
        }

        match self.focus {
            FocusRegion::Library { index } => {
                let clamped = index.min(self.tiles.len().saturating_sub(1));
                if clamped != index {
                    self.focus = FocusRegion::Library { index: clamped };
                    self.last_library_index = clamped;
                }
            }
            FocusRegion::Settings {
                category,
                pane: SettingsPane::Content { index },
            } => {
                let count = self.settings_content_item_count(category);
                let clamped = index.min(count.saturating_sub(1));
                if clamped != index {
                    self.pending_confirm = None;
                    self.focus = FocusRegion::Settings {
                        category,
                        pane: SettingsPane::Content { index: clamped },
                    };
                }
            }
            FocusRegion::TopBar(btn) => {
                let clamped = btn.clamp(self.top_bar_controllers().len());
                if clamped != btn {
                    self.focus = FocusRegion::TopBar(clamped);
                }
            }
            FocusRegion::Settings {
                pane: SettingsPane::Categories,
                ..
            } => {}
        }
    }

    /// Cancels an active pairing session and closes the pairing modal.
    pub fn cancel_pairing(&mut self) {
        if let Some(modal) = self.pairing_modal.take() {
            self.status_banner = Some(format!("Cancelled pairing with {}", modal.host_name));
            self.pending_commands.push(AppCommand::CancelPair);
            self.clamp_settings_and_addons_focus();
        }
    }

    /// Opens the Moonlight streaming PC picker (`Home -> Moonlight`).
    pub fn open_moonlight_hosts(&mut self) {
        if let FocusRegion::Library { index } = self.focus
            && self.library_view == LibraryView::Home
        {
            self.last_home_index = index;
        }
        self.library_view = LibraryView::MoonlightHosts;
        self.rebuild_tiles();
        let target = self
            .last_hosts_index
            .min(self.tiles.len().saturating_sub(1));
        self.last_library_index = target;
        self.focus = FocusRegion::Library { index: target };
        if self.config.hosts.is_empty() {
            self.pending_commands.push(AppCommand::StartHostDiscovery);
        }
    }

    /// Opens the installed Moonlight apps list for `host_id` (`Home -> Moonlight -> PC`).
    pub fn open_moonlight_host_apps(&mut self, host_id: String) {
        if let FocusRegion::Library { index } = self.focus
            && self.library_view == LibraryView::MoonlightHosts
        {
            self.last_hosts_index = index;
        }
        let needs_refresh = self.host_status.get(&host_id).copied()
            == Some(HostReachability::Online)
            && !self.unpaired_hosts.contains(&host_id)
            && self.host_apps.get(&host_id).is_none_or(Vec::is_empty);

        self.library_view = LibraryView::MoonlightHostApps {
            host_id: host_id.clone(),
        };
        self.rebuild_tiles();
        self.last_library_index = 0;
        self.focus = FocusRegion::Library { index: 0 };

        if needs_refresh {
            self.pending_commands
                .push(AppCommand::RefreshHostApps { host_id });
        }
    }

    /// Navigates back one level within the Library (`PC Apps -> Moonlight PCs -> Home`), or
    /// dismisses any active status banner when already at `Home`.
    pub fn library_back(&mut self) {
        match &self.library_view {
            LibraryView::Home => {
                self.status_banner = None;
            }
            LibraryView::MoonlightHosts => {
                self.library_view = LibraryView::Home;
                self.rebuild_tiles();
                let target = self.last_home_index.min(self.tiles.len().saturating_sub(1));
                self.last_library_index = target;
                self.focus = FocusRegion::Library { index: target };
            }
            LibraryView::MoonlightHostApps { host_id } => {
                let host_idx = self
                    .config
                    .hosts
                    .iter()
                    .position(|h| h.id == *host_id)
                    .unwrap_or(self.last_hosts_index);
                self.library_view = LibraryView::MoonlightHosts;
                self.rebuild_tiles();
                let target = host_idx.min(self.tiles.len().saturating_sub(1));
                self.last_hosts_index = target;
                self.last_library_index = target;
                self.focus = FocusRegion::Library { index: target };
            }
        }
    }

    /// Closes the pre-stream warning modal without launching Moonlight.
    pub fn dismiss_stream_warning_modal(&mut self) {
        self.stream_warning_modal = None;
    }

    /// Bypasses the pre-stream warning modal and launches Moonlight immediately.
    pub fn stream_warning_launch_anyway(&mut self) {
        if let Some(modal) = self.stream_warning_modal.take() {
            self.dispatch_moonlight_launch(modal.host_id, modal.app_name);
        }
    }

    /// Applies the suggested FPS match (`FrameRate::MatchDisplay`), persists config, syncs
    /// `Moonlight.conf`, and launches Moonlight immediately.
    pub fn stream_warning_match_fps_and_launch(&mut self) {
        if let Some(modal) = self.stream_warning_modal.take() {
            if let Some(fps) = modal.report.suggested_match_fps {
                self.config.stream.fps = fps;
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands.push(AppCommand::SyncMoonlightConf);
            }
            self.dispatch_moonlight_launch(modal.host_id, modal.app_name);
        }
    }

    /// Runs the instant in-memory Layer 1 pre-launch check (client display Hz vs. target FPS
    /// plus session-cached VA-API hardware decode) with zero network probes and zero launch lag.
    #[must_use]
    pub fn evaluate_quick_pre_stream_check(&self, host_id: &str) -> PreStreamFlightReport {
        let settings = self
            .config
            .hosts
            .iter()
            .find(|h| h.id == host_id)
            .map_or(self.config.stream, |h| {
                h.effective_stream_settings(&self.config.stream)
            });
        let display_mode = self.active_display_mode();
        let display_hz = self.active_display_refresh_hz();
        let (_, _, target_fps) = settings.resolve_video_mode(display_mode);

        let mut findings = Vec::with_capacity(2);
        let suggested_match_fps = if let Some(hz) = display_hz {
            let (finding, fix) = evaluate_refresh_rate_match(hz, target_fps);
            findings.push(finding);
            fix
        } else {
            None
        };

        if let Some(caps) = self.system_ui.vaapi_caps.as_ref() {
            findings.push(evaluate_hardware_decode(
                Some(caps),
                settings.video_codec,
                settings.video_decoder,
            ));
        }

        PreStreamFlightReport {
            target_fps,
            display_hz,
            codec: settings.video_codec,
            findings,
            suggested_match_fps,
            lan_probe: None,
        }
    }

    fn dispatch_moonlight_launch(&mut self, host_id: String, app_name: String) {
        let already_running = self
            .host_sessions
            .get(&host_id)
            .is_some_and(ActiveHostSession::is_active);
        let verb = if already_running {
            "Resuming"
        } else {
            "Launching"
        };
        let entry = self.host_sessions.entry(host_id.clone()).or_default();
        entry.is_busy = true;
        entry.last_launched_app = Some(app_name.clone());
        self.status_banner = Some(format!("{verb} {app_name} via Moonlight..."));
        self.rebuild_tiles();
        self.pending_commands
            .push(AppCommand::LaunchStream { host_id, app_name });
    }

    /// Activates the tile at `index`.
    pub fn activate_tile(&mut self, index: usize) {
        let Some(tile) = self.tiles.get(index).cloned() else {
            return;
        };
        self.last_library_index = index;
        self.focus = FocusRegion::Library { index };

        match tile.action {
            TileAction::OpenMoonlightHosts => {
                self.open_moonlight_hosts();
            }
            TileAction::OpenMoonlightHost { host_id } => {
                self.open_moonlight_host_apps(host_id);
            }
            TileAction::LaunchMoonlightApp { host_id, app_name } => {
                if self.config.stream_health.pre_stream_checks {
                    let report = self.evaluate_quick_pre_stream_check(&host_id);
                    if self.config.stream_health.warnings_enabled() && report.has_critical() {
                        self.system_ui.last_flight_check = Some(report.clone());
                        self.stream_warning_modal =
                            Some(StreamWarningModalState::new(host_id, app_name, report));
                        return;
                    }
                    if !report.findings.is_empty() {
                        self.system_ui.last_flight_check = Some(report);
                    }
                }
                self.dispatch_moonlight_launch(host_id, app_name);
            }
            TileAction::QuitMoonlightApp {
                host_id,
                host_name,
                app_name,
            } => {
                self.open_confirm_modal(ConfirmAction::QuitHostApp {
                    host_id,
                    host_name,
                    app_name,
                });
            }
            TileAction::WakeHost { host_id } => {
                self.trigger_wake_host(&host_id);
            }
            TileAction::RefreshHost { host_id } => {
                self.status_banner = Some(format!("Refreshing apps for {}...", tile.title));
                self.pending_commands
                    .push(AppCommand::RefreshHostApps { host_id });
            }
            TileAction::PairHost { host_id } => {
                self.start_pairing_host(&host_id);
            }
            TileAction::OpenHostSettings => {
                self.open_settings_category(
                    SettingsCategory::Streaming,
                    SettingsPane::Content { index: 0 },
                );
            }
            TileAction::AddAndPairDiscovered { address } => {
                self.add_and_pair_discovered_host(&address);
            }
            TileAction::OpenAddHost => {
                self.open_add_host_screen();
            }
            TileAction::RefreshNearbyHosts => {
                self.status_banner = Some("Scanning local network for streaming PCs...".to_owned());
                self.pending_commands.push(AppCommand::StartHostDiscovery);
            }
            TileAction::LaunchAddon { addon_id } => {
                self.status_banner = Some(format!("Launching {}...", tile.title));
                self.pending_commands
                    .push(AppCommand::LaunchAddon { addon_id });
            }
        }
    }

    /// Opens the On-Screen Keyboard for the given [`OskTarget`].
    pub fn open_osk(&mut self, target: OskTarget) {
        self.pending_confirm = None;
        let (title, initial, visibility) = match target {
            OskTarget::DemoInput => (
                "Test On-Screen Keyboard",
                self.demo_input_text.as_str(),
                InputVisibility::Plain,
            ),
            OskTarget::AddonRepoUrl => (
                "GitHub Addon Repository (user/repo or URL)",
                self.addon_repo_url.as_str(),
                InputVisibility::Plain,
            ),
            OskTarget::MoonlightBinary => (
                "Moonlight Binary Path",
                self.config.moonlight_bin.as_str(),
                InputVisibility::Plain,
            ),
            OskTarget::CustomResolution => {
                let initial = format!(
                    "{}x{}",
                    self.config.stream.custom_width, self.config.stream.custom_height
                );
                self.osk = Some(OskState::new(
                    target,
                    "Custom Stream Resolution (WxH)",
                    &initial,
                    InputVisibility::Plain,
                ));
                return;
            }
            OskTarget::NewHostAddress => ("New Host IP or Hostname", "", InputVisibility::Plain),
            OskTarget::HostName(idx) => (
                "Host Display Name",
                self.config.hosts.get(idx).map_or("", |h| h.name.as_str()),
                InputVisibility::Plain,
            ),
            OskTarget::HostAddress(idx) => (
                "Host IP or Hostname",
                self.config
                    .hosts
                    .get(idx)
                    .map_or("", |h| h.address.as_str()),
                InputVisibility::Plain,
            ),
            OskTarget::HostMac(idx) => (
                "Host MAC Address (AA:BB:CC:DD:EE:FF)",
                self.config
                    .hosts
                    .get(idx)
                    .and_then(|h| h.mac_address.as_deref())
                    .unwrap_or(""),
                InputVisibility::Plain,
            ),
            OskTarget::HostShutdownCommand(idx) => (
                "Remote Shutdown Command (e.g. ssh user@host \"shutdown /s /t 0\")",
                self.config
                    .hosts
                    .get(idx)
                    .and_then(|h| h.shutdown_command.as_deref())
                    .unwrap_or(""),
                InputVisibility::Plain,
            ),
            OskTarget::WifiPassword => ("Wi-Fi Password", "", InputVisibility::Masked),
            OskTarget::ControllerName => {
                let current = self
                    .system_ui
                    .pending_controller_mac
                    .as_deref()
                    .and_then(|mac| self.config.controller.profile(mac))
                    .and_then(|p| p.custom_name.as_deref())
                    .unwrap_or("");
                self.osk = Some(OskState::new(
                    target,
                    "Controller Name (leave empty to reset)",
                    current,
                    InputVisibility::Plain,
                ));
                return;
            }
        };
        self.osk = Some(OskState::new(target, title, initial, visibility));
    }

    /// Returns focus to the last active Library menu and focused tile when leaving Settings,
    /// Addons, or the Top Bar.
    pub fn return_to_library(&mut self) {
        let was_bt = self.is_bluetooth_manual_ui_active();
        let was_add_host = self.settings_sub_page == SettingsSubPage::AddHost;
        self.stop_bt_scan_if_active();
        self.clear_remap_capture_if_active();
        self.remap_profile_id = None;
        self.remap_from_controller_detail = false;
        self.settings_sub_page = SettingsSubPage::None;
        self.addons_page = AddonsPage::Root;
        self.pending_confirm = None;
        self.rebuild_tiles();
        let clamped = self
            .last_library_index
            .min(self.tiles.len().saturating_sub(1));
        self.last_library_index = clamped;
        self.focus = FocusRegion::Library { index: clamped };
        if was_add_host {
            self.pending_commands.push(AppCommand::StopHostDiscovery);
        }
        if was_bt {
            self.pending_commands
                .push(AppCommand::UpdateBluetoothContext);
        }
    }

    /// Rebuilds the visible tile list for the active [`LibraryView`] (`Home`, `MoonlightHosts`,
    /// or `MoonlightHostApps`).
    pub fn rebuild_tiles(&mut self) {
        // If viewing a host whose config entry was removed, fall back cleanly to the PC picker.
        if let LibraryView::MoonlightHostApps { host_id } = &self.library_view
            && !self.config.hosts.iter().any(|h| h.id == *host_id)
        {
            self.library_view = LibraryView::MoonlightHosts;
        }

        self.tiles = match &self.library_view {
            LibraryView::Home => self.build_home_tiles(),
            LibraryView::MoonlightHosts => self.build_moonlight_hosts_tiles(),
            LibraryView::MoonlightHostApps { host_id } => {
                self.build_moonlight_host_apps_tiles(host_id)
            }
        };

        if let FocusRegion::Library { index } = self.focus {
            let clamped = index.min(self.tiles.len().saturating_sub(1));
            self.focus = FocusRegion::Library { index: clamped };
            self.last_library_index = clamped;
        }
    }

    fn build_home_tiles(&self) -> Vec<LibraryTile> {
        let extra_discovered = if self.config.hosts.is_empty() && !self.discovered_hosts.is_empty()
        {
            self.discovered_hosts.len() + 1
        } else {
            0
        };
        let mut tiles = Vec::with_capacity(self.installed_addons.len() + extra_discovered + 1);
        tiles.push(self.build_moonlight_app_tile());

        // When no hosts are configured yet, surface discovered LAN PCs directly as selectable
        // Add & Pair cards alongside the Add Manually button.
        if self.config.hosts.is_empty() && !self.discovered_hosts.is_empty() {
            for host in &self.discovered_hosts {
                tiles.push(build_discovered_host_tile(host));
            }
            tiles.push(LibraryTile {
                id: "home-add-host-manual".to_owned(),
                title: "Add Manually".to_owned(),
                subtitle: "Enter a streaming PC IP address or hostname".to_owned(),
                kind: TileKind::Setup,
                status: TileStatus::Ready,
                accent_rgb: [102, 192, 244],
                icon_path: None,
                action: TileAction::OpenAddHost,
            });
        }

        for addon in &self.installed_addons {
            tiles.push(build_addon_tile(addon));
        }
        tiles
    }

    fn build_moonlight_app_tile(&self) -> LibraryTile {
        let total = self.config.hosts.len();
        let (status, subtitle) = if total == 0 {
            let nearby = self.discovered_hosts.len();
            let sub = match nearby {
                0 => "Game streaming • Select to add a PC".to_owned(),
                1 => "1 nearby PC found • Select to add & pair".to_owned(),
                _ => format!("{nearby} nearby PCs found • Select to add & pair"),
            };
            (TileStatus::Ready, sub)
        } else {
            let mut online_count = 0_usize;
            let mut running_count = 0_usize;
            let mut waking_count = 0_usize;
            for host in &self.config.hosts {
                let reach = self
                    .host_status
                    .get(&host.id)
                    .copied()
                    .unwrap_or(HostReachability::Offline);
                let session_active = self
                    .host_sessions
                    .get(&host.id)
                    .is_some_and(ActiveHostSession::is_active);
                match reach {
                    HostReachability::Online => {
                        online_count += 1;
                        if session_active {
                            running_count += 1;
                        }
                    }
                    HostReachability::Waking => waking_count += 1,
                    HostReachability::Unknown | HostReachability::Offline => {}
                }
            }

            let status = if running_count > 0 {
                TileStatus::Running
            } else if online_count > 0 {
                TileStatus::Online
            } else if waking_count > 0 {
                TileStatus::Waking
            } else {
                TileStatus::Offline
            };

            let subtitle = if total == 1 {
                let host = &self.config.hosts[0];
                if running_count > 0 {
                    format!("{} • Session active", host.name)
                } else if online_count > 0 && self.unpaired_hosts.contains(&host.id) {
                    format!("{} • Pairing required", host.name)
                } else if online_count > 0 {
                    format!("{} • Online", host.name)
                } else if waking_count > 0 {
                    format!("{} • Waking via WoL...", host.name)
                } else {
                    format!("{} • Offline", host.name)
                }
            } else if running_count > 0 {
                format!("{running_count} active • {online_count} of {total} PCs online")
            } else if online_count > 0 {
                format!("{online_count} of {total} PCs online")
            } else if waking_count > 0 {
                format!("Waking PC ({total} configured)...")
            } else {
                format!("{total} PCs configured • Offline")
            };

            (status, subtitle)
        };

        LibraryTile {
            id: "app-moonlight".to_owned(),
            title: "Moonlight".to_owned(),
            subtitle,
            kind: TileKind::Moonlight,
            status,
            accent_rgb: [102, 192, 244],
            icon_path: None,
            action: TileAction::OpenMoonlightHosts,
        }
    }

    fn build_empty_moonlight_hosts_tiles(&self) -> Vec<LibraryTile> {
        if self.discovered_hosts.is_empty() {
            return vec![LibraryTile {
                id: "setup-add-host".to_owned(),
                title: "Add Streaming PC".to_owned(),
                subtitle: "No streaming PCs configured yet — add one to start streaming".to_owned(),
                kind: TileKind::Setup,
                status: TileStatus::Ready,
                accent_rgb: [102, 192, 244],
                icon_path: None,
                action: TileAction::OpenAddHost,
            }];
        }

        let mut tiles = Vec::with_capacity(self.discovered_hosts.len() + 2);
        for host in &self.discovered_hosts {
            tiles.push(build_discovered_host_tile(host));
        }
        tiles.push(LibraryTile {
            id: "setup-add-host-manual".to_owned(),
            title: "Add Manually".to_owned(),
            subtitle: "Enter a streaming PC IP address or hostname manually".to_owned(),
            kind: TileKind::Setup,
            status: TileStatus::Ready,
            accent_rgb: [102, 192, 244],
            icon_path: None,
            action: TileAction::OpenAddHost,
        });
        tiles.push(LibraryTile {
            id: "setup-refresh-nearby".to_owned(),
            title: "Refresh Nearby PCs".to_owned(),
            subtitle: if self.host_discovery_active {
                "Scanning local network for streaming PCs...".to_owned()
            } else {
                "Scan local network via mDNS (_nvstream._tcp.local.)".to_owned()
            },
            kind: TileKind::Setup,
            status: TileStatus::Ready,
            accent_rgb: [56, 189, 248],
            icon_path: None,
            action: TileAction::RefreshNearbyHosts,
        });
        tiles
    }

    fn build_moonlight_hosts_tiles(&self) -> Vec<LibraryTile> {
        if self.config.hosts.is_empty() {
            return self.build_empty_moonlight_hosts_tiles();
        }

        let mut tiles = Vec::with_capacity(self.config.hosts.len() + 1);
        for (host_idx, host) in self.config.hosts.iter().enumerate() {
            let host_accent = host_palette_color(host_idx);
            let reach = self
                .host_status
                .get(&host.id)
                .copied()
                .unwrap_or(HostReachability::Offline);
            let session_active = self
                .host_sessions
                .get(&host.id)
                .is_some_and(ActiveHostSession::is_active);

            let (subtitle, status, action) =
                if reach == HostReachability::Online && self.unpaired_hosts.contains(&host.id) {
                    (
                        format!("{} • Pairing required", host.address),
                        TileStatus::Online,
                        TileAction::PairHost {
                            host_id: host.id.clone(),
                        },
                    )
                } else if reach == HostReachability::Online {
                    let app_count = self.host_apps.get(&host.id).map_or(0, Vec::len);
                    let sub = if session_active {
                        format!("{} • Session active", host.address)
                    } else if app_count > 0 {
                        let noun = if app_count == 1 { "app" } else { "apps" };
                        format!("{} • {app_count} {noun}", host.address)
                    } else {
                        format!("{} • Select to view apps", host.address)
                    };
                    let st = if session_active {
                        TileStatus::Running
                    } else {
                        TileStatus::Online
                    };
                    (
                        sub,
                        st,
                        TileAction::OpenMoonlightHost {
                            host_id: host.id.clone(),
                        },
                    )
                } else {
                    (
                        offline_host_subtitle(host, reach),
                        reach.to_tile_status(),
                        TileAction::WakeHost {
                            host_id: host.id.clone(),
                        },
                    )
                };

            tiles.push(LibraryTile {
                id: format!("moonlight-pc-{}", host.id),
                title: host.name.clone(),
                subtitle,
                kind: TileKind::Moonlight,
                status,
                accent_rgb: host_accent,
                icon_path: None,
                action,
            });
        }

        tiles.push(LibraryTile {
            id: "moonlight-add-host".to_owned(),
            title: "+ Add Streaming PC".to_owned(),
            subtitle: "Choose a nearby PC or enter an IP manually".to_owned(),
            kind: TileKind::Setup,
            status: TileStatus::Ready,
            accent_rgb: [102, 192, 244],
            icon_path: None,
            action: TileAction::OpenAddHost,
        });

        tiles
    }

    #[expect(
        clippy::too_many_lines,
        reason = "builds pairing, app list, End Game / Task, refresh, and wake tiles for a Moonlight host"
    )]
    fn build_moonlight_host_apps_tiles(&self, host_id: &str) -> Vec<LibraryTile> {
        let Some((host_idx, host)) = self
            .config
            .hosts
            .iter()
            .enumerate()
            .find(|(_, h)| h.id == host_id)
        else {
            return Vec::new();
        };

        let host_accent = host_palette_color(host_idx);
        let reach = self
            .host_status
            .get(&host.id)
            .copied()
            .unwrap_or(HostReachability::Offline);
        let stream = host.effective_stream_settings(&self.config.stream);

        if reach == HostReachability::Online && self.unpaired_hosts.contains(&host.id) {
            return vec![LibraryTile {
                id: format!("moonlight-pair-{}", host.id),
                title: format!("Pair {}", host.name),
                subtitle: format!("{} • Pairing required before listing apps", host.address),
                kind: TileKind::Moonlight,
                status: TileStatus::Online,
                accent_rgb: host_accent,
                icon_path: None,
                action: TileAction::PairHost {
                    host_id: host.id.clone(),
                },
            }];
        }

        if reach == HostReachability::Online
            && let Some(apps) = self.host_apps.get(&host.id)
            && !apps.is_empty()
        {
            let session = self.host_sessions.get(&host.id);
            let session_active = session.is_some_and(ActiveHostSession::is_active);
            let matched_launched = session
                .and_then(|s| s.last_launched_app.as_deref())
                .filter(|launched| apps.iter().any(|a| a == launched));

            let mut tiles: Vec<LibraryTile> = apps
                .iter()
                .map(|app| {
                    let is_running = session_active
                        && matched_launched.is_none_or(|launched| launched == app.as_str());
                    LibraryTile {
                        id: format!("moonlight-{}-{app}", host.id),
                        title: app.clone(),
                        subtitle: format!(
                            "{} • {} {}",
                            host.name,
                            stream.resolution.label(),
                            stream.fps.label()
                        ),
                        kind: TileKind::Moonlight,
                        status: if is_running {
                            TileStatus::Running
                        } else {
                            TileStatus::Online
                        },
                        accent_rgb: host_accent,
                        icon_path: None,
                        action: TileAction::LaunchMoonlightApp {
                            host_id: host.id.clone(),
                            app_name: app.clone(),
                        },
                    }
                })
                .collect();

            if session_active {
                let running_name = matched_launched.map(str::to_owned);
                let subtitle = match running_name.as_deref() {
                    Some(app) => format!("Quit {app} on {}", host.name),
                    None => format!("Quit active app on {}", host.name),
                };
                tiles.push(LibraryTile {
                    id: format!("moonlight-quit-{}", host.id),
                    title: "End Game / Task".to_owned(),
                    subtitle,
                    kind: TileKind::Moonlight,
                    status: TileStatus::Running,
                    accent_rgb: [239, 68, 68],
                    icon_path: None,
                    action: TileAction::QuitMoonlightApp {
                        host_id: host.id.clone(),
                        host_name: host.name.clone(),
                        app_name: running_name,
                    },
                });
            }

            return tiles;
        }

        if reach == HostReachability::Online {
            return vec![LibraryTile {
                id: format!("moonlight-refresh-{}", host.id),
                title: "Refresh Apps".to_owned(),
                subtitle: format!("{} • Fetch installed Moonlight apps", host.name),
                kind: TileKind::Moonlight,
                status: TileStatus::Online,
                accent_rgb: host_accent,
                icon_path: None,
                action: TileAction::RefreshHost {
                    host_id: host.id.clone(),
                },
            }];
        }

        vec![LibraryTile {
            id: format!("moonlight-wake-{}", host.id),
            title: format!("Wake {}", host.name),
            subtitle: offline_host_subtitle(host, reach),
            kind: TileKind::Moonlight,
            status: reach.to_tile_status(),
            accent_rgb: host_accent,
            icon_path: None,
            action: TileAction::WakeHost {
                host_id: host.id.clone(),
            },
        }]
    }

    /// Returns the number of focusable items on the current Addons page.
    #[must_use]
    pub fn current_addons_item_count(&self) -> usize {
        match self.addons_page {
            AddonsPage::Root => self.installed_addons.len() + 1,
            AddonsPage::Detail { .. } => AddonDetailItem::ALL.len(),
        }
    }

    /// Steps back one level in the Addons view inside Settings.
    pub fn addons_back(&mut self) {
        self.settings_back();
    }

    /// Steps back one level in fullscreen Settings (`SubPage -> Content -> Categories -> Library`).
    #[expect(
        clippy::too_many_lines,
        reason = "flat dispatch restoring parent focus for each SettingsSubPage"
    )]
    pub fn settings_back(&mut self) {
        self.pending_confirm = None;
        let FocusRegion::Settings { category, pane } = self.focus else {
            return;
        };

        match self.settings_sub_page {
            SettingsSubPage::AddHost => {
                self.settings_sub_page = SettingsSubPage::None;
                self.pending_commands.push(AppCommand::StopHostDiscovery);
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::Streaming,
                    pane: SettingsPane::Content { index: 0 },
                };
            }
            SettingsSubPage::HostDetail { host_index } => {
                self.settings_sub_page = SettingsSubPage::None;
                let parent_idx = (host_index + 1).min(self.config.hosts.len());
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::Streaming,
                    pane: SettingsPane::Content { index: parent_idx },
                };
            }
            SettingsSubPage::AddonDetail { addon_index } => {
                self.settings_sub_page = SettingsSubPage::None;
                self.addons_page = AddonsPage::Root;
                let parent_idx = (addon_index + 1).min(self.installed_addons.len());
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::Addons,
                    pane: SettingsPane::Content { index: parent_idx },
                };
            }
            SettingsSubPage::ControllerRemap => {
                if self.remap_from_controller_detail && self.controller_detail_id.is_some() {
                    self.remap_from_controller_detail = false;
                    self.settings_sub_page = SettingsSubPage::ControllerDetail;
                    self.focus = FocusRegion::Settings {
                        category: SettingsCategory::ControllersAndBluetooth,
                        pane: SettingsPane::Content {
                            index: crate::state::navigation::ControllerDetailItem::ButtonMappings
                                .index(),
                        },
                    };
                } else {
                    self.remap_from_controller_detail = false;
                    self.remap_profile_id = None;
                    self.settings_sub_page = SettingsSubPage::None;
                    let count =
                        self.settings_content_item_count(SettingsCategory::ControllersAndBluetooth);
                    self.focus = FocusRegion::Settings {
                        category: SettingsCategory::ControllersAndBluetooth,
                        pane: SettingsPane::Content {
                            index: count.saturating_sub(1),
                        },
                    };
                }
            }
            SettingsSubPage::HotkeyDetail { action } => {
                self.clear_remap_capture_if_active();
                self.settings_sub_page = SettingsSubPage::ControllerRemap;
                let parent_idx =
                    crate::state::navigation::ControllerRemapItem::action_index(action);
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::ControllersAndBluetooth,
                    pane: SettingsPane::Content { index: parent_idx },
                };
            }
            SettingsSubPage::ControllerDetail => {
                self.controller_detail_id = None;
                self.settings_sub_page = SettingsSubPage::None;
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::ControllersAndBluetooth,
                    pane: SettingsPane::Content { index: 0 },
                };
            }
            SettingsSubPage::DeviceNetworkInfo => {
                self.settings_sub_page = SettingsSubPage::None;
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::Network,
                    pane: SettingsPane::Content { index: 0 },
                };
            }
            SettingsSubPage::ResourceMonitor => {
                self.settings_sub_page = SettingsSubPage::None;
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::System,
                    pane: SettingsPane::Content {
                        index: crate::state::navigation::SystemSettingRow::ResourceMonitor.index(),
                    },
                };
            }
            SettingsSubPage::AudioTroubleshooting => {
                self.settings_sub_page = SettingsSubPage::None;
                let diag_idx = self.audio_diagnostics_row_index();
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::DisplayAndAudio,
                    pane: SettingsPane::Content { index: diag_idx },
                };
            }
            SettingsSubPage::StreamHealthCheck => {
                self.settings_sub_page = SettingsSubPage::None;
                let back_idx = self
                    .streaming_rows()
                    .iter()
                    .position(|&r| r == StreamingSettingRow::StreamHealthRunCheck)
                    .unwrap_or(0);
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::Streaming,
                    pane: SettingsPane::Content { index: back_idx },
                };
            }
            SettingsSubPage::LastStreamReport => {
                self.settings_sub_page = SettingsSubPage::None;
                let back_idx = self
                    .streaming_rows()
                    .iter()
                    .position(|&r| r == StreamingSettingRow::StreamHealthViewLastReport)
                    .unwrap_or(0);
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::Streaming,
                    pane: SettingsPane::Content { index: back_idx },
                };
            }
            SettingsSubPage::None => match pane {
                SettingsPane::Categories => self.return_to_library(),
                SettingsPane::Content { .. } => {
                    if category == SettingsCategory::Power
                        && self.power_origin == PowerOrigin::TopBar
                    {
                        self.return_to_library();
                    } else {
                        self.focus = FocusRegion::Settings {
                            category,
                            pane: SettingsPane::Categories,
                        };
                    }
                }
            },
        }
    }

    /// Activates a specific item inside `Settings -> Addons` (root or `AddonDetail`).
    pub fn activate_addons_item(&mut self, index: usize) {
        match self.settings_sub_page {
            SettingsSubPage::None => {
                if index == 0 {
                    self.open_osk(OskTarget::AddonRepoUrl);
                } else if index <= self.installed_addons.len() {
                    self.pending_confirm = None;
                    let addon_index = index - 1;
                    self.addons_page = AddonsPage::Detail { addon_index };
                    self.settings_sub_page = SettingsSubPage::AddonDetail { addon_index };
                    self.focus = FocusRegion::Settings {
                        category: SettingsCategory::Addons,
                        pane: SettingsPane::Content { index: 0 },
                    };
                }
            }
            SettingsSubPage::AddonDetail { addon_index } => {
                let Some(item) = AddonDetailItem::from_index(index) else {
                    return;
                };
                let Some(addon) = self.installed_addons.get(addon_index).cloned() else {
                    self.settings_sub_page = SettingsSubPage::None;
                    self.addons_page = AddonsPage::Root;
                    return;
                };
                let addon_id = addon.manifest.id;
                let name = addon.manifest.name;

                match item {
                    AddonDetailItem::Launch => {
                        self.pending_confirm = None;
                        self.status_banner = Some(format!("Launching {name}..."));
                        self.return_to_library();
                        self.pending_commands
                            .push(AppCommand::LaunchAddon { addon_id });
                    }
                    AddonDetailItem::Update => {
                        self.pending_confirm = None;
                        self.addon_progress = Some(format!("Updating {name}..."));
                        self.status_banner = Some(format!("Updating {name}..."));
                        self.pending_commands
                            .push(AppCommand::UpdateAddon { addon_id });
                    }
                    AddonDetailItem::Uninstall => {
                        self.open_confirm_modal(ConfirmAction::UninstallAddon {
                            addon_id,
                            addon_name: name,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    /// Activates a specific row inside the active fullscreen Settings category.
    pub fn activate_settings_row(&mut self, category: SettingsCategory, index: usize) {
        self.focus = FocusRegion::Settings {
            category,
            pane: SettingsPane::Content { index },
        };
        self.activate_settings_content(category, index);
    }

    pub(super) fn activate_host_detail_item(&mut self, host_index: usize, item_index: usize) {
        let Some(item) = HostDetailItem::from_index(item_index) else {
            return;
        };
        let Some(host) = self.config.hosts.get(host_index).cloned() else {
            self.settings_sub_page = SettingsSubPage::None;
            return;
        };

        match item {
            HostDetailItem::Pair => {
                self.start_pairing_host(&host.id);
            }
            HostDetailItem::RefreshApps => {
                self.status_banner = Some(format!("Refreshing apps from {}...", host.name));
                self.pending_commands
                    .push(AppCommand::RefreshHostApps { host_id: host.id });
            }
            HostDetailItem::WakeWol => {
                self.trigger_wake_host(&host.id);
            }
            HostDetailItem::ShutdownHost => {
                if host
                    .shutdown_command
                    .as_deref()
                    .is_some_and(|cmd| !cmd.trim().is_empty())
                {
                    self.open_confirm_modal(ConfirmAction::ShutdownHost {
                        host_id: host.id,
                        host_name: host.name,
                    });
                } else {
                    self.status_banner =
                        Some("Set a Remote Shutdown Command below first".to_owned());
                }
            }
            HostDetailItem::EditName => self.open_osk(OskTarget::HostName(host_index)),
            HostDetailItem::EditAddress => self.open_osk(OskTarget::HostAddress(host_index)),
            HostDetailItem::EditMac => self.open_osk(OskTarget::HostMac(host_index)),
            HostDetailItem::AutoWolOnBoot => {
                if let Some(target) = self.config.hosts.get_mut(host_index) {
                    target.auto_wol_on_boot = !target.auto_wol_on_boot;
                    let state_str = if target.auto_wol_on_boot { "ON" } else { "OFF" };
                    self.status_banner =
                        Some(format!("Auto-WoL on boot for {}: {state_str}", target.name));
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::SyncConfig);
                }
            }
            HostDetailItem::EditShutdownCommand => {
                self.open_osk(OskTarget::HostShutdownCommand(host_index));
            }
            HostDetailItem::RemoveHost => {
                self.open_confirm_modal(ConfirmAction::RemoveHost {
                    host_index,
                    host_name: host.name,
                });
            }
        }
    }

    pub(super) fn adjust_ui_scale(&mut self, forward: bool) {
        self.config.ui_scale = if forward {
            self.config.ui_scale.next()
        } else {
            self.config.ui_scale.prev()
        };
        self.status_banner = Some(format!("UI Scale: {}", self.config.ui_scale.label()));
        self.pending_commands.push(AppCommand::SaveConfig);
    }

    fn trigger_wake_host(&mut self, host_id: &str) {
        let Some(host) = self.config.hosts.iter().find(|h| h.id == host_id) else {
            return;
        };
        if host.mac_address.is_none() {
            self.status_banner = Some(format!(
                "{} has no MAC address — set one in Settings -> Hosts & Moonlight",
                host.name
            ));
            return;
        }
        let host_name = host.name.clone();
        self.host_status
            .insert(host_id.to_owned(), HostReachability::Waking);
        self.status_banner = Some(format!("Sending Wake-on-LAN to {host_name}..."));
        self.rebuild_tiles();
        self.pending_commands.push(AppCommand::WakeHost {
            host_id: host_id.to_owned(),
        });
    }

    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive match over all OskTarget submission handlers"
    )]
    fn apply_osk_submission(&mut self, target: OskTarget, text: String) {
        let trimmed = text.trim().to_owned();
        match target {
            OskTarget::DemoInput => {
                self.status_banner = Some(format!("OSK input saved: \"{text}\""));
                self.demo_input_text = text;
            }
            OskTarget::AddonRepoUrl => {
                self.addon_repo_url = text;
                if !trimmed.is_empty() {
                    self.addon_progress = Some(format!("Installing {trimmed}..."));
                    self.status_banner = Some(format!("Installing addon '{trimmed}'..."));
                    self.pending_commands
                        .push(AppCommand::InstallAddon { repo_url: trimmed });
                }
            }
            OskTarget::MoonlightBinary => {
                if !trimmed.is_empty() {
                    self.config.moonlight_bin = trimmed;
                    self.resolved_moonlight_bin = self.config.effective_moonlight_bin().to_owned();
                    self.status_banner = Some(format!(
                        "Moonlight binary set to '{}'",
                        self.config.moonlight_bin
                    ));
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::SyncConfig);
                }
            }
            OskTarget::CustomResolution => {
                let parsed = trimmed.split_once(['x', 'X']).and_then(|(w, h)| {
                    Some((w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?))
                });
                if let Some((w, h)) = parsed
                    && (320..=7680).contains(&w)
                    && (240..=4320).contains(&h)
                {
                    self.config.stream.custom_width = w;
                    self.config.stream.custom_height = h;
                    self.config.stream.resolution = crate::config::Resolution::Custom;
                    self.status_banner = Some(format!("Custom resolution set to {w}x{h}"));
                    self.rebuild_tiles();
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::SyncMoonlightConf);
                } else {
                    self.status_banner = Some(
                        "Invalid resolution: enter WxH (e.g. 2560x1080, 320x240..7680x4320)"
                            .to_owned(),
                    );
                }
            }
            OskTarget::NewHostAddress => {
                if trimmed.is_empty() {
                    self.status_banner = Some("Host address cannot be empty".to_owned());
                    return;
                }
                let id = format!("host-{}", self.next_host_seq);
                self.next_host_seq += 1;
                let host = HostConfig::new(id.clone(), trimmed.clone(), trimmed);
                let host_index = self.config.hosts.len();
                self.host_status.insert(id, HostReachability::Offline);
                self.config.hosts.push(host);
                self.settings_sub_page = SettingsSubPage::HostDetail { host_index };
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::Streaming,
                    pane: SettingsPane::Content { index: 0 },
                };
                self.status_banner = Some("Host added — configure MAC or Pair below".to_owned());
                self.rebuild_tiles();
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands.push(AppCommand::SyncConfig);
            }
            OskTarget::HostName(idx) => {
                if !trimmed.is_empty()
                    && let Some(host) = self.config.hosts.get_mut(idx)
                {
                    host.name = trimmed;
                    self.status_banner = Some(format!("Host renamed to '{}'", host.name));
                    self.rebuild_tiles();
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::SyncConfig);
                }
            }
            OskTarget::HostAddress(idx) => {
                if !trimmed.is_empty()
                    && let Some(host) = self.config.hosts.get_mut(idx)
                {
                    host.address = trimmed;
                    self.status_banner = Some(format!("Host address set to '{}'", host.address));
                    self.rebuild_tiles();
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::SyncConfig);
                }
            }
            OskTarget::HostMac(idx) => self.apply_host_mac_submission(idx, &trimmed),
            OskTarget::HostShutdownCommand(idx) => {
                if let Some(host) = self.config.hosts.get_mut(idx) {
                    if trimmed.is_empty() {
                        host.shutdown_command = None;
                        self.status_banner =
                            Some(format!("Cleared shutdown command for {}", host.name));
                    } else {
                        host.shutdown_command = Some(trimmed);
                        self.status_banner =
                            Some(format!("Saved shutdown command for {}", host.name));
                    }
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::SyncConfig);
                }
            }
            OskTarget::WifiPassword => {
                if let Some(ssid) = self.system_ui.pending_wifi_ssid.take() {
                    self.status_banner = Some(format!("Connecting to '{ssid}'..."));
                    self.pending_commands.push(AppCommand::ConnectWifi {
                        ssid,
                        password: Some(text),
                    });
                }
            }
            OskTarget::ControllerName => {
                if let Some(mac) = self.system_ui.pending_controller_mac.take() {
                    let custom = (!trimmed.is_empty()).then_some(trimmed.clone());
                    self.config.controller.set_controller_name(&mac, custom);
                    self.status_banner = Some(if trimmed.is_empty() {
                        "Reset controller name to default".to_owned()
                    } else {
                        format!("Controller renamed to '{trimmed}'")
                    });
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands
                        .push(AppCommand::SyncControllerProfiles);
                }
            }
        }
    }

    fn apply_host_mac_submission(&mut self, idx: usize, trimmed: &str) {
        let Some(host) = self.config.hosts.get_mut(idx) else {
            return;
        };
        if trimmed.is_empty() {
            host.mac_address = None;
            self.status_banner = Some(format!("Cleared MAC address for {}", host.name));
            self.rebuild_tiles();
            self.pending_commands.push(AppCommand::SaveConfig);
            self.pending_commands.push(AppCommand::SyncConfig);
        } else {
            match MacAddress::parse(trimmed) {
                Ok(mac) => {
                    let canonical = mac.to_string();
                    host.mac_address = Some(canonical.clone());
                    self.status_banner = Some(format!("MAC set to {canonical}"));
                    self.rebuild_tiles();
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::SyncConfig);
                }
                Err(err) => {
                    self.status_banner = Some(err.to_string());
                }
            }
        }
    }

    fn handle_top_bar_action(&mut self, button: TopBarButton, action: NavAction) {
        let gp_count = self.top_bar_controllers().len();
        match action {
            NavAction::Left => {
                self.focus = FocusRegion::TopBar(button.prev(gp_count));
            }
            NavAction::Right => {
                self.focus = FocusRegion::TopBar(button.next(gp_count));
            }
            NavAction::Down | NavAction::Back => {
                self.return_to_library();
            }
            NavAction::Confirm => match button {
                TopBarButton::Gamepad(idx) => self.open_topbar_gamepad_menu(idx),
                TopBarButton::Settings => self
                    .open_settings_category(SettingsCategory::Streaming, SettingsPane::Categories),
                TopBarButton::Power => self.open_power_menu(),
            },
            _ => {}
        }
    }

    fn handle_library_action(&mut self, index: usize, action: NavAction) {
        let cols = self.effective_grid_columns.max(1);
        let dir = match action {
            NavAction::Up => Some(Direction::Up),
            NavAction::Down => Some(Direction::Down),
            NavAction::Left => Some(Direction::Left),
            NavAction::Right => Some(Direction::Right),
            _ => None,
        };

        if let Some(direction) = dir {
            match move_grid_focus(index, self.tiles.len(), cols, direction) {
                GridMoveResult::Moved(next) => {
                    self.last_library_index = next;
                    self.focus = FocusRegion::Library { index: next };
                }
                GridMoveResult::ExitedTop => {
                    self.last_library_index = index;
                    let col = index % cols;
                    let gp_count = self.top_bar_controllers().len();
                    let top_btn = if col == 0 && gp_count > 0 {
                        TopBarButton::Gamepad(0)
                    } else if cols >= 2 && col + 1 == cols {
                        TopBarButton::Power
                    } else {
                        TopBarButton::Settings
                    };
                    self.focus = FocusRegion::TopBar(top_btn);
                }
            }
            return;
        }

        match action {
            NavAction::Confirm => self.activate_tile(index),
            NavAction::Backspace => self.open_host_settings_for_tile(index),
            NavAction::Back => self.library_back(),
            _ => {}
        }
    }

    fn open_host_settings_for_tile(&mut self, index: usize) {
        let Some(tile) = self.tiles.get(index) else {
            return;
        };
        let host_id = match &tile.action {
            TileAction::OpenMoonlightHost { host_id }
            | TileAction::LaunchMoonlightApp { host_id, .. }
            | TileAction::QuitMoonlightApp { host_id, .. }
            | TileAction::WakeHost { host_id }
            | TileAction::RefreshHost { host_id }
            | TileAction::PairHost { host_id } => Some(host_id.as_str()),
            TileAction::OpenMoonlightHosts
            | TileAction::OpenHostSettings
            | TileAction::OpenAddHost
            | TileAction::AddAndPairDiscovered { .. }
            | TileAction::RefreshNearbyHosts => {
                self.open_settings_category(
                    SettingsCategory::Streaming,
                    SettingsPane::Content { index: 0 },
                );
                return;
            }
            TileAction::LaunchAddon { addon_id } => {
                if let Some(addon_index) = self
                    .installed_addons
                    .iter()
                    .position(|a| a.manifest.id == *addon_id)
                {
                    self.last_library_index = index;
                    self.addons_page = AddonsPage::Detail { addon_index };
                    self.settings_sub_page = SettingsSubPage::AddonDetail { addon_index };
                    self.pending_confirm = None;
                    self.focus = FocusRegion::Settings {
                        category: SettingsCategory::Addons,
                        pane: SettingsPane::Content { index: 0 },
                    };
                }
                return;
            }
        };

        if let Some(id) = host_id
            && let Some(host_index) = self.config.hosts.iter().position(|h| h.id == id)
        {
            self.last_library_index = index;
            self.settings_sub_page = SettingsSubPage::HostDetail { host_index };
            self.focus = FocusRegion::Settings {
                category: SettingsCategory::Streaming,
                pane: SettingsPane::Content { index: 0 },
            };
        }
    }

    fn handle_settings_action(
        &mut self,
        category: SettingsCategory,
        pane: SettingsPane,
        action: NavAction,
    ) {
        match action {
            NavAction::LeftShoulder => {
                self.open_settings_category(category.prev(), SettingsPane::Categories);
                return;
            }
            NavAction::RightShoulder => {
                self.open_settings_category(category.next(), SettingsPane::Categories);
                return;
            }
            NavAction::Back => {
                self.settings_back();
                return;
            }
            _ => {}
        }

        match pane {
            SettingsPane::Categories => match action {
                NavAction::Up => {
                    self.open_settings_category(category.prev(), SettingsPane::Categories);
                }
                NavAction::Down => {
                    self.open_settings_category(category.next(), SettingsPane::Categories);
                }
                NavAction::Right | NavAction::Confirm => {
                    self.pending_confirm = None;
                    self.focus = FocusRegion::Settings {
                        category,
                        pane: SettingsPane::Content { index: 0 },
                    };
                }
                _ => {}
            },
            SettingsPane::Content { index } => {
                let count = self.settings_content_item_count(category);
                match action {
                    NavAction::Up => {
                        self.pending_confirm = None;
                        let next = if index == 0 {
                            count.saturating_sub(1)
                        } else {
                            index - 1
                        };
                        self.focus = FocusRegion::Settings {
                            category,
                            pane: SettingsPane::Content { index: next },
                        };
                    }
                    NavAction::Down => {
                        self.pending_confirm = None;
                        let next = if count == 0 { 0 } else { (index + 1) % count };
                        self.focus = FocusRegion::Settings {
                            category,
                            pane: SettingsPane::Content { index: next },
                        };
                    }
                    NavAction::Left => {
                        if !self.adjust_settings_horizontal(category, index, false)
                            && self.settings_sub_page == SettingsSubPage::None
                        {
                            self.pending_confirm = None;
                            self.focus = FocusRegion::Settings {
                                category,
                                pane: SettingsPane::Categories,
                            };
                        }
                    }
                    NavAction::Right => {
                        let _ = self.adjust_settings_horizontal(category, index, true);
                    }
                    NavAction::Backspace => self.context_action_settings(category, index),
                    NavAction::Confirm => self.activate_settings_content(category, index),
                    _ => {}
                }
            }
        }
    }
}

const fn host_palette_color(host_idx: usize) -> [u8; 3] {
    const HOST_PALETTE: [[u8; 3]; 5] = [
        [102, 192, 244], // Steam cyan
        [56, 189, 248],  // Sky blue
        [52, 211, 153],  // Emerald
        [251, 191, 36],  // Amber
        [244, 114, 182], // Rose
    ];
    HOST_PALETTE[host_idx % HOST_PALETTE.len()]
}

fn offline_host_subtitle(host: &HostConfig, reach: HostReachability) -> String {
    if reach == HostReachability::Waking {
        format!("{} • Waking via WoL...", host.address)
    } else if host.mac_address.is_some() {
        format!("{} • Wake-on-LAN ready", host.address)
    } else {
        format!("{} • Offline (no MAC configured)", host.address)
    }
}

fn build_discovered_host_tile(host: &DiscoveredHost) -> LibraryTile {
    let subtitle = if host.mac_address.is_some() {
        format!("{} • Add & Pair (WoL ready)", host.address)
    } else {
        format!("{} • Add & Pair", host.address)
    };
    LibraryTile {
        id: format!("discovered-{}", host.address),
        title: host.hostname.clone(),
        subtitle,
        kind: TileKind::Discovered,
        status: TileStatus::Online,
        accent_rgb: [52, 211, 153],
        icon_path: None,
        action: TileAction::AddAndPairDiscovered {
            address: host.address.clone(),
        },
    }
}

fn build_addon_tile(addon: &InstalledAddon) -> LibraryTile {
    let subtitle = if addon.manifest.author.is_empty() {
        format!("Addon • v{}", addon.manifest.version)
    } else {
        format!("v{} • {}", addon.manifest.version, addon.manifest.author)
    };
    LibraryTile {
        id: format!("addon-{}", addon.manifest.id),
        title: addon.manifest.name.clone(),
        subtitle,
        kind: TileKind::Addon,
        status: TileStatus::Ready,
        accent_rgb: [139, 92, 246],
        icon_path: addon.icon_path.clone(),
        action: TileAction::LaunchAddon {
            addon_id: addon.manifest.id.clone(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_menu_shows_moonlight_app_tile_and_drills_into_setup_when_no_hosts() {
        let mut state = AppState::default();
        assert_eq!(state.library_view, LibraryView::Home);
        assert_eq!(state.tiles.len(), 1);
        assert_eq!(state.tiles[0].title, "Moonlight");
        assert_eq!(state.tiles[0].action, TileAction::OpenMoonlightHosts);

        state.handle_action(NavAction::Confirm);
        assert_eq!(state.library_view, LibraryView::MoonlightHosts);
        assert_eq!(state.tiles[0].kind, TileKind::Setup);
        assert_eq!(state.tiles[0].action, TileAction::OpenAddHost);
    }

    #[test]
    fn menu_action_toggles_fullscreen_settings() {
        let mut state = AppState::default();
        state.handle_action(NavAction::Menu);
        assert_eq!(
            state.focus,
            FocusRegion::Settings {
                category: SettingsCategory::Streaming,
                pane: SettingsPane::Categories,
            }
        );

        state.handle_action(NavAction::Menu);
        assert_eq!(state.focus, FocusRegion::Library { index: 0 });
    }

    #[test]
    fn confirming_performance_mode_under_system_toggles_config_flag() {
        let mut state = AppState::default();
        assert!(!state.config.performance_mode);

        state.handle_action(NavAction::Menu);
        for _ in 0..SettingsCategory::System.index() {
            state.handle_action(NavAction::Down); // System category
        }
        state.handle_action(NavAction::Confirm); // enter System content (index 0 = About card)
        state.handle_action(NavAction::Confirm); // no-op on About card
        assert!(!state.config.performance_mode);
        state.handle_action(NavAction::Down); // index 1 = Performance Mode
        state.handle_action(NavAction::Confirm);
        assert!(state.config.performance_mode);
        assert!(state.drain_commands().contains(&AppCommand::SaveConfig));
    }

    #[test]
    fn up_from_top_row_moves_focus_to_top_bar() {
        let mut state = AppState::default();
        state.handle_action(NavAction::Up);
        assert_eq!(state.focus, FocusRegion::TopBar(TopBarButton::Settings));
    }

    #[test]
    fn osk_submission_updates_demo_input_and_closes_osk() {
        let mut state = AppState::default();
        state.open_osk(OskTarget::DemoInput);
        state.handle_action(NavAction::Confirm); // inserts 'q'
        state.handle_action(NavAction::RightShoulder); // submits

        assert!(state.osk.is_none());
        assert_eq!(state.demo_input_text, "q");
    }

    #[test]
    fn activating_offline_host_with_mac_triggers_wol_and_waking_status() {
        let mut host = HostConfig::new("h1", "Gaming PC", "192.168.1.42");
        host.mac_address = Some("AA:BB:CC:DD:EE:FF".to_owned());
        let config = AppConfig {
            hosts: vec![host],
            ..AppConfig::default()
        };
        let mut state = AppState::new(config);
        assert_eq!(state.tiles[0].title, "Moonlight");
        assert_eq!(state.tiles[0].status, TileStatus::Offline);

        // Open Moonlight -> Select Gaming PC -> Wake-on-LAN.
        state.handle_action(NavAction::Confirm);
        assert_eq!(state.library_view, LibraryView::MoonlightHosts);
        assert_eq!(state.tiles[0].title, "Gaming PC");
        assert_eq!(state.tiles[0].status, TileStatus::Offline);

        state.handle_action(NavAction::Confirm);
        assert_eq!(state.tiles[0].status, TileStatus::Waking);
        assert_eq!(
            state.drain_commands(),
            vec![AppCommand::WakeHost {
                host_id: "h1".to_owned(),
            }]
        );
    }

    #[test]
    fn apps_loaded_populates_real_moonlight_tiles_inside_selected_pc() {
        let config = AppConfig {
            hosts: vec![HostConfig::new("h1", "Gaming PC", "192.168.1.42")],
            ..AppConfig::default()
        };
        let mut state = AppState::new(config);
        state.status_banner = Some("Refreshing apps from Gaming PC...".to_owned());
        state.apply_moonlight_event(MoonlightEvent::HostStatusChanged {
            host_id: "h1".to_owned(),
            online: true,
        });
        state.apply_moonlight_event(MoonlightEvent::AppsLoaded {
            host_id: "h1".to_owned(),
            apps: Ok(vec!["Desktop".to_owned(), "Hades II".to_owned()]),
        });

        // Home still shows Moonlight app tile, not individual PC games.
        assert_eq!(state.library_view, LibraryView::Home);
        assert_eq!(state.tiles.len(), 1);
        assert_eq!(state.tiles[0].title, "Moonlight");

        // Enter Moonlight -> PC list -> Gaming PC -> installed apps.
        state.handle_action(NavAction::Confirm);
        assert_eq!(state.library_view, LibraryView::MoonlightHosts);
        assert_eq!(state.tiles[0].title, "Gaming PC");

        state.handle_action(NavAction::Confirm);
        assert_eq!(
            state.library_view,
            LibraryView::MoonlightHostApps {
                host_id: "h1".to_owned(),
            }
        );
        assert_eq!(state.tiles[0].title, "Desktop");
        assert_eq!(state.tiles[1].title, "Hades II");
        assert_eq!(state.tiles[0].status, TileStatus::Online);
        assert_eq!(
            state.status_banner.as_deref(),
            Some("Loaded 2 app(s) from Gaming PC")
        );
    }

    #[test]
    fn empty_apps_loaded_clears_refreshing_status_banner() {
        let config = AppConfig {
            hosts: vec![HostConfig::new("h1", "Gaming PC", "192.168.1.42")],
            ..AppConfig::default()
        };
        let mut state = AppState::new(config);
        state.status_banner = Some("Refreshing apps from Gaming PC...".to_owned());
        state.apply_moonlight_event(MoonlightEvent::AppsLoaded {
            host_id: "h1".to_owned(),
            apps: Ok(Vec::new()),
        });

        assert_eq!(
            state.status_banner.as_deref(),
            Some("No apps returned from Gaming PC (check pairing)")
        );
    }

    #[test]
    fn mac_discovered_sets_missing_mac_without_overwriting_existing() {
        let config = AppConfig {
            hosts: vec![HostConfig::new("h1", "Gaming PC", "192.168.1.42")],
            ..AppConfig::default()
        };
        let mut state = AppState::new(config);
        state.apply_moonlight_event(MoonlightEvent::MacDiscovered {
            host_id: "h1".to_owned(),
            mac: "AA:BB:CC:DD:EE:FF".to_owned(),
        });

        assert_eq!(
            state.config.hosts[0].mac_address.as_deref(),
            Some("AA:BB:CC:DD:EE:FF")
        );
        let cmds = state.drain_commands();
        assert!(cmds.contains(&AppCommand::SaveConfig));
        assert!(cmds.contains(&AppCommand::SyncConfig));

        // A second discovery must not overwrite an already-configured MAC.
        state.apply_moonlight_event(MoonlightEvent::MacDiscovered {
            host_id: "h1".to_owned(),
            mac: "11:22:33:44:55:66".to_owned(),
        });
        assert_eq!(
            state.config.hosts[0].mac_address.as_deref(),
            Some("AA:BB:CC:DD:EE:FF")
        );
    }

    #[test]
    fn west_button_on_host_tile_opens_host_detail_settings() {
        let config = AppConfig {
            hosts: vec![HostConfig::new("h1", "Gaming PC", "192.168.1.42")],
            ..AppConfig::default()
        };
        let mut state = AppState::new(config);

        // Open Moonlight -> focus Gaming PC tile -> West opens HostDetail.
        state.handle_action(NavAction::Confirm);
        assert_eq!(state.library_view, LibraryView::MoonlightHosts);
        state.handle_action(NavAction::Backspace);
        assert_eq!(
            state.settings_sub_page,
            SettingsSubPage::HostDetail { host_index: 0 }
        );
        assert_eq!(
            state.focus,
            FocusRegion::Settings {
                category: SettingsCategory::Streaming,
                pane: SettingsPane::Content { index: 0 },
            }
        );

        // Closing Settings returns to MoonlightHosts at index 0.
        state.return_to_library();
        assert_eq!(state.library_view, LibraryView::MoonlightHosts);
        assert_eq!(state.focus, FocusRegion::Library { index: 0 });
    }
}
