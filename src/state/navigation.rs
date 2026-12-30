//! Pure focus navigation types, fullscreen Settings categories, and 2D library grid helpers.

use crate::config::HotkeyAction;
use crate::input::Direction;

/// Interactive quick-access buttons in the top status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopBarButton {
    /// Connected gamepad chip at zero-based index `0..gamepad_count`.
    Gamepad(usize),
    /// Opens the fullscreen Settings view.
    Settings,
    /// Opens the Power category directly.
    Power,
}

impl TopBarButton {
    /// Moves to the previous top-bar button (wrapping left) across
    /// `[Gamepad(0)..Gamepad(gamepad_count - 1), Settings, Power]`.
    #[must_use]
    pub const fn prev(self, gamepad_count: usize) -> Self {
        match self {
            Self::Gamepad(0) => Self::Power,
            Self::Gamepad(idx) => {
                if gamepad_count == 0 {
                    Self::Power
                } else if idx >= gamepad_count {
                    Self::Gamepad(gamepad_count - 1)
                } else {
                    Self::Gamepad(idx - 1)
                }
            }
            Self::Settings => {
                if gamepad_count > 0 {
                    Self::Gamepad(gamepad_count - 1)
                } else {
                    Self::Power
                }
            }
            Self::Power => Self::Settings,
        }
    }

    /// Moves to the next top-bar button (wrapping right) across
    /// `[Gamepad(0)..Gamepad(gamepad_count - 1), Settings, Power]`.
    #[must_use]
    pub const fn next(self, gamepad_count: usize) -> Self {
        match self {
            Self::Gamepad(idx) => {
                if idx + 1 < gamepad_count {
                    Self::Gamepad(idx + 1)
                } else {
                    Self::Settings
                }
            }
            Self::Settings => Self::Power,
            Self::Power => {
                if gamepad_count > 0 {
                    Self::Gamepad(0)
                } else {
                    Self::Settings
                }
            }
        }
    }

    /// Clamps a focused top-bar button when the connected gamepad count shrinks.
    #[must_use]
    pub const fn clamp(self, gamepad_count: usize) -> Self {
        match self {
            Self::Gamepad(_) if gamepad_count == 0 => Self::Settings,
            Self::Gamepad(idx) if idx >= gamepad_count => Self::Gamepad(gamepad_count - 1),
            other => other,
        }
    }
}

/// Top-level categories in the fullscreen console Settings left rail, in logical order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SettingsCategory {
    /// Moonlight hosts, video, audio, input/session, overlay, and advanced path settings.
    #[default]
    Streaming,
    /// Audio outputs/volume/mute, display modes, UI scale, and screen brightness.
    DisplayAndAudio,
    /// Ethernet/Wi-Fi status, wireless networks, and Auto-Wake on Boot (`WoL`).
    Network,
    /// Bluetooth adapter, auto-connect/auto-pair, live scan, controller tester, prompts, and remapping.
    ControllersAndBluetooth,
    /// Install, update, launch, and uninstall GitHub community addons.
    Addons,
    /// Performance Mode, Power & Sleep policy, updates, and version/about info.
    System,
    /// Suspend, Restart, Shut Down, and Exit to Terminal.
    Power,
}

impl SettingsCategory {
    /// Ordered list of all 7 fullscreen Settings categories.
    pub const ALL: [Self; 7] = [
        Self::Streaming,
        Self::DisplayAndAudio,
        Self::Network,
        Self::ControllersAndBluetooth,
        Self::Addons,
        Self::System,
        Self::Power,
    ];

    /// Zero-based index of this category in [`Self::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Streaming => 0,
            Self::DisplayAndAudio => 1,
            Self::Network => 2,
            Self::ControllersAndBluetooth => 3,
            Self::Addons => 4,
            Self::System => 5,
            Self::Power => 6,
        }
    }

    /// Resolves a zero-based index to a [`SettingsCategory`].
    #[must_use]
    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    /// Moves to the previous category (wrapping).
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Streaming => Self::Power,
            Self::DisplayAndAudio => Self::Streaming,
            Self::Network => Self::DisplayAndAudio,
            Self::ControllersAndBluetooth => Self::Network,
            Self::Addons => Self::ControllersAndBluetooth,
            Self::System => Self::Addons,
            Self::Power => Self::System,
        }
    }

    /// Moves to the next category (wrapping).
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Streaming => Self::DisplayAndAudio,
            Self::DisplayAndAudio => Self::Network,
            Self::Network => Self::ControllersAndBluetooth,
            Self::ControllersAndBluetooth => Self::Addons,
            Self::Addons => Self::System,
            Self::System => Self::Power,
            Self::Power => Self::Streaming,
        }
    }

    /// Primary display title shown in the left rail and header.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Streaming => "Streaming (Moonlight)",
            Self::DisplayAndAudio => "Display & Audio",
            Self::Network => "Network",
            Self::ControllersAndBluetooth => "Controllers & Bluetooth",
            Self::Addons => "Addons",
            Self::System => "System",
            Self::Power => "Power",
        }
    }

    /// Short description shown below the category title in the left rail.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Streaming => "Hosts, video, audio, input & overlay",
            Self::DisplayAndAudio => "Output, volume, display & UI scale",
            Self::Network => "Wi-Fi, Ethernet & Wake-on-LAN",
            Self::ControllersAndBluetooth => "Bluetooth, auto-pair, tester & prompts",
            Self::Addons => "Install & manage GitHub addons",
            Self::System => "Performance, power & sleep, updates",
            Self::Power => "Suspend, restart, shut down & exit",
        }
    }
}

/// Which pane owns focus inside the fullscreen Settings view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPane {
    /// Focus is on the left-hand category rail.
    Categories,
    /// Focus is on row `index` in the right-hand content pane.
    Content {
        /// Zero-based index of the focused setting row.
        index: usize,
    },
}

/// Optional drill-down sub-page rendered inside the fullscreen Settings right pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SettingsSubPage {
    /// Showing the active category's root settings pane.
    #[default]
    None,
    /// Add a streaming PC: lists nearby mDNS-discovered PCs above manual IP entry.
    AddHost,
    /// Detail actions for a configured Moonlight streaming host.
    HostDetail {
        /// Zero-based index into `AppConfig::hosts`.
        host_index: usize,
    },
    /// Grouped hotkeys & button remapping sub-page under Controllers & Bluetooth.
    ControllerRemap,
    /// Multi-binding editor for a single [`HotkeyAction`].
    HotkeyDetail {
        /// Action whose gamepad & keyboard bindings are being edited.
        action: HotkeyAction,
    },
    /// Name and RGB lightbar color editor for a specific controller (`AppState::controller_detail_id`).
    ControllerDetail,
    /// Local device IPv4/IPv6 and MAC address details under `Settings -> Network`.
    DeviceNetworkInfo,
    /// On-demand foreground resource monitor (CPU, RAM, GPU, Storage) under `Settings -> System`.
    ResourceMonitor,
    /// Read-only audio diagnostics & safe PipeWire/WirePlumber recovery under `Display & Audio`.
    AudioTroubleshooting,
    /// On-demand Layer 1 Stream Health Check report (Display Hz, VA-API, compositor, LAN jitter).
    StreamHealthCheck,
    /// Layer 2 Post-Stream Moonlight Telemetry Analysis report for the last stream session.
    LastStreamReport,
    /// Detail actions (Launch, Update, Uninstall) for an installed addon under `Settings -> Addons`.
    AddonDetail {
        /// Zero-based index into `AppState::installed_addons`.
        addon_index: usize,
    },
}

/// Focusable rows inside [`SettingsCategory::Streaming`] (hosts + all Moonlight settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamingSettingRow {
    /// Add a new Moonlight host via OSK.
    AddHost,
    /// Open detail page for configured host at `index`.
    Host(usize),
    /// Resolution preset (`720p`, `1080p`, `1440p`, `4K`, `Match Display`, `Custom`).
    Resolution,
    /// Custom `WxH` resolution input via OSK (shown when `Resolution::Custom`).
    CustomResolution,
    /// Frame rate preset (`30`, `60`, `90`, `120`, `144`, `Match Display`).
    FrameRate,
    /// Automatic recommended bitrate calculation toggle.
    AutoBitrate,
    /// Manual bitrate slider (5–150 Mbps).
    Bitrate,
    /// Video codec (`Auto`, `H.264`, `HEVC`, `AV1`).
    VideoCodec,
    /// Video decoder (`Auto`, `Hardware`, `Software`).
    VideoDecoder,
    /// Window/display mode (`Fullscreen`, `Borderless`, `Windowed`).
    DisplayMode,
    /// Enable HDR streaming.
    Hdr,
    /// Enable YUV 4:4:4 chroma sampling.
    Yuv444,
    /// Enable V-Sync.
    Vsync,
    /// Enable Frame Pacing.
    FramePacing,
    /// Optimize game settings on host.
    GameOptimizations,
    /// Show Moonlight performance stats overlay.
    PerformanceOverlay,
    /// Audio channel layout (`Stereo`, `5.1`, `7.1`).
    AudioConfig,
    /// Mute host PC speakers while streaming.
    MuteHostSpeakers,
    /// Mute stream audio on focus loss.
    MuteOnFocusLoss,
    /// Quit app on host after ending stream.
    QuitAppAfter,
    /// Multi-controller support.
    MultiController,
    /// Swap A/B & X/Y buttons (Nintendo-style).
    SwapFaceButtons,
    /// Capture system keyboard shortcuts.
    CaptureSysKeys,
    /// Optimize mouse for remote desktop (absolute mouse mode).
    AbsoluteMouseMode,
    /// Swap left and right mouse buttons.
    SwapMouseButtons,
    /// Reverse mouse scroll direction.
    ReverseScrollDirection,
    /// Use touchscreen in trackpad mode.
    TouchscreenTrackpad,
    /// Process gamepad input in background.
    BackgroundGamepad,
    /// Keep display awake while streaming.
    KeepAwake,
    /// Stream Health: toggle Layer 1 pre-stream flight checks.
    StreamHealthPreChecks,
    /// Stream Health: toggle pre-launch critical warning prompts (dependent on Pre-Stream Checks).
    StreamHealthPreWarnings,
    /// Stream Health: toggle Layer 2 post-stream fd log capture & analysis.
    StreamHealthPostAnalysis,
    /// Stream Health: toggle post-stream issue toast alerts (dependent on Post-Stream Analysis).
    StreamHealthPostAlerts,
    /// Stream Health: run full Layer 1 check on demand (including short LAN jitter probe).
    StreamHealthRunCheck,
    /// Stream Health: open scrollable report for the most recent Layer 2 session analysis.
    StreamHealthViewLastReport,
    /// Moonlight executable path via OSK.
    MoonlightBinary,
    /// Reset all Moonlight settings to defaults (inline confirm).
    ResetDefaults,
}

/// Focusable rows inside [`SettingsCategory::System`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemSettingRow {
    /// Non-interactive version & update status card (selectable for natural navigation).
    About,
    /// Performance Mode (reduced motion & event-driven idle).
    PerformanceMode,
    /// Show diagnostic performance stats overlay (FPS, frame time, state, RSS).
    ShowPerfStats,
    /// Open foreground-only Resource Monitor (CPU, RAM, GPU, storage, temperature).
    ResourceMonitor,
    /// Preferred language for system locale and Moonlight Qt.
    Language,
    /// Preferred country/region for timezone and Wi-Fi regulatory domain.
    Country,
    /// Auto-Sleep idle timeout (`Never`, `15 min`, `30 min`, `1 hour`, `2 hours`).
    AutoSleep,
    /// Screen Off idle timeout (`Never`, `5 min`, `15 min`, `30 min`, `1 hour`).
    ScreenOff,
    /// Action when laptop lid closes (`Do Nothing`, `Suspend`).
    LidClose,
    /// Enable/install or disable `OpenSSH` remote terminal access.
    SshServer,
    /// Check for updates automatically on startup.
    AutoUpdates,
    /// Manually check GitHub Releases for updates.
    CheckForUpdates,
    /// Non-interactive detailed About card at the bottom of System settings.
    AboutDetails,
}

impl SystemSettingRow {
    /// Ordered list of all System category rows.
    pub const ALL: [Self; 13] = [
        Self::About,
        Self::PerformanceMode,
        Self::ShowPerfStats,
        Self::ResourceMonitor,
        Self::Language,
        Self::Country,
        Self::AutoSleep,
        Self::ScreenOff,
        Self::LidClose,
        Self::SshServer,
        Self::AutoUpdates,
        Self::CheckForUpdates,
        Self::AboutDetails,
    ];

    /// Zero-based index of this row in [`Self::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::About => 0,
            Self::PerformanceMode => 1,
            Self::ShowPerfStats => 2,
            Self::ResourceMonitor => 3,
            Self::Language => 4,
            Self::Country => 5,
            Self::AutoSleep => 6,
            Self::ScreenOff => 7,
            Self::LidClose => 8,
            Self::SshServer => 9,
            Self::AutoUpdates => 10,
            Self::CheckForUpdates => 11,
            Self::AboutDetails => 12,
        }
    }

    /// Resolves a zero-based index to a [`SystemSettingRow`].
    #[must_use]
    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }
}

/// Focusable items inside [`SettingsCategory::Power`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerMenuItem {
    /// Cleanly exit the launcher to a login terminal (exit code 0).
    ExitToTerminal,
    /// Suspend to RAM.
    Suspend,
    /// Restart (requires modal confirmation).
    Reboot,
    /// Shut down (requires modal confirmation).
    PowerOff,
}

impl PowerMenuItem {
    /// Ordered list of all power menu items.
    pub const ALL: [Self; 4] = [
        Self::ExitToTerminal,
        Self::Suspend,
        Self::Reboot,
        Self::PowerOff,
    ];

    /// Resolves a zero-based index to a [`PowerMenuItem`].
    #[must_use]
    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }
}

/// Focusable rows inside [`SettingsSubPage::ControllerDetail`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerDetailItem {
    /// Non-interactive hardware summary card (selectable for natural navigation).
    Summary,
    /// Edit the controller's friendly name via OSK.
    Rename,
    /// Cycle the remembered RGB lightbar color (or `Auto (Player N)`).
    LightbarColor,
    /// Open per-controller button mappings & hotkeys editor for this controller.
    ButtonMappings,
    /// Control whether this controller can navigate the Docked UI as Player 2+ (`Off` /
    /// `For This Session` / `Always`).
    UiControl,
    /// Disconnect this Bluetooth controller immediately.
    Disconnect,
    /// Reset custom name, lightbar color, UI control permission, and button mappings back to defaults.
    ResetProfile,
}

impl ControllerDetailItem {
    /// Ordered list of all controller detail rows.
    pub const ALL: [Self; 7] = [
        Self::Summary,
        Self::Rename,
        Self::LightbarColor,
        Self::ButtonMappings,
        Self::UiControl,
        Self::Disconnect,
        Self::ResetProfile,
    ];

    /// Zero-based index of this item in [`Self::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Summary => 0,
            Self::Rename => 1,
            Self::LightbarColor => 2,
            Self::ButtonMappings => 3,
            Self::UiControl => 4,
            Self::Disconnect => 5,
            Self::ResetProfile => 6,
        }
    }

    /// Resolves a zero-based index to a [`ControllerDetailItem`].
    #[must_use]
    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }
}

/// Focusable rows inside [`SettingsSubPage::ControllerRemap`] (grouped hotkeys overview).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerRemapItem {
    /// Select whether to edit Global Default or a specific controller's remembered mappings.
    TargetProfile,
    /// Toggle Confirm & Back swap for the currently selected mapping profile.
    SwapConfirmCancel,
    /// Open the multi-binding editor for a specific [`HotkeyAction`].
    Action(HotkeyAction),
    /// Restore default mappings for the selected controller profile (or Global Default).
    ResetDefaults,
}

impl ControllerRemapItem {
    /// Zero-based index of the first [`HotkeyAction`] row.
    pub const FIRST_ACTION_INDEX: usize = 2;

    /// Total number of focusable rows in [`SettingsSubPage::ControllerRemap`].
    pub const COUNT: usize = HotkeyAction::ALL.len() + 3;

    /// Resolves a zero-based index to a [`ControllerRemapItem`].
    #[must_use]
    pub fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::TargetProfile),
            1 => Some(Self::SwapConfirmCancel),
            n => {
                let action_idx = n - Self::FIRST_ACTION_INDEX;
                match action_idx.cmp(&HotkeyAction::ALL.len()) {
                    std::cmp::Ordering::Less => {
                        HotkeyAction::ALL.get(action_idx).copied().map(Self::Action)
                    }
                    std::cmp::Ordering::Equal => Some(Self::ResetDefaults),
                    std::cmp::Ordering::Greater => None,
                }
            }
        }
    }

    /// Returns the row index of `action` inside [`SettingsSubPage::ControllerRemap`].
    #[must_use]
    pub fn action_index(action: HotkeyAction) -> usize {
        Self::FIRST_ACTION_INDEX
            + HotkeyAction::ALL
                .iter()
                .position(|&a| a == action)
                .unwrap_or(0)
    }
}

/// Focusable actions inside [`SettingsSubPage::HostDetail`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostDetailItem {
    /// Start `moonlight pair` for this host.
    Pair,
    /// Refresh app list via `moonlight list`.
    RefreshApps,
    /// Send a Wake-on-LAN magic packet.
    WakeWol,
    /// Execute the configured remote shutdown command (opens confirmation modal).
    ShutdownHost,
    /// Edit the host display name via OSK.
    EditName,
    /// Edit the host IP address or hostname via OSK.
    EditAddress,
    /// Edit the host Wake-on-LAN MAC address via OSK.
    EditMac,
    /// Toggle automatic Wake-on-LAN on launcher boot.
    AutoWolOnBoot,
    /// Edit the remote shutdown shell/SSH command via OSK.
    EditShutdownCommand,
    /// Remove this host from configuration.
    RemoveHost,
}

impl HostDetailItem {
    /// Ordered list of all host detail actions.
    pub const ALL: [Self; 10] = [
        Self::Pair,
        Self::RefreshApps,
        Self::WakeWol,
        Self::ShutdownHost,
        Self::EditName,
        Self::EditAddress,
        Self::EditMac,
        Self::AutoWolOnBoot,
        Self::EditShutdownCommand,
        Self::RemoveHost,
    ];

    /// Resolves a zero-based index to a [`HostDetailItem`].
    #[must_use]
    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }
}

/// Active sub-page inside the Addons overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AddonsPage {
    /// Install from GitHub button plus list of installed addons.
    #[default]
    Root,
    /// Actions (Launch, Update, Uninstall) for a specific installed addon.
    Detail {
        /// Zero-based index into `AppState::installed_addons`.
        addon_index: usize,
    },
}

/// Focusable actions inside [`AddonsPage::Detail`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddonDetailItem {
    /// Execute the addon's `launch_cmd`.
    Launch,
    /// Run `git pull --ff-only` and re-run `install_cmd` if version changed.
    Update,
    /// Run `uninstall_cmd` and remove the addon directory (requires confirmation).
    Uninstall,
}

impl AddonDetailItem {
    /// Ordered list of all addon detail actions.
    pub const ALL: [Self; 3] = [Self::Launch, Self::Update, Self::Uninstall];

    /// Resolves a zero-based index to an [`AddonDetailItem`].
    #[must_use]
    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }
}

/// Active drill-down screen inside the main launcher Library area.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LibraryView {
    /// Top-level app launcher: built-in Moonlight tile plus one tile per installed addon.
    #[default]
    Home,
    /// Moonlight streaming PC selector (`Home -> Moonlight`).
    MoonlightHosts,
    /// Installed Moonlight apps/games on a chosen streaming PC (`Home -> Moonlight -> PC`).
    MoonlightHostApps {
        /// Identifier of the selected [`crate::config::HostConfig`].
        host_id: String,
    },
}

/// Which UI region currently owns controller focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusRegion {
    /// Focus is on one of the top status bar buttons.
    TopBar(TopBarButton),
    /// Focus is on a tile in the main library grid.
    Library {
        /// Zero-based index of the focused tile.
        index: usize,
    },
    /// Focus is inside the fullscreen console Settings view.
    Settings {
        /// Active category in the left rail.
        category: SettingsCategory,
        /// Active pane (category rail vs right-hand content).
        pane: SettingsPane,
    },
}

/// Outcome of attempting to move focus inside a 2D tile grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridMoveResult {
    /// Focus moved to (or stayed at) the given tile index.
    Moved(usize),
    /// Pressing Up on the first row exited the top edge of the grid.
    ExitedTop,
}

/// Computes the next focused tile index in a `cols`-column grid of `count` items.
#[must_use]
pub fn move_grid_focus(index: usize, count: usize, cols: usize, dir: Direction) -> GridMoveResult {
    if count == 0 || cols == 0 {
        return GridMoveResult::ExitedTop;
    }

    let clamped = index.min(count - 1);
    let row = clamped / cols;
    let col = clamped % cols;

    match dir {
        Direction::Left => {
            if col > 0 {
                GridMoveResult::Moved(clamped - 1)
            } else {
                GridMoveResult::Moved(clamped)
            }
        }
        Direction::Right => {
            if col + 1 < cols && clamped + 1 < count {
                GridMoveResult::Moved(clamped + 1)
            } else {
                GridMoveResult::Moved(clamped)
            }
        }
        Direction::Up => {
            if row == 0 {
                GridMoveResult::ExitedTop
            } else {
                GridMoveResult::Moved(clamped - cols)
            }
        }
        Direction::Down => {
            let next_row_start = (row + 1) * cols;
            if next_row_start >= count {
                GridMoveResult::Moved(clamped)
            } else {
                let target = (clamped + cols).min(count - 1);
                GridMoveResult::Moved(target)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_right_advances_within_row() {
        assert_eq!(
            move_grid_focus(1, 9, 4, Direction::Right),
            GridMoveResult::Moved(2)
        );
    }

    #[test]
    fn move_right_stops_at_row_boundary() {
        assert_eq!(
            move_grid_focus(3, 9, 4, Direction::Right),
            GridMoveResult::Moved(3)
        );
    }

    #[test]
    fn move_left_stops_at_row_start() {
        assert_eq!(
            move_grid_focus(4, 9, 4, Direction::Left),
            GridMoveResult::Moved(4)
        );
    }

    #[test]
    fn move_up_from_top_row_exits_top() {
        assert_eq!(
            move_grid_focus(2, 9, 4, Direction::Up),
            GridMoveResult::ExitedTop
        );
    }

    #[test]
    fn move_down_clamps_to_last_item_on_partial_final_row() {
        assert_eq!(
            move_grid_focus(7, 9, 4, Direction::Down),
            GridMoveResult::Moved(8)
        );
    }

    #[test]
    fn empty_grid_exits_top_safely() {
        assert_eq!(
            move_grid_focus(0, 0, 4, Direction::Down),
            GridMoveResult::ExitedTop
        );
    }

    #[test]
    fn top_bar_button_cycles_and_clamps_with_zero_one_and_two_gamepads() {
        assert_eq!(TopBarButton::Settings.next(0), TopBarButton::Power);
        assert_eq!(TopBarButton::Power.next(0), TopBarButton::Settings);
        assert_eq!(TopBarButton::Gamepad(0).clamp(0), TopBarButton::Settings);

        assert_eq!(TopBarButton::Gamepad(0).next(2), TopBarButton::Gamepad(1));
        assert_eq!(TopBarButton::Gamepad(1).next(2), TopBarButton::Settings);
        assert_eq!(TopBarButton::Settings.next(2), TopBarButton::Power);
        assert_eq!(TopBarButton::Power.next(2), TopBarButton::Gamepad(0));
        assert_eq!(TopBarButton::Gamepad(0).prev(2), TopBarButton::Power);
        assert_eq!(TopBarButton::Settings.prev(2), TopBarButton::Gamepad(1));
        assert_eq!(TopBarButton::Gamepad(3).clamp(2), TopBarButton::Gamepad(1));
    }
}
