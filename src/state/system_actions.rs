//! System settings, Moonlight settings, Power & Sleep, and controller state handlers for [`AppState`].

use std::time::{Duration, Instant};

use crate::config::{
    AutoPairDiscoveryMode, BindableAction, ControllerButton, DEFAULT_MOONLIGHT_BIN, HotkeyAction,
    HotkeyBinding, HotkeyGroup, KeyboardKey, Resolution, TrackpadClickAction,
    format_controller_color, step_controller_color,
};
use crate::input::{ControllerLiveState, NavAction, format_hotkey_binding};
use crate::state::navigation::{
    ControllerDetailItem, ControllerRemapItem, FocusRegion, PowerMenuItem, SettingsCategory,
    SettingsPane, SettingsSubPage, StreamingSettingRow, SystemSettingRow,
};
use crate::state::osk::OskTarget;
use crate::state::{
    AppCommand, AppState, ConfirmAction, DisplayModeRow, DropdownKind, DropdownModalState,
    DropdownOption, HostReachability, PendingConfirm, RemapCapture, UpdateModalState,
};
use crate::system::ToolResult;
use crate::system::display::DisplayOutput;
use crate::system::service::SystemEvent;
use crate::system::updater;

const REMAP_CAPTURE_TIMEOUT: Duration = Duration::from_secs(8);

impl AppState {
    /// Records a released [`ControllerButton`] to keep multi-button combo modifier tracking exact.
    pub const fn handle_controller_button_released(&mut self, button: ControllerButton) {
        self.held_gamepad_buttons &= !ControllerLiveState::button_bit(button);
    }

    /// Translates a raw [`ControllerButton`] using `config.controller` (primary bindings +
    /// multi-binding gamepad/combo hotkeys) or captures it when configuring hotkeys.
    ///
    /// Enforces strict non-duplicated bindings: `Start` (`Options`/`Menu`) ONLY toggles Settings
    /// and `Select` (`Share`/`Create`/`View`) ONLY toggles Addons, while bumpers (`L1`/`R1`) stay
    /// strictly for category/page navigation.
    pub fn handle_controller_button(&mut self, button: ControllerButton) {
        let bit = ControllerLiveState::button_bit(button);
        let other_held = self.held_gamepad_buttons & !bit;
        self.held_gamepad_buttons |= bit;

        if let Some(capture) = self.remap_capture.take() {
            if button == ControllerButton::Start && other_held == 0 {
                self.status_banner = Some("Hotkey capture cancelled".to_owned());
                return;
            }
            let modifier = first_held_button(other_held);
            if let Some(mod_btn) = modifier {
                self.capture_hotkey_binding(
                    capture,
                    HotkeyBinding::GamepadCombo {
                        modifier: mod_btn,
                        button,
                    },
                );
            } else if capture.replace_primary
                && let HotkeyAction::Nav(nav_action) = capture.action
            {
                let target_profile = self.remap_profile_id.clone();
                let displaced = self.config.controller.rebind_with_swap_for(
                    target_profile.as_deref(),
                    nav_action,
                    button,
                );
                let glyph = self.glyphs().button_label(button);
                self.status_banner = Some(match displaced {
                    Some(other) => format!(
                        "Bound {} to {glyph} (swapped with {})",
                        nav_action.label(),
                        other.label()
                    ),
                    None => format!("Bound {} to {glyph}", nav_action.label()),
                });
                self.pending_commands.push(AppCommand::SaveConfig);
            } else {
                self.capture_hotkey_binding(capture, HotkeyBinding::Gamepad { button });
            }
            return;
        }

        // Check multi-button combos and extra gamepad hotkeys (system volume/brightness hotkeys
        // work globally, including while OSK is open).
        let active_profile = self.active_controller_profile_key().map(str::to_owned);
        if let Some(matched) = self
            .config
            .controller
            .effective_hotkeys(active_profile.as_deref())
            .match_gamepad(button, other_held)
            && (matched.group() == HotkeyGroup::SystemMedia || self.osk.is_none())
        {
            self.execute_hotkey_action(matched);
            return;
        }

        if self.osk.is_some() {
            self.handle_osk_controller_button(button);
            return;
        }

        let ctrl = &self.config.controller;
        let pkey = active_profile.as_deref();
        let action = if button == ControllerButton::Start {
            Some(NavAction::Menu)
        } else if button == ControllerButton::Select {
            Some(NavAction::ToggleAddons)
        } else if button == ControllerButton::LeftBumper {
            Some(NavAction::LeftShoulder)
        } else if button == ControllerButton::RightBumper {
            Some(NavAction::RightShoulder)
        } else if button == ctrl.effective_button_for(pkey, BindableAction::Confirm) {
            Some(NavAction::Confirm)
        } else if button == ctrl.effective_button_for(pkey, BindableAction::Back) {
            Some(NavAction::Back)
        } else if button == ctrl.effective_button_for(pkey, BindableAction::ContextMenu) {
            Some(NavAction::Backspace)
        } else {
            None
        };

        if let Some(nav) = action {
            self.handle_action(nav);
        }
    }

    /// Processes a keyboard or hardware evdev function key (`Vol+`, `Vol-`, `Mute`, `Bright+`,
    /// `Bright-`, or custom keyboard hotkey). Returns `true` if consumed by hotkey capture or a
    /// configured hotkey binding.
    pub fn handle_keyboard_hotkey(&mut self, key: KeyboardKey, from_hw_evdev: bool) -> bool {
        if let Some(capture) = self.remap_capture.take() {
            if key == KeyboardKey::Escape {
                self.status_banner = Some("Hotkey capture cancelled".to_owned());
                return true;
            }
            self.capture_hotkey_binding(capture, HotkeyBinding::Keyboard { key });
            return true;
        }

        let active_profile = self.active_controller_profile_key().map(str::to_owned);
        let Some(matched) = self
            .config
            .controller
            .effective_hotkeys(active_profile.as_deref())
            .match_keyboard(key)
            .or_else(|| self.config.controller.hotkeys.match_keyboard(key))
        else {
            return false;
        };

        // While typing in the OSK, only hardware media/brightness keys bypass text entry.
        if self.osk.is_some() && !from_hw_evdev && matched.group() != HotkeyGroup::SystemMedia {
            return false;
        }

        self.execute_hotkey_action(matched);
        true
    }

    /// Handles a `DualSense` / `DualShock` trackpad click according to
    /// [`TrackpadClickAction`]. Returns `true` when the caller should toggle mouse cursor
    /// visibility (`TrackpadClickAction::ToggleCursor`).
    pub fn handle_trackpad_click(&mut self) -> bool {
        match self.config.controller.trackpad_click_action {
            TrackpadClickAction::LeftClick | TrackpadClickAction::Confirm => {
                self.handle_action(NavAction::Confirm);
                false
            }
            TrackpadClickAction::ContextMenu => {
                self.handle_action(NavAction::Backspace);
                false
            }
            TrackpadClickAction::ToggleCursor => true,
            TrackpadClickAction::Disabled => false,
        }
    }

    fn capture_hotkey_binding(&mut self, capture: RemapCapture, binding: HotkeyBinding) {
        let target_profile = self.remap_profile_id.clone();
        let added = self.config.controller.add_hotkey_for(
            target_profile.as_deref(),
            capture.action,
            binding,
        );
        let label = format_hotkey_binding(self.glyphs(), binding);
        if added {
            self.status_banner = Some(format!("Added {label} to {}", capture.action.label()));
            self.pending_commands.push(AppCommand::SaveConfig);
        } else {
            self.status_banner = Some(format!(
                "{label} is already bound to {}",
                capture.action.label()
            ));
        }
    }

    fn execute_hotkey_action(&mut self, action: HotkeyAction) {
        match action {
            HotkeyAction::VolumeUp => {
                self.pending_commands.push(AppCommand::StepAudioVolume(5));
            }
            HotkeyAction::VolumeDown => {
                self.pending_commands.push(AppCommand::StepAudioVolume(-5));
            }
            HotkeyAction::ToggleMute => {
                self.pending_commands.push(AppCommand::ToggleAudioMute);
            }
            HotkeyAction::BrightnessUp => {
                self.pending_commands.push(AppCommand::StepBrightness(10));
            }
            HotkeyAction::BrightnessDown => {
                self.pending_commands.push(AppCommand::StepBrightness(-10));
            }
            HotkeyAction::Nav(nav) => {
                let mapped = match nav {
                    BindableAction::Confirm => NavAction::Confirm,
                    BindableAction::Back => NavAction::Back,
                    BindableAction::ContextMenu | BindableAction::OskBackspace => {
                        NavAction::Backspace
                    }
                    BindableAction::OpenAddons => NavAction::ToggleAddons,
                    BindableAction::OpenSettings => NavAction::Menu,
                    BindableAction::OskSpace => NavAction::Space,
                    BindableAction::OskNextLayer => NavAction::LeftShoulder,
                    BindableAction::OskSubmit => NavAction::OskSubmit,
                };
                self.handle_action(mapped);
            }
        }
    }

    fn handle_osk_controller_button(&mut self, button: ControllerButton) {
        let active_profile = self.active_controller_profile_key().map(str::to_owned);
        let pkey = active_profile.as_deref();
        let ctrl = &self.config.controller;
        if button == ctrl.effective_button_for(pkey, BindableAction::Confirm) {
            self.handle_action(NavAction::Confirm);
        } else if button == ctrl.effective_button_for(pkey, BindableAction::Back) {
            self.handle_action(NavAction::Back);
        } else if button == ctrl.effective_button_for(pkey, BindableAction::OskBackspace) {
            self.handle_action(NavAction::Backspace);
        } else if button == ctrl.effective_button_for(pkey, BindableAction::OskSpace) {
            self.handle_action(NavAction::Space);
        } else if button == ControllerButton::LeftTrigger {
            self.handle_action(NavAction::Shift);
        } else if matches!(
            button,
            ControllerButton::RightTrigger | ControllerButton::Start
        ) {
            self.handle_action(NavAction::OskSubmit);
        } else if button == ControllerButton::LeftBumper {
            self.handle_action(NavAction::OskCursorLeft);
        } else if button == ControllerButton::RightBumper {
            self.handle_action(NavAction::OskCursorRight);
        } else if button == ControllerButton::RightThumb {
            if let Some(osk) = self.osk.as_mut()
                && osk.is_masked()
            {
                osk.toggle_reveal();
            }
        } else if button == ctrl.effective_button_for(pkey, BindableAction::OskNextLayer)
            || button == ControllerButton::Select
        {
            self.handle_action(NavAction::LeftShoulder);
        } else if button == ctrl.effective_button_for(pkey, BindableAction::OskSubmit) {
            self.handle_action(NavAction::OskSubmit);
        }
    }

    /// Expires an active button remap capture if its timeout has elapsed.
    pub fn check_remap_timeout(&mut self, now: Instant) {
        if let Some(capture) = &self.remap_capture
            && now >= capture.expires_at
        {
            self.remap_capture = None;
            self.status_banner = Some("Button remap timed out".to_owned());
        }
    }

    /// Applies an asynchronous [`SystemEvent`] from the background Linux system service.
    #[expect(
        clippy::too_many_lines,
        reason = "flat dispatch over all SystemEvent variants"
    )]
    pub fn apply_system_event(&mut self, event: SystemEvent) {
        match event {
            SystemEvent::StatusUpdated(snapshot) => {
                self.status.network_label = snapshot.network_label;
                self.status.bluetooth_powered = snapshot.bluetooth_powered;
                self.status.battery = snapshot.battery;
            }
            SystemEvent::WifiLoaded(res) => {
                let was_scanning = self.system_ui.wifi_scanning
                    || self.status_banner.as_deref() == Some("Scanning Wi-Fi networks...");
                self.system_ui.wifi_scanning = false;
                if let ToolResult::Available(snap) = &res
                    && !snap.powered
                {
                    self.system_ui.wifi_networks_expanded = false;
                }
                if was_scanning {
                    self.status_banner = Some(match &res {
                        ToolResult::Available(snap) if !snap.powered => {
                            "Wi-Fi is turned off".to_owned()
                        }
                        ToolResult::Available(snap) if snap.networks.is_empty() => {
                            "No Wi-Fi networks found".to_owned()
                        }
                        ToolResult::Available(snap) => format!(
                            "Found {} Wi-Fi network{}",
                            snap.networks.len(),
                            if snap.networks.len() == 1 { "" } else { "s" }
                        ),
                        ToolResult::Unavailable(msg) | ToolResult::Error(msg) => {
                            format!("Wi-Fi: {msg}")
                        }
                    });
                }
                self.system_ui.wifi = res;
                self.clamp_settings_and_addons_focus();
            }
            SystemEvent::WifiActionFinished(res) => {
                self.status_banner = Some(match res {
                    Ok(msg) => msg,
                    Err(err) => format!("Wi-Fi error: {err}"),
                });
                self.pending_commands
                    .push(AppCommand::RefreshWifi { rescan: false });
            }
            SystemEvent::BluetoothLoaded(res) => {
                self.system_ui.bluetooth = res;
                self.clamp_settings_and_addons_focus();
            }
            SystemEvent::BluetoothScanFinished(res) => {
                self.system_ui.bluetooth_scanning = false;
                match res {
                    Ok(()) => {
                        if self.status_banner.as_deref()
                            == Some("Scanning for Bluetooth devices...")
                        {
                            self.status_banner = None;
                        }
                    }
                    Err(err) => {
                        self.status_banner = Some(format!("Bluetooth scan failed: {err}"));
                    }
                }
                self.clamp_settings_and_addons_focus();
            }
            SystemEvent::BluetoothActionFinished(res) => {
                self.status_banner = Some(match res {
                    Ok(msg) => msg,
                    Err(err) => format!("Bluetooth error: {err}"),
                });
                self.pending_commands.push(AppCommand::RefreshBluetooth);
            }
            SystemEvent::BluetoothHuntingChanged(hunting) => {
                self.system_ui.bluetooth_hunting = hunting;
            }
            SystemEvent::BluetoothPairingWindowChanged(until) => {
                self.system_ui.bluetooth_pairing_window_until = until;
            }
            SystemEvent::BluetoothPairingBusy(busy) => {
                self.system_ui.bluetooth_pairing_busy = busy;
            }
            SystemEvent::BluetoothAutoPaired { mac, name } => {
                let upper = mac.to_ascii_uppercase();
                if !self
                    .config
                    .bluetooth
                    .known_controllers
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(&upper))
                {
                    self.config.bluetooth.known_controllers.push(upper);
                    self.pending_commands.push(AppCommand::SaveConfig);
                }
                self.status_banner = Some(format!("Paired & Connected: {name}"));
                self.pending_commands.push(AppCommand::RefreshBluetooth);
            }
            SystemEvent::LocaleActionFinished(res) => {
                self.status_banner = Some(match res {
                    Ok(msg) => msg,
                    Err(err) => format!("Locale error: {err}"),
                });
            }
            SystemEvent::NetworkTestProgress(stage) => {
                self.system_ui.network_testing = true;
                self.system_ui.network_test_progress = Some(stage);
            }
            SystemEvent::NetworkTestFinished(report) => {
                self.system_ui.network_testing = false;
                self.system_ui.network_test_progress = None;
                let summary = format!(
                    "Network test complete: {} ({})",
                    report.quality.label(),
                    report.target_label
                );
                self.system_ui.network_test_report = Some(report);
                self.status_banner = Some(summary);
            }
            SystemEvent::ControllersHwUpdated(ctrls) => {
                self.system_ui.controllers_hw = ctrls;
                self.prune_session_ui_control_ids();
                self.clamp_settings_and_addons_focus();
            }
            SystemEvent::ControllerLedError(msg) => {
                self.status_banner = Some(msg);
            }
            SystemEvent::DeviceNetworkInfoLoaded(info) => {
                let was_manual_refresh =
                    self.status_banner.as_deref() == Some("Refreshing device network info...");
                self.system_ui.device_network_info = Some(info);
                if was_manual_refresh {
                    self.status_banner = Some("Device network info refreshed".to_owned());
                }
            }
            SystemEvent::SshStatusLoaded(res) => {
                self.system_ui.ssh_status = res;
            }
            SystemEvent::SshActionFinished(res) => {
                self.system_ui.ssh_busy = false;
                match res {
                    Ok(status) => {
                        self.system_ui.ssh_status = ToolResult::Available(status);
                        self.status_banner = Some(if status.active {
                            if let Some(ip) = self
                                .system_ui
                                .device_network_info
                                .as_ref()
                                .and_then(crate::system::wifi::DeviceNetworkInfo::primary_ipv4)
                            {
                                format!("SSH server enabled (ssh {ip})")
                            } else {
                                "SSH server enabled".to_owned()
                            }
                        } else {
                            "SSH server disabled".to_owned()
                        });
                    }
                    Err(err) => {
                        self.status_banner = Some(format!("SSH error: {err}"));
                        self.pending_commands.push(AppCommand::RefreshSshStatus);
                    }
                }
            }
            SystemEvent::ResourcesLoaded(snapshot) => {
                let was_manual =
                    self.status_banner.as_deref() == Some("Refreshing resource monitor...");
                self.system_ui.resources = Some(snapshot);
                if was_manual {
                    self.status_banner = Some("Resource monitor refreshed".to_owned());
                }
                self.clamp_settings_and_addons_focus();
            }
            SystemEvent::DisplayLoaded {
                outputs,
                brightness,
            } => {
                self.system_ui.display_mode_rows = flatten_display_modes(&outputs);
                if let ToolResult::Available(list) = &outputs {
                    if !self.system_ui.display_mode_restored {
                        self.system_ui.display_mode_restored = true;
                        if let Some(output_name) = self.config.display.output.as_deref()
                            && list.iter().any(|o| o.enabled && o.name == output_name)
                        {
                            self.system_ui.selected_display_output = Some(output_name.to_owned());
                        }
                        if let Some((out_name, mode_arg)) =
                            pick_restorable_display_mode(list, &self.config.display)
                        {
                            self.pending_commands.push(AppCommand::ApplyDisplayMode {
                                output: out_name,
                                mode_arg,
                            });
                        }
                    }
                    let current_valid = self
                        .system_ui
                        .selected_display_output
                        .as_deref()
                        .is_some_and(|name| list.iter().any(|o| o.enabled && o.name == name));
                    if !current_valid {
                        self.system_ui.selected_display_output = list
                            .iter()
                            .find(|o| o.enabled)
                            .or_else(|| list.first())
                            .map(|o| o.name.clone());
                    }
                }
                self.system_ui.display_outputs = outputs;
                self.system_ui.brightness_percent = brightness;
                self.clamp_settings_and_addons_focus();
            }
            SystemEvent::DisplayActionFinished(res) => {
                self.status_banner = Some(match res {
                    Ok(msg) => msg,
                    Err(err) => format!("Display error: {err}"),
                });
                self.pending_commands.push(AppCommand::RefreshDisplay);
            }
            SystemEvent::AudioLoaded(res) => {
                let was_manual_refresh =
                    self.status_banner.as_deref() == Some("Refreshing audio devices...");
                let sink_count = match &res {
                    ToolResult::Available(snap) => Some(snap.sinks.len()),
                    ToolResult::Unavailable(_) | ToolResult::Error(_) => None,
                };
                self.system_ui.audio = res;
                if was_manual_refresh {
                    self.status_banner = Some(match sink_count {
                        Some(0) => "Audio refreshed — no output devices found".to_owned(),
                        Some(1) => "Audio refreshed — 1 output device found".to_owned(),
                        Some(n) => format!("Audio refreshed — {n} output devices found"),
                        None => "Audio devices refreshed".to_owned(),
                    });
                }
                self.clamp_settings_and_addons_focus();
            }
            SystemEvent::AudioActionFinished(res) => {
                self.system_ui.audio_recovery_busy = false;
                self.status_banner = Some(match res {
                    Ok(msg) => msg,
                    Err(err) => format!("Audio error: {err}"),
                });
                self.pending_commands.push(AppCommand::RefreshAudio);
            }
            SystemEvent::AudioDiagnosticsFinished(report) => {
                self.system_ui.audio_diagnostics_running = false;
                let (fails, warns, _) = report.summary_counts();
                self.system_ui.audio_diagnostics_report = Some(report);
                self.status_banner = Some(if fails > 0 {
                    format!("Audio diagnostics: {fails} failure(s), {warns} warning(s)")
                } else if warns > 0 {
                    format!("Audio diagnostics: {warns} warning(s)")
                } else {
                    "Audio diagnostics passed".to_owned()
                });
                self.clamp_settings_and_addons_focus();
            }
            SystemEvent::PowerActionFinished(res) => {
                self.status_banner = Some(match res {
                    Ok(msg) => msg,
                    Err(err) => format!("Power action failed: {err}"),
                });
            }
            SystemEvent::UpdateCheckFinished { manual, result } => {
                self.apply_update_check_finished(manual, result);
            }
            SystemEvent::UpdateProgress(stage) => {
                if let Some(modal) = self.update_modal.as_mut() {
                    modal.progress = Some(stage.clone());
                }
                self.status_banner = Some(stage);
            }
            SystemEvent::UpdateInstallFinished(result) => match result {
                Ok(()) => {
                    let release = self
                        .update_modal
                        .as_ref()
                        .map(|m| m.release.clone())
                        .or_else(|| self.available_update.clone());
                    if let Some(rel) = release {
                        self.available_update = None;
                        self.pending_restart_release = Some(rel.clone());
                        self.update_modal = Some(UpdateModalState {
                            release: rel,
                            update_focused: true,
                            progress: None,
                            restart_ready: true,
                        });
                        self.status_banner =
                            Some("Update finished — restart Docked to apply".to_owned());
                    } else {
                        self.update_modal = None;
                        self.status_banner =
                            Some("Update installed — restart Docked to apply".to_owned());
                    }
                }
                Err(err) => {
                    self.update_modal = None;
                    self.status_banner = Some(format!("Update failed: {err}"));
                }
            },
        }
    }

    fn apply_update_check_finished(
        &mut self,
        manual: bool,
        result: Result<updater::ReleaseInfo, String>,
    ) {
        self.checking_updates = false;
        let current = updater::current_version();
        match result {
            Ok(release) if release.version > current => {
                if self.status_banner.as_deref() == Some("Checking for updates...") {
                    self.status_banner = None;
                }
                self.available_update = Some(release.clone());
                self.update_modal = Some(UpdateModalState {
                    release,
                    update_focused: true,
                    progress: None,
                    restart_ready: false,
                });
            }
            Ok(_) => {
                self.available_update = None;
                if manual {
                    self.status_banner = Some(format!("You are up to date ({})", current.to_tag()));
                }
            }
            Err(err) => {
                if manual {
                    self.status_banner = Some(format!("Update check failed: {err}"));
                } else {
                    tracing::debug!("Startup update check skipped/offline: {err}");
                }
            }
        }
    }

    /// Returns the exact floating-point refresh rate in Hz of the active Wayland display, if known.
    #[must_use]
    pub fn active_display_refresh_hz(&self) -> Option<f32> {
        let ToolResult::Available(outputs) = &self.system_ui.display_outputs else {
            return None;
        };
        for out in outputs.iter().filter(|o| o.enabled) {
            if let Some(mode) = out.modes.iter().find(|m| m.current) {
                let hz = mode.refresh_hz_f32();
                if hz > 0.0 {
                    return Some(hz);
                }
            }
        }
        None
    }

    /// Returns the currently active Wayland display `(width, height, refresh_hz)` if known.
    #[must_use]
    pub fn active_display_mode(&self) -> Option<(u32, u32, u32)> {
        let ToolResult::Available(outputs) = &self.system_ui.display_outputs else {
            return None;
        };
        for out in outputs.iter().filter(|o| o.enabled) {
            if let Some(mode) = out.modes.iter().find(|m| m.current) {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "refresh rate is a small positive value clamped to 10..=480"
                )]
                let hz = mode
                    .refresh_hz
                    .parse::<f32>()
                    .map_or(60, |v| v.round().clamp(10.0, 480.0) as u32);
                return Some((mode.width, mode.height, hz));
            }
        }
        None
    }

    /// Returns pre-flattened display mode entries cached on [`SystemUiState`].
    #[must_use]
    pub fn display_mode_entries(&self) -> &[DisplayModeRow] {
        &self.system_ui.display_mode_rows
    }

    /// Returns whether an update installation is currently in progress.
    #[must_use]
    pub fn is_update_installing(&self) -> bool {
        self.update_modal
            .as_ref()
            .is_some_and(|m| m.progress.is_some())
    }

    /// Returns whether the user is actively managing or scanning Bluetooth devices inside
    /// `Settings -> Controllers & Bluetooth` (so background discovery pauses only while the
    /// manual device drawer or manual scan is open, never blocking auto-search when disconnecting
    /// the last controller from Controller Detail).
    #[must_use]
    pub fn is_bluetooth_manual_ui_active(&self) -> bool {
        matches!(
            self.focus,
            FocusRegion::Settings {
                category: SettingsCategory::ControllersAndBluetooth,
                ..
            }
        ) && (self.system_ui.bluetooth_scanning || self.system_ui.bluetooth_devices_expanded)
    }

    /// Builds the ordered focusable rows for [`SettingsCategory::Streaming`].
    #[must_use]
    pub fn streaming_rows(&self) -> Vec<StreamingSettingRow> {
        let mut rows = Vec::with_capacity(self.config.hosts.len() + 30);
        rows.push(StreamingSettingRow::AddHost);
        for idx in 0..self.config.hosts.len() {
            rows.push(StreamingSettingRow::Host(idx));
        }
        rows.push(StreamingSettingRow::Resolution);
        if self.config.stream.resolution == Resolution::Custom {
            rows.push(StreamingSettingRow::CustomResolution);
        }
        rows.extend([
            StreamingSettingRow::FrameRate,
            StreamingSettingRow::AutoBitrate,
            StreamingSettingRow::Bitrate,
            StreamingSettingRow::VideoCodec,
            StreamingSettingRow::VideoDecoder,
            StreamingSettingRow::DisplayMode,
            StreamingSettingRow::Hdr,
            StreamingSettingRow::Yuv444,
            StreamingSettingRow::Vsync,
            StreamingSettingRow::FramePacing,
            StreamingSettingRow::GameOptimizations,
            StreamingSettingRow::PerformanceOverlay,
            StreamingSettingRow::AudioConfig,
            StreamingSettingRow::MuteHostSpeakers,
            StreamingSettingRow::MuteOnFocusLoss,
            StreamingSettingRow::QuitAppAfter,
            StreamingSettingRow::MultiController,
            StreamingSettingRow::SwapFaceButtons,
            StreamingSettingRow::CaptureSysKeys,
            StreamingSettingRow::AbsoluteMouseMode,
            StreamingSettingRow::SwapMouseButtons,
            StreamingSettingRow::ReverseScrollDirection,
            StreamingSettingRow::TouchscreenTrackpad,
            StreamingSettingRow::BackgroundGamepad,
            StreamingSettingRow::KeepAwake,
            StreamingSettingRow::StreamHealthPreChecks,
        ]);
        if self.config.stream_health.pre_stream_checks {
            rows.push(StreamingSettingRow::StreamHealthPreWarnings);
        }
        rows.push(StreamingSettingRow::StreamHealthPostAnalysis);
        if self.config.stream_health.post_stream_analysis {
            rows.push(StreamingSettingRow::StreamHealthPostAlerts);
        }
        rows.extend([
            StreamingSettingRow::StreamHealthRunCheck,
            StreamingSettingRow::StreamHealthViewLastReport,
            StreamingSettingRow::MoonlightBinary,
            StreamingSettingRow::ResetDefaults,
        ]);
        rows
    }

    /// Returns all currently enabled `wlr-randr` display outputs.
    #[must_use]
    pub fn enabled_display_outputs(&self) -> Vec<&DisplayOutput> {
        let ToolResult::Available(outputs) = &self.system_ui.display_outputs else {
            return Vec::new();
        };
        outputs.iter().filter(|o| o.enabled).collect()
    }

    /// Returns the currently selected display output in `Settings -> Display & Audio`.
    #[must_use]
    pub fn active_display_output(&self) -> Option<&DisplayOutput> {
        let enabled = self.enabled_display_outputs();
        if enabled.is_empty() {
            return None;
        }
        if let Some(name) = self.system_ui.selected_display_output.as_deref()
            && let Some(found) = enabled.iter().copied().find(|o| o.name == name)
        {
            return Some(found);
        }
        enabled.first().copied()
    }

    /// Returns how many display dropdown rows are rendered (`Output`, `Resolution`, `Refresh Rate`).
    #[must_use]
    pub fn display_dropdown_row_count(&self) -> usize {
        if !matches!(self.system_ui.display_outputs, ToolResult::Available(_)) {
            return 1;
        }
        let enabled = self.enabled_display_outputs();
        let Some(output) = self.active_display_output() else {
            return 1;
        };
        let output_row = usize::from(enabled.len() > 1);
        let res_row = 1;
        let refresh_row = output.current_mode().map_or(0, |m| {
            usize::from(output.refresh_rates_for(m.width, m.height).len() > 1)
        });
        output_row + res_row + refresh_row
    }

    /// Closes the active dropdown picker modal without applying changes.
    pub fn close_dropdown_modal(&mut self) {
        self.dropdown_modal = None;
        self.topbar_gamepad_target = None;
        self.clamp_settings_and_addons_focus();
    }

    /// Applies the chosen option inside [`Self::dropdown_modal`] and closes it.
    #[expect(
        clippy::too_many_lines,
        reason = "flat dispatch over all DropdownKind variants"
    )]
    pub fn select_dropdown_option(&mut self, index: usize) {
        let Some(modal) = self.dropdown_modal.take() else {
            return;
        };
        let Some(chosen) = modal.options.get(index) else {
            return;
        };

        match modal.kind {
            DropdownKind::DisplayOutput => {
                self.system_ui.selected_display_output = Some(chosen.value.clone());
                self.config.display.output = Some(chosen.value.clone());
                self.status_banner = Some(format!("Selected display {}", chosen.label));
                self.pending_commands.push(AppCommand::SaveConfig);
                self.clamp_settings_and_addons_focus();
            }
            DropdownKind::DisplayResolution => {
                let Some(output) = self.active_display_output().cloned() else {
                    return;
                };
                let Some((w_str, h_str)) = chosen.value.split_once('x') else {
                    return;
                };
                let (Ok(w), Ok(h)) = (w_str.parse::<u32>(), h_str.parse::<u32>()) else {
                    return;
                };
                let preferred_hz = output
                    .current_mode()
                    .map(crate::system::display::DisplayMode::refresh_hz_f32);
                if let Some(best) = output.pick_best_mode_for_resolution(w, h, preferred_hz) {
                    let mode_arg = best.mode_arg();
                    self.config.display.output = Some(output.name.clone());
                    self.config.display.mode = Some(mode_arg.clone());
                    self.status_banner =
                        Some(format!("Applying {} on {}...", best.label(), output.name));
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::ApplyDisplayMode {
                        output: output.name,
                        mode_arg,
                    });
                }
            }
            DropdownKind::DisplayRefreshRate => {
                let Some(output) = self.active_display_output().cloned() else {
                    return;
                };
                let Some(cur) = output.current_mode() else {
                    return;
                };
                let mode_arg = format!("{}x{}@{}", cur.width, cur.height, chosen.value);
                self.config.display.output = Some(output.name.clone());
                self.config.display.mode = Some(mode_arg.clone());
                self.status_banner = Some(format!(
                    "Applying {}x{} @ {} on {}...",
                    cur.width, cur.height, chosen.label, output.name
                ));
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands.push(AppCommand::ApplyDisplayMode {
                    output: output.name,
                    mode_arg,
                });
            }
            DropdownKind::RemapProfile => {
                self.pending_confirm = None;
                if chosen.value.is_empty() {
                    self.remap_profile_id = None;
                    self.status_banner = Some("Editing Global Default mappings".to_owned());
                } else {
                    self.remap_profile_id = Some(chosen.value.clone());
                    self.status_banner = Some(format!("Editing mappings for {}", chosen.label));
                }
            }
            DropdownKind::NetworkTestTarget => {
                self.pending_confirm = None;
                if chosen.value.is_empty() {
                    self.system_ui.network_test_target_host_id = None;
                    self.status_banner =
                        Some("Network test target: Internet (Download & Upload)".to_owned());
                } else {
                    self.system_ui.network_test_target_host_id = Some(chosen.value.clone());
                    self.status_banner = Some(format!("Network test target: {}", chosen.label));
                }
            }
            DropdownKind::GamepadActions => {
                let Some(entry) = self.topbar_gamepad_target.take() else {
                    return;
                };
                self.pending_confirm = None;
                match chosen.value.as_str() {
                    "settings" => {
                        self.clear_remap_capture_if_active();
                        self.remap_profile_id = None;
                        self.remap_from_controller_detail = false;
                        self.controller_detail_id = Some(entry.profile_key);
                        self.settings_sub_page = SettingsSubPage::ControllerDetail;
                        self.power_origin = crate::state::PowerOrigin::Settings;
                        self.focus = FocusRegion::Settings {
                            category: SettingsCategory::ControllersAndBluetooth,
                            pane: SettingsPane::Content { index: 0 },
                        };
                        self.pending_commands.push(AppCommand::RefreshBluetooth);
                        self.pending_commands
                            .push(AppCommand::UpdateBluetoothContext);
                    }
                    "disconnect" => {
                        if let Some(mac) = entry.bt_mac {
                            self.status_banner =
                                Some(format!("Disconnecting {}...", entry.display_name));
                            self.pending_commands
                                .push(AppCommand::DisconnectBluetooth { mac });
                            self.return_to_library();
                        } else {
                            self.status_banner = Some(format!(
                                "{} is not connected over Bluetooth",
                                entry.display_name
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Resolves the currently selected paired PC for Network Diagnostics (`None` = Internet).
    #[must_use]
    pub fn active_network_test_host(&self) -> Option<&crate::config::HostConfig> {
        let id = self.system_ui.network_test_target_host_id.as_deref()?;
        self.config
            .hosts
            .iter()
            .find(|h| h.id == id && !self.unpaired_hosts.contains(&h.id))
    }

    /// Builds selectable Network Diagnostics targets: pure Internet (download & upload) plus
    /// every paired Moonlight streaming PC.
    #[must_use]
    pub fn network_test_target_choices(&self) -> Vec<DropdownOption> {
        let active_id = self.active_network_test_host().map(|h| h.id.as_str());
        let mut options = Vec::with_capacity(self.config.hosts.len() + 1);
        options.push(DropdownOption {
            label: "Internet (Download & Upload)".to_owned(),
            subtitle: Some(
                "Pure internet speed, latency, jitter & packet loss (1.1.1.1)".to_owned(),
            ),
            value: String::new(),
            active: active_id.is_none(),
        });
        for host in &self.config.hosts {
            if self.unpaired_hosts.contains(&host.id) {
                continue;
            }
            options.push(DropdownOption {
                label: host.name.clone(),
                subtitle: Some(format!("Paired PC • {}", host.address)),
                value: host.id.clone(),
                active: active_id == Some(host.id.as_str()),
            });
        }
        options
    }

    fn step_network_test_target(&mut self, forward: bool) {
        let options = self.network_test_target_choices();
        if options.len() <= 1 {
            return;
        }
        let cur = options.iter().position(|o| o.active).unwrap_or(0);
        let next = if forward {
            (cur + 1) % options.len()
        } else {
            (cur + options.len() - 1) % options.len()
        };
        let chosen = &options[next];
        if chosen.value.is_empty() {
            self.system_ui.network_test_target_host_id = None;
            self.status_banner =
                Some("Network test target: Internet (Download & Upload)".to_owned());
        } else {
            self.system_ui.network_test_target_host_id = Some(chosen.value.clone());
            self.status_banner = Some(format!("Network test target: {}", chosen.label));
        }
    }

    /// Builds selectable mapping profile options (`Global Default` plus all connected and saved
    /// controllers) for the `Hotkeys & Button Remapping` profile picker.
    #[must_use]
    pub fn remap_profile_choices(&self) -> Vec<DropdownOption> {
        let mut options = Vec::new();
        let mut seen: Vec<String> = Vec::new();

        options.push(DropdownOption {
            label: "Global Default".to_owned(),
            subtitle: Some("Applies to all controllers without custom mappings".to_owned()),
            value: String::new(),
            active: self.remap_profile_id.is_none(),
        });

        for hw in &self.system_ui.controllers_hw {
            let key = hw
                .mac
                .as_deref()
                .unwrap_or(hw.id.as_str())
                .trim()
                .to_ascii_uppercase();
            if key.is_empty() || seen.contains(&key) {
                continue;
            }
            seen.push(key.clone());
            let label = self.remap_profile_display_name(&key);
            let mode = if self.config.controller.has_custom_mappings(&key) {
                "Custom mappings"
            } else {
                "Inheriting Global Default"
            };
            options.push(DropdownOption {
                label,
                subtitle: Some(format!("Player {} • {key} • {mode}", hw.player_slot + 1)),
                value: key.clone(),
                active: self
                    .remap_profile_id
                    .as_deref()
                    .is_some_and(|cur| cur.eq_ignore_ascii_case(&key)),
            });
        }

        if let Some(gp) = &self.active_gamepad
            && let Some(raw_key) = gp.profile_key.as_deref()
        {
            let key = raw_key.trim().to_ascii_uppercase();
            if !key.is_empty() && !seen.contains(&key) {
                seen.push(key.clone());
                let label = self.remap_profile_display_name(&key);
                let mode = if self.config.controller.has_custom_mappings(&key) {
                    "Custom mappings"
                } else {
                    "Inheriting Global Default"
                };
                options.push(DropdownOption {
                    label,
                    subtitle: Some(format!("Active Controller • {key} • {mode}")),
                    value: key.clone(),
                    active: self
                        .remap_profile_id
                        .as_deref()
                        .is_some_and(|cur| cur.eq_ignore_ascii_case(&key)),
                });
            }
        }

        for (key, profile) in &self.config.controller.profiles {
            if seen.contains(key) {
                continue;
            }
            seen.push(key.clone());
            let label = profile
                .custom_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map_or_else(|| key.clone(), str::to_owned);
            let mode = if profile.has_custom_mappings() {
                "Saved Controller • Custom mappings"
            } else {
                "Saved Controller • Inheriting Global Default"
            };
            options.push(DropdownOption {
                label,
                subtitle: Some(format!("{key} • {mode}")),
                value: key.clone(),
                active: self
                    .remap_profile_id
                    .as_deref()
                    .is_some_and(|cur| cur.eq_ignore_ascii_case(key)),
            });
        }

        if let Some(cur_key) = self.remap_profile_id.as_deref() {
            let norm = cur_key.trim().to_ascii_uppercase();
            if !norm.is_empty() && !seen.contains(&norm) {
                let label = self.remap_profile_display_name(&norm);
                options.push(DropdownOption {
                    label,
                    subtitle: Some(format!("{norm} • Selected controller")),
                    value: norm,
                    active: true,
                });
            }
        }

        options
    }

    fn step_remap_profile(&mut self, forward: bool) {
        let options = self.remap_profile_choices();
        if options.len() <= 1 {
            return;
        }
        let cur = options.iter().position(|o| o.active).unwrap_or(0);
        let next = if forward {
            (cur + 1) % options.len()
        } else {
            (cur + options.len() - 1) % options.len()
        };
        self.pending_confirm = None;
        let chosen = &options[next];
        if chosen.value.is_empty() {
            self.remap_profile_id = None;
            self.status_banner = Some("Editing Global Default mappings".to_owned());
        } else {
            self.remap_profile_id = Some(chosen.value.clone());
            self.status_banner = Some(format!("Editing mappings for {}", chosen.label));
        }
    }

    /// Number of focusable informational cards shown above Refresh inside `DeviceNetworkInfo`.
    #[must_use]
    pub fn device_network_info_card_count(&self) -> usize {
        self.system_ui
            .device_network_info
            .as_ref()
            .map_or(1, |info| 1 + info.interfaces.len().max(1))
    }

    /// Number of focusable informational cards shown above Refresh inside `ResourceMonitor`.
    #[must_use]
    pub fn resource_monitor_card_count(&self) -> usize {
        self.system_ui
            .resources
            .as_ref()
            .map_or(1, |snap| 4 + snap.storage.len().max(1))
    }

    /// Number of focusable report cards shown above the 3 recovery/rerun actions inside
    /// `SettingsSubPage::AudioTroubleshooting`.
    #[must_use]
    pub fn audio_troubleshooting_card_count(&self) -> usize {
        self.system_ui
            .audio_diagnostics_report
            .as_ref()
            .map_or(1, |rep| {
                // Summary/log card + 1 card per check item.
                1 + rep.items.len()
            })
    }

    /// Number of focusable report cards shown above action buttons inside
    /// `SettingsSubPage::StreamHealthCheck`.
    #[must_use]
    pub fn stream_health_check_card_count(&self) -> usize {
        self.system_ui
            .last_flight_check
            .as_ref()
            .map_or(1, |rep| 1 + rep.findings.len())
    }

    /// Number of focusable action buttons below report cards inside
    /// `SettingsSubPage::StreamHealthCheck` (`1` normally, `2` when 1-click FPS match applies).
    #[must_use]
    pub fn stream_health_check_action_count(&self) -> usize {
        let has_fps_fix = self
            .system_ui
            .last_flight_check
            .as_ref()
            .is_some_and(|rep| rep.suggested_match_fps.is_some());
        1 + usize::from(has_fps_fix)
    }

    /// Number of focusable report cards shown above the bottom action inside
    /// `SettingsSubPage::LastStreamReport`.
    #[must_use]
    pub fn last_stream_report_card_count(&self) -> usize {
        self.system_ui.last_stream_report.as_ref().map_or(1, |rep| {
            // Summary/log card + optional metrics card + 1 card per finding.
            1 + usize::from(rep.stats.is_some()) + rep.findings.len()
        })
    }

    /// Row index of `Run Audio Diagnostics` inside `Settings -> Display & Audio`.
    #[must_use]
    pub fn audio_diagnostics_row_index(&self) -> usize {
        self.audio_row_count().saturating_sub(1)
    }

    /// Number of focusable rows in `Settings -> Network` before the `WI-FI` section starts.
    #[must_use]
    pub fn network_pre_wifi_item_count(&self) -> usize {
        // 0=Active Network card, 1=Device IP & MAC, 2=Test Target, 3=Run Network Test,
        // optional 4=Latest Test Results card.
        4 + usize::from(self.system_ui.network_test_report.is_some())
    }

    /// Returns the number of focusable rows in the active Settings right pane.
    #[must_use]
    pub fn settings_content_item_count(&self, category: SettingsCategory) -> usize {
        match self.settings_sub_page {
            SettingsSubPage::AddHost => self.discovered_hosts.len() + 2,
            SettingsSubPage::HostDetail { .. } => {
                crate::state::navigation::HostDetailItem::ALL.len()
            }
            SettingsSubPage::ControllerRemap => ControllerRemapItem::COUNT,
            SettingsSubPage::HotkeyDetail { action } => self.hotkey_detail_item_count(action),
            SettingsSubPage::ControllerDetail => ControllerDetailItem::ALL.len(),
            SettingsSubPage::DeviceNetworkInfo => self.device_network_info_card_count() + 1,
            SettingsSubPage::ResourceMonitor => self.resource_monitor_card_count() + 1,
            SettingsSubPage::AudioTroubleshooting => self.audio_troubleshooting_card_count() + 3,
            SettingsSubPage::StreamHealthCheck => {
                self.stream_health_check_card_count() + self.stream_health_check_action_count()
            }
            SettingsSubPage::LastStreamReport => self.last_stream_report_card_count() + 1,
            SettingsSubPage::AddonDetail { .. } => {
                crate::state::navigation::AddonDetailItem::ALL.len()
            }
            SettingsSubPage::None => match category {
                SettingsCategory::Streaming => self.streaming_rows().len(),
                SettingsCategory::DisplayAndAudio => self.display_audio_item_count(),
                SettingsCategory::Network => self.network_item_count(),
                SettingsCategory::ControllersAndBluetooth => self.controllers_bt_item_count(),
                SettingsCategory::Addons => self.installed_addons.len() + 1,
                SettingsCategory::System => SystemSettingRow::ALL.len(),
                SettingsCategory::Power => PowerMenuItem::ALL.len(),
            },
        }
    }

    /// Returns the number of focusable rows in `SettingsSubPage::HotkeyDetail`.
    #[must_use]
    pub fn hotkey_detail_item_count(&self, action: HotkeyAction) -> usize {
        let primary_row = usize::from(matches!(action, HotkeyAction::Nav(_)));
        let binding_rows = self
            .config
            .controller
            .effective_hotkeys(self.remap_profile_id.as_deref())
            .list(action)
            .len();
        // Row 0: Add Hotkey + optional primary remap row + bindings (or 1 tip card) + Reset row.
        1 + primary_row + binding_rows.max(1) + 1
    }

    fn audio_row_count(&self) -> usize {
        match &self.system_ui.audio {
            // 0=Volume, 1=Mute, 2=Test Audio, 3..3+sinks.max(1)=Sinks (or empty notice),
            // + Refresh Audio Devices + Run Audio Diagnostics.
            ToolResult::Available(snap) => 5 + snap.sinks.len().max(1),
            // 0=Unavailable notice, 1=Refresh Audio Devices, 2=Run Audio Diagnostics.
            ToolResult::Unavailable(_) | ToolResult::Error(_) => 3,
        }
    }

    fn display_audio_item_count(&self) -> usize {
        let audio_rows = self.audio_row_count();
        let ui_scale_row = 1;
        let brightness_row = usize::from(self.system_ui.brightness_percent.is_some());
        let display_rows = self.display_dropdown_row_count();
        audio_rows + ui_scale_row + brightness_row + display_rows
    }

    /// Returns the number of focusable rows in the `WI-FI` section of `Settings -> Network`.
    #[must_use]
    pub fn wifi_section_item_count(&self) -> usize {
        match &self.system_ui.wifi {
            ToolResult::Available(snap) => {
                if self.system_ui.wifi_networks_expanded {
                    // 0=Wi-Fi toggle, 1=Hide Networks, 2=Rescan, 3=Disconnect, 4..=networks
                    snap.networks.len() + 4
                } else {
                    // 0=Wi-Fi toggle, 1=Show Networks
                    2
                }
            }
            ToolResult::Unavailable(_) | ToolResult::Error(_) => 1,
        }
    }

    fn network_item_count(&self) -> usize {
        let pre_wifi = self.network_pre_wifi_item_count();
        let wifi_rows = self.wifi_section_item_count();
        let wol_rows = self.config.hosts.len().max(1);
        pre_wifi + wifi_rows + wol_rows
    }

    /// Returns the number of focusable rows in the `BLUETOOTH` section of `Controllers & Bluetooth`.
    #[must_use]
    pub fn bluetooth_section_item_count(&self) -> usize {
        match &self.system_ui.bluetooth {
            ToolResult::Available(snap) => {
                if self.system_ui.bluetooth_devices_expanded {
                    // 0=Bluetooth toggle, 1=Hide Devices, 2=Scan, 3..3+devs=devices,
                    // 3+devs=AutoConnect, 4+devs=AutoPair
                    snap.devices.len() + 5
                } else {
                    // 0=Bluetooth toggle, 1=Show Devices, 2=AutoConnect, 3=AutoPair
                    4
                }
            }
            // 0=Unavailable, 1=AutoConnect, 2=AutoPair
            ToolResult::Unavailable(_) | ToolResult::Error(_) => 3,
        }
    }

    fn controllers_bt_item_count(&self) -> usize {
        let bt_rows = self.bluetooth_section_item_count();
        let hw_rows = self.system_ui.controllers_hw.len();
        bt_rows + hw_rows + 8 // TestController + ButtonPrompts + HdmiCec + AutoHideCursor + TrackpadClick + LightbarMode + SwapConfirmBack + Hotkeys
    }

    #[expect(
        clippy::too_many_lines,
        reason = "flat dispatch over active SettingsSubPage and SettingsCategory content rows"
    )]
    pub(super) fn activate_settings_content(&mut self, category: SettingsCategory, index: usize) {
        match self.settings_sub_page {
            SettingsSubPage::AddHost => {
                let nearby_count = self.discovered_hosts.len();
                if index < nearby_count {
                    if let Some(addr) = self.discovered_hosts.get(index).map(|d| d.address.clone())
                    {
                        self.add_and_pair_discovered_host(&addr);
                    }
                } else if index == nearby_count {
                    self.open_osk(OskTarget::NewHostAddress);
                } else if index == nearby_count + 1 {
                    self.status_banner =
                        Some("Scanning local network for streaming PCs...".to_owned());
                    self.pending_commands.push(AppCommand::StartHostDiscovery);
                }
            }
            SettingsSubPage::HostDetail { host_index } => {
                self.activate_host_detail_item(host_index, index);
            }
            SettingsSubPage::ControllerRemap => self.activate_controller_remap_item(index),
            SettingsSubPage::HotkeyDetail { action } => {
                self.activate_hotkey_detail_item(action, index);
            }
            SettingsSubPage::ControllerDetail => {
                self.activate_controller_detail_item(index, true);
            }
            SettingsSubPage::DeviceNetworkInfo => {
                if index == self.device_network_info_card_count() {
                    self.status_banner = Some("Refreshing device network info...".to_owned());
                    self.pending_commands
                        .push(AppCommand::RefreshDeviceNetworkInfo);
                }
            }
            SettingsSubPage::ResourceMonitor => {
                if index == self.resource_monitor_card_count() {
                    self.status_banner = Some("Refreshing resource monitor...".to_owned());
                    self.pending_commands.push(AppCommand::RefreshResources {
                        include_storage: true,
                    });
                }
            }
            SettingsSubPage::AudioTroubleshooting => {
                let cards = self.audio_troubleshooting_card_count();
                if index == cards {
                    if !self.system_ui.audio_diagnostics_running {
                        self.system_ui.audio_diagnostics_running = true;
                        self.status_banner = Some("Running audio diagnostics...".to_owned());
                        self.pending_commands.push(AppCommand::RunAudioDiagnostics);
                    }
                } else if index == cards + 1 {
                    if !self.system_ui.audio_recovery_busy {
                        self.system_ui.audio_recovery_busy = true;
                        self.status_banner =
                            Some("Restarting PipeWire & WirePlumber...".to_owned());
                        self.pending_commands.push(AppCommand::RestartAudioStack);
                    }
                } else if index == cards + 2 && !self.system_ui.audio_recovery_busy {
                    self.open_confirm_modal(ConfirmAction::ResetWirePlumberState);
                }
            }
            SettingsSubPage::StreamHealthCheck => {
                let cards = self.stream_health_check_card_count();
                let suggested_fps = self
                    .system_ui
                    .last_flight_check
                    .as_ref()
                    .and_then(|rep| rep.suggested_match_fps);
                if let Some(fps) = suggested_fps
                    && index == cards
                {
                    self.config.stream.fps = fps;
                    self.status_banner = Some(format!(
                        "Stream FPS set to {} — re-checking...",
                        fps.label()
                    ));
                    self.pending_commands.push(AppCommand::SaveConfig);
                    self.pending_commands.push(AppCommand::SyncMoonlightConf);
                    self.trigger_manual_stream_health_check();
                } else {
                    let rerun_idx = cards + usize::from(suggested_fps.is_some());
                    if index == rerun_idx && !self.system_ui.stream_health_running {
                        self.trigger_manual_stream_health_check();
                    }
                }
            }
            SettingsSubPage::LastStreamReport => {
                if index == self.last_stream_report_card_count() {
                    self.open_stream_health_check_page();
                }
            }
            SettingsSubPage::AddonDetail { .. } => {
                self.activate_addons_item(index);
            }
            SettingsSubPage::None => match category {
                SettingsCategory::Streaming => self.activate_streaming_row(index, true),
                SettingsCategory::DisplayAndAudio => self.activate_display_audio_row(index, true),
                SettingsCategory::Network => self.activate_network_row(index),
                SettingsCategory::ControllersAndBluetooth => {
                    self.activate_controllers_bt_row(index, true);
                }
                SettingsCategory::Addons => self.activate_addons_item(index),
                SettingsCategory::System => self.activate_system_row(index, true),
                SettingsCategory::Power => self.activate_power_item(index),
            },
        }
    }

    pub(super) fn adjust_settings_horizontal(
        &mut self,
        category: SettingsCategory,
        index: usize,
        forward: bool,
    ) -> bool {
        if self.settings_sub_page == SettingsSubPage::ControllerDetail {
            if matches!(
                ControllerDetailItem::from_index(index),
                Some(ControllerDetailItem::LightbarColor | ControllerDetailItem::UiControl)
            ) {
                self.activate_controller_detail_item(index, forward);
                return true;
            }
            return false;
        }
        if self.settings_sub_page == SettingsSubPage::ControllerRemap {
            match ControllerRemapItem::from_index(index) {
                Some(ControllerRemapItem::TargetProfile) => {
                    self.step_remap_profile(forward);
                    return true;
                }
                Some(ControllerRemapItem::SwapConfirmCancel) => {
                    self.activate_controller_remap_item(index);
                    return true;
                }
                _ => return false,
            }
        }
        if self.settings_sub_page != SettingsSubPage::None {
            return false;
        }
        match category {
            SettingsCategory::Streaming => self.adjust_streaming_horizontal(index, forward),
            SettingsCategory::DisplayAndAudio => {
                self.adjust_display_audio_horizontal(index, forward)
            }
            SettingsCategory::Network => self.adjust_network_horizontal(index, forward),
            SettingsCategory::ControllersAndBluetooth => {
                self.adjust_controllers_bt_horizontal(index, forward)
            }
            SettingsCategory::System => self.adjust_system_horizontal(index, forward),
            SettingsCategory::Addons | SettingsCategory::Power => false,
        }
    }

    pub(super) fn context_action_settings(&mut self, category: SettingsCategory, index: usize) {
        if category == SettingsCategory::ControllersAndBluetooth
            && self.settings_sub_page == SettingsSubPage::None
        {
            self.context_action_bluetooth_item(index);
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive dispatch over all Moonlight StreamingSettingRow options"
    )]
    fn activate_streaming_row(&mut self, index: usize, forward: bool) {
        let rows = self.streaming_rows();
        let Some(&row) = rows.get(index) else {
            return;
        };
        let mut changed_stream = true;

        match row {
            StreamingSettingRow::AddHost => {
                changed_stream = false;
                self.pending_confirm = None;
                self.settings_sub_page = SettingsSubPage::AddHost;
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::Streaming,
                    pane: SettingsPane::Content { index: 0 },
                };
                self.pending_commands.push(AppCommand::StartHostDiscovery);
            }
            StreamingSettingRow::Host(host_index) => {
                changed_stream = false;
                self.pending_confirm = None;
                self.settings_sub_page = SettingsSubPage::HostDetail { host_index };
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::Streaming,
                    pane: SettingsPane::Content { index: 0 },
                };
            }
            StreamingSettingRow::Resolution => {
                self.config.stream.resolution = if forward {
                    self.config.stream.resolution.next()
                } else {
                    self.config.stream.resolution.prev()
                };
            }
            StreamingSettingRow::CustomResolution => {
                changed_stream = false;
                self.open_osk(OskTarget::CustomResolution);
            }
            StreamingSettingRow::FrameRate => {
                self.config.stream.fps = if forward {
                    self.config.stream.fps.next()
                } else {
                    self.config.stream.fps.prev()
                };
            }
            StreamingSettingRow::AutoBitrate => {
                self.config.stream.auto_bitrate = !self.config.stream.auto_bitrate;
            }
            StreamingSettingRow::Bitrate => {
                if forward {
                    self.config.stream.increase_bitrate();
                } else {
                    self.config.stream.decrease_bitrate();
                }
            }
            StreamingSettingRow::VideoCodec => {
                self.config.stream.video_codec = if forward {
                    self.config.stream.video_codec.next()
                } else {
                    self.config.stream.video_codec.prev()
                };
            }
            StreamingSettingRow::VideoDecoder => {
                self.config.stream.video_decoder = if forward {
                    self.config.stream.video_decoder.next()
                } else {
                    self.config.stream.video_decoder.prev()
                };
            }
            StreamingSettingRow::DisplayMode => {
                self.config.stream.display_mode = if forward {
                    self.config.stream.display_mode.next()
                } else {
                    self.config.stream.display_mode.prev()
                };
            }
            StreamingSettingRow::Hdr => {
                self.config.stream.enable_hdr = !self.config.stream.enable_hdr;
            }
            StreamingSettingRow::Yuv444 => {
                self.config.stream.enable_yuv444 = !self.config.stream.enable_yuv444;
            }
            StreamingSettingRow::Vsync => {
                self.config.stream.enable_vsync = !self.config.stream.enable_vsync;
            }
            StreamingSettingRow::FramePacing => {
                self.config.stream.frame_pacing = !self.config.stream.frame_pacing;
            }
            StreamingSettingRow::GameOptimizations => {
                self.config.stream.game_optimizations = !self.config.stream.game_optimizations;
            }
            StreamingSettingRow::PerformanceOverlay => {
                self.config.stream.show_performance_overlay =
                    !self.config.stream.show_performance_overlay;
            }
            StreamingSettingRow::AudioConfig => {
                self.config.stream.audio_config = if forward {
                    self.config.stream.audio_config.next()
                } else {
                    self.config.stream.audio_config.prev()
                };
            }
            StreamingSettingRow::MuteHostSpeakers => {
                self.config.stream.mute_host_speakers = !self.config.stream.mute_host_speakers;
            }
            StreamingSettingRow::MuteOnFocusLoss => {
                self.config.stream.mute_on_focus_loss = !self.config.stream.mute_on_focus_loss;
            }
            StreamingSettingRow::QuitAppAfter => {
                self.config.stream.quit_app_after = !self.config.stream.quit_app_after;
            }
            StreamingSettingRow::MultiController => {
                self.config.stream.multi_controller = !self.config.stream.multi_controller;
            }
            StreamingSettingRow::SwapFaceButtons => {
                self.config.stream.swap_face_buttons = !self.config.stream.swap_face_buttons;
            }
            StreamingSettingRow::CaptureSysKeys => {
                self.config.stream.capture_sys_keys = if forward {
                    self.config.stream.capture_sys_keys.next()
                } else {
                    self.config.stream.capture_sys_keys.prev()
                };
            }
            StreamingSettingRow::AbsoluteMouseMode => {
                self.config.stream.absolute_mouse_mode = !self.config.stream.absolute_mouse_mode;
            }
            StreamingSettingRow::SwapMouseButtons => {
                self.config.stream.swap_mouse_buttons = !self.config.stream.swap_mouse_buttons;
            }
            StreamingSettingRow::ReverseScrollDirection => {
                self.config.stream.reverse_scroll_direction =
                    !self.config.stream.reverse_scroll_direction;
            }
            StreamingSettingRow::TouchscreenTrackpad => {
                self.config.stream.touchscreen_trackpad = !self.config.stream.touchscreen_trackpad;
            }
            StreamingSettingRow::BackgroundGamepad => {
                self.config.stream.background_gamepad = !self.config.stream.background_gamepad;
            }
            StreamingSettingRow::KeepAwake => {
                self.config.stream.keep_awake = !self.config.stream.keep_awake;
            }
            StreamingSettingRow::StreamHealthPreChecks => {
                changed_stream = false;
                self.config.stream_health.pre_stream_checks =
                    !self.config.stream_health.pre_stream_checks;
                self.pending_commands.push(AppCommand::SaveConfig);
                self.clamp_settings_and_addons_focus();
            }
            StreamingSettingRow::StreamHealthPreWarnings => {
                changed_stream = false;
                self.config.stream_health.pre_stream_warning_prompts =
                    !self.config.stream_health.pre_stream_warning_prompts;
                self.pending_commands.push(AppCommand::SaveConfig);
            }
            StreamingSettingRow::StreamHealthPostAnalysis => {
                changed_stream = false;
                self.config.stream_health.post_stream_analysis =
                    !self.config.stream_health.post_stream_analysis;
                self.pending_commands.push(AppCommand::SaveConfig);
                self.clamp_settings_and_addons_focus();
            }
            StreamingSettingRow::StreamHealthPostAlerts => {
                changed_stream = false;
                self.config.stream_health.post_stream_alerts =
                    !self.config.stream_health.post_stream_alerts;
                self.pending_commands.push(AppCommand::SaveConfig);
            }
            StreamingSettingRow::StreamHealthRunCheck => {
                changed_stream = false;
                self.open_stream_health_check_page();
            }
            StreamingSettingRow::StreamHealthViewLastReport => {
                changed_stream = false;
                self.pending_confirm = None;
                self.settings_sub_page = SettingsSubPage::LastStreamReport;
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::Streaming,
                    pane: SettingsPane::Content { index: 0 },
                };
            }
            StreamingSettingRow::MoonlightBinary => {
                changed_stream = false;
                self.open_osk(OskTarget::MoonlightBinary);
            }
            StreamingSettingRow::ResetDefaults => {
                changed_stream = false;
                if self.pending_confirm
                    == Some(PendingConfirm::Inline(
                        ConfirmAction::ResetMoonlightDefaults,
                    ))
                {
                    self.execute_confirmed_action(ConfirmAction::ResetMoonlightDefaults);
                } else {
                    self.pending_confirm = Some(PendingConfirm::Inline(
                        ConfirmAction::ResetMoonlightDefaults,
                    ));
                    let ok = self.glyphs().confirm();
                    self.status_banner =
                        Some(format!("Press {ok} again to reset all Moonlight settings"));
                }
            }
        }

        if changed_stream {
            self.rebuild_tiles();
            self.pending_commands.push(AppCommand::SaveConfig);
            self.pending_commands.push(AppCommand::SyncMoonlightConf);
        }
    }

    fn adjust_streaming_horizontal(&mut self, index: usize, forward: bool) -> bool {
        let rows = self.streaming_rows();
        let Some(&row) = rows.get(index) else {
            return false;
        };
        if matches!(
            row,
            StreamingSettingRow::AddHost
                | StreamingSettingRow::Host(_)
                | StreamingSettingRow::CustomResolution
                | StreamingSettingRow::StreamHealthRunCheck
                | StreamingSettingRow::StreamHealthViewLastReport
                | StreamingSettingRow::MoonlightBinary
                | StreamingSettingRow::ResetDefaults
        ) {
            return false;
        }
        self.activate_streaming_row(index, forward);
        true
    }

    /// Opens `Settings -> Streaming -> Stream Health Check` and triggers an on-demand Layer 1 check.
    pub fn open_stream_health_check_page(&mut self) {
        self.pending_confirm = None;
        self.settings_sub_page = SettingsSubPage::StreamHealthCheck;
        self.focus = FocusRegion::Settings {
            category: SettingsCategory::Streaming,
            pane: SettingsPane::Content { index: 0 },
        };
        if !self.system_ui.stream_health_running {
            self.trigger_manual_stream_health_check();
        }
    }

    fn trigger_manual_stream_health_check(&mut self) {
        let preferred_host_id = self
            .config
            .hosts
            .iter()
            .find(|h| self.host_status.get(&h.id).copied() == Some(HostReachability::Online))
            .or_else(|| self.config.hosts.first())
            .map(|h| h.id.clone());
        self.system_ui.stream_health_running = true;
        self.status_banner = Some("Running Stream Health Check...".to_owned());
        self.pending_commands
            .push(AppCommand::RunStreamHealthCheck {
                host_id: preferred_host_id,
                pending_launch: None,
            });
    }

    fn activate_display_audio_row(&mut self, index: usize, forward: bool) {
        let audio_rows = self.audio_row_count();
        if index < audio_rows {
            self.activate_audio_item(index, forward);
            return;
        }
        let ui_scale_idx = audio_rows;
        if index == ui_scale_idx {
            self.adjust_ui_scale(forward);
            return;
        }
        let display_offset = index - (ui_scale_idx + 1);
        self.activate_display_item(display_offset, forward);
    }

    fn adjust_display_audio_horizontal(&mut self, index: usize, forward: bool) -> bool {
        let audio_rows = self.audio_row_count();
        if index == 0 && matches!(self.system_ui.audio, ToolResult::Available(_)) {
            self.adjust_audio_volume(forward);
            return true;
        }
        if index == 1 && matches!(self.system_ui.audio, ToolResult::Available(_)) {
            self.pending_commands.push(AppCommand::ToggleAudioMute);
            return true;
        }
        if index == audio_rows {
            self.adjust_ui_scale(forward);
            return true;
        }
        if index == audio_rows + 1 && self.system_ui.brightness_percent.is_some() {
            self.adjust_brightness(forward);
            return true;
        }
        false
    }

    fn activate_network_row(&mut self, index: usize) {
        if index == 0 {
            return; // Active Network info card (selectable no-op).
        }
        if index == 1 {
            self.pending_confirm = None;
            self.settings_sub_page = SettingsSubPage::DeviceNetworkInfo;
            let refresh_idx = self.device_network_info_card_count();
            self.focus = FocusRegion::Settings {
                category: SettingsCategory::Network,
                pane: SettingsPane::Content { index: refresh_idx },
            };
            self.pending_commands
                .push(AppCommand::RefreshDeviceNetworkInfo);
            return;
        }
        if index == 2 {
            let options = self.network_test_target_choices();
            let selected_index = options.iter().position(|o| o.active).unwrap_or(0);
            self.dropdown_modal = Some(DropdownModalState {
                kind: DropdownKind::NetworkTestTarget,
                title: "Select Network Test Target".to_owned(),
                options,
                selected_index,
            });
            return;
        }
        if index == 3 {
            if self.system_ui.network_testing {
                return;
            }
            let host_target = self
                .active_network_test_host()
                .map(|h| (h.name.clone(), h.address.clone()));
            self.system_ui.network_testing = true;
            self.system_ui.network_test_progress =
                Some("Starting network diagnostics...".to_owned());
            self.pending_commands
                .push(AppCommand::RunNetworkTest { host_target });
            return;
        }
        let pre_wifi = self.network_pre_wifi_item_count();
        if index < pre_wifi {
            return; // Latest Test Results info card (selectable no-op).
        }
        let shifted = index - pre_wifi;
        let wifi_rows = self.wifi_section_item_count();
        if shifted < wifi_rows {
            self.activate_wifi_item(shifted);
            return;
        }
        let wol_idx = shifted - wifi_rows;
        if self.config.hosts.is_empty() {
            self.settings_sub_page = SettingsSubPage::None;
            self.focus = FocusRegion::Settings {
                category: SettingsCategory::Streaming,
                pane: SettingsPane::Content { index: 0 },
            };
        } else if let Some(host) = self.config.hosts.get_mut(wol_idx) {
            host.auto_wol_on_boot = !host.auto_wol_on_boot;
            let state_str = if host.auto_wol_on_boot { "ON" } else { "OFF" };
            self.status_banner = Some(format!("Auto-Wake on Boot for {}: {state_str}", host.name));
            self.pending_commands.push(AppCommand::SaveConfig);
            self.pending_commands.push(AppCommand::SyncConfig);
        }
    }

    fn activate_controllers_bt_row(&mut self, index: usize, forward: bool) {
        let bt_rows = self.bluetooth_section_item_count();
        if index < bt_rows {
            self.activate_bluetooth_item(index, forward);
            return;
        }
        let hw_rows = self.system_ui.controllers_hw.len();
        if index < bt_rows + hw_rows {
            let hw_idx = index - bt_rows;
            if let Some(ctrl) = self.system_ui.controllers_hw.get(hw_idx) {
                self.pending_confirm = None;
                self.controller_detail_id =
                    Some(ctrl.mac.clone().unwrap_or_else(|| ctrl.id.clone()));
                self.settings_sub_page = SettingsSubPage::ControllerDetail;
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::ControllersAndBluetooth,
                    pane: SettingsPane::Content { index: 0 },
                };
            }
            return;
        }
        let ctrl_idx = index - (bt_rows + hw_rows);
        match ctrl_idx {
            0 => self.open_controller_tester(),
            1 => {
                self.config.controller.glyph_style = if forward {
                    self.config.controller.glyph_style.next()
                } else {
                    self.config.controller.glyph_style.prev()
                };
                self.status_banner = Some(format!(
                    "Button prompts: {}",
                    self.config.controller.glyph_style.label()
                ));
                self.pending_commands.push(AppCommand::SaveConfig);
            }
            2 => {
                let next = !self.config.controller.hdmi_cec_enabled;
                self.config.controller.hdmi_cec_enabled = next;
                self.status_banner = Some(format!(
                    "HDMI-CEC TV Remote: {}",
                    if next { "Enabled" } else { "Disabled" }
                ));
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands
                    .push(AppCommand::SetHdmiCecEnabled(next));
            }
            3 => {
                self.config.controller.auto_hide_cursor = !self.config.controller.auto_hide_cursor;
                self.pending_commands.push(AppCommand::SaveConfig);
            }
            4 => {
                self.config.controller.trackpad_click_action = if forward {
                    self.config.controller.trackpad_click_action.next()
                } else {
                    self.config.controller.trackpad_click_action.prev()
                };
                self.status_banner = Some(format!(
                    "Trackpad click: {}",
                    self.config.controller.trackpad_click_action.label()
                ));
                self.pending_commands.push(AppCommand::SaveConfig);
            }
            5 => {
                self.config.controller.lightbar_mode = if forward {
                    self.config.controller.lightbar_mode.next()
                } else {
                    self.config.controller.lightbar_mode.prev()
                };
                self.status_banner = Some(format!(
                    "Lightbar mode: {}",
                    self.config.controller.lightbar_mode.label()
                ));
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands
                    .push(AppCommand::SyncControllerProfiles);
            }
            6 => {
                self.config.controller.swap_confirm_cancel =
                    !self.config.controller.swap_confirm_cancel;
                self.pending_commands.push(AppCommand::SaveConfig);
            }
            7 => {
                self.pending_confirm = None;
                self.remap_profile_id = None;
                self.remap_from_controller_detail = false;
                self.settings_sub_page = SettingsSubPage::ControllerRemap;
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::ControllersAndBluetooth,
                    pane: SettingsPane::Content { index: 0 },
                };
            }
            _ => {}
        }
    }

    fn adjust_controllers_bt_horizontal(&mut self, index: usize, forward: bool) -> bool {
        let bt_rows = self.bluetooth_section_item_count();
        let hw_rows = self.system_ui.controllers_hw.len();
        if let ToolResult::Available(snap) = &self.system_ui.bluetooth {
            let auto_connect_idx = if self.system_ui.bluetooth_devices_expanded {
                3 + snap.devices.len()
            } else {
                2
            };
            if index == 0 || index == auto_connect_idx || index == auto_connect_idx + 1 {
                self.activate_bluetooth_item(index, forward);
                return true;
            }
        } else if matches!(index, 1 | 2) {
            self.activate_bluetooth_item(index, forward);
            return true;
        }
        if matches!(index.checked_sub(bt_rows + hw_rows), Some(1..=6)) {
            self.activate_controllers_bt_row(index, forward);
            return true;
        }
        false
    }

    fn activate_controller_detail_item(&mut self, index: usize, forward: bool) {
        let Some(item) = ControllerDetailItem::from_index(index) else {
            return;
        };
        let Some(mac_key) = self.controller_detail_id.clone() else {
            self.settings_sub_page = SettingsSubPage::None;
            return;
        };

        match item {
            ControllerDetailItem::Summary => {}
            ControllerDetailItem::Rename => {
                self.system_ui.pending_controller_mac = Some(mac_key);
                self.open_osk(OskTarget::ControllerName);
            }
            ControllerDetailItem::LightbarColor => {
                let current = self
                    .config
                    .controller
                    .profile(&mac_key)
                    .and_then(|p| p.custom_color_rgb);
                let next = step_controller_color(current, forward);
                self.config.controller.set_controller_color(&mac_key, next);
                let label =
                    next.map_or_else(|| "Auto (Player Slot)".to_owned(), format_controller_color);
                self.status_banner = Some(format!("Lightbar color: {label}"));
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands
                    .push(AppCommand::SyncControllerProfiles);
            }
            ControllerDetailItem::ButtonMappings => {
                self.pending_confirm = None;
                self.remap_capture = None;
                self.remap_profile_id = Some(mac_key);
                self.remap_from_controller_detail = true;
                self.settings_sub_page = SettingsSubPage::ControllerRemap;
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::ControllersAndBluetooth,
                    pane: SettingsPane::Content { index: 0 },
                };
            }
            ControllerDetailItem::UiControl => {
                let current = self.controller_ui_control_mode(&mac_key);
                let next = if forward {
                    current.next()
                } else {
                    current.prev()
                };
                self.set_controller_ui_control_mode(&mac_key, next);
                self.status_banner = Some(format!("Interface control: {}", next.label()));
            }
            ControllerDetailItem::Disconnect => {
                let bt_mac = self
                    .system_ui
                    .controllers_hw
                    .iter()
                    .find(|c| {
                        c.id.eq_ignore_ascii_case(&mac_key)
                            || c.mac
                                .as_deref()
                                .is_some_and(|m| m.eq_ignore_ascii_case(&mac_key))
                    })
                    .and_then(|c| c.mac.clone())
                    .or_else(|| crate::system::controller_hw::normalize_mac(&mac_key));
                if let Some(mac) = bt_mac {
                    let display = self.remap_profile_display_name(&mac_key);
                    self.status_banner = Some(format!("Disconnecting {display}..."));
                    self.settings_sub_page = SettingsSubPage::None;
                    self.controller_detail_id = None;
                    self.focus = FocusRegion::Settings {
                        category: SettingsCategory::ControllersAndBluetooth,
                        pane: SettingsPane::Content { index: 0 },
                    };
                    self.clamp_settings_and_addons_focus();
                    self.pending_commands
                        .push(AppCommand::DisconnectBluetooth { mac });
                    self.pending_commands
                        .push(AppCommand::UpdateBluetoothContext);
                } else {
                    self.status_banner = Some(
                        "USB controllers cannot be disconnected wirelessly — unplug to disconnect"
                            .to_owned(),
                    );
                }
            }
            ControllerDetailItem::ResetProfile => {
                self.session_ui_control_ids
                    .remove(&mac_key.trim().to_ascii_uppercase());
                self.config.controller.reset_controller_profile(&mac_key);
                self.status_banner =
                    Some("Reset controller name, lightbar color, and button mappings".to_owned());
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands
                    .push(AppCommand::SyncControllerProfiles);
            }
        }
    }

    fn activate_controller_remap_item(&mut self, index: usize) {
        let Some(item) = ControllerRemapItem::from_index(index) else {
            return;
        };
        match item {
            ControllerRemapItem::TargetProfile => {
                let options = self.remap_profile_choices();
                let selected_index = options.iter().position(|o| o.active).unwrap_or(0);
                self.dropdown_modal = Some(DropdownModalState {
                    kind: DropdownKind::RemapProfile,
                    title: "Select Mapping Profile".to_owned(),
                    options,
                    selected_index,
                });
            }
            ControllerRemapItem::SwapConfirmCancel => {
                let target_profile = self.remap_profile_id.clone();
                let next = !self
                    .config
                    .controller
                    .effective_swap_confirm_cancel(target_profile.as_deref());
                self.config
                    .controller
                    .set_swap_confirm_cancel_for(target_profile.as_deref(), next);
                let scope = target_profile.as_deref().map_or_else(
                    || "Global Default".to_owned(),
                    |k| self.remap_profile_display_name(k),
                );
                self.status_banner = Some(format!(
                    "Swap Confirm & Back ({scope}): {}",
                    if next { "ON" } else { "OFF" }
                ));
                self.pending_commands.push(AppCommand::SaveConfig);
            }
            ControllerRemapItem::Action(action) => {
                self.pending_confirm = None;
                self.remap_capture = None;
                self.settings_sub_page = SettingsSubPage::HotkeyDetail { action };
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::ControllersAndBluetooth,
                    pane: SettingsPane::Content { index: 0 },
                };
            }
            ControllerRemapItem::ResetDefaults => {
                if let Some(profile_key) = self.remap_profile_id.clone() {
                    let display_name = self.remap_profile_display_name(&profile_key);
                    let action = ConfirmAction::ResetControllerProfileMappings {
                        profile_key,
                        display_name: display_name.clone(),
                    };
                    if self.pending_confirm.as_ref()
                        == Some(&PendingConfirm::Inline(action.clone()))
                    {
                        self.execute_confirmed_action(action);
                    } else {
                        self.pending_confirm = Some(PendingConfirm::Inline(action));
                        let ok = self.glyphs().confirm();
                        self.status_banner = Some(format!(
                            "Press {ok} again to restore '{display_name}' to Global Default"
                        ));
                    }
                } else if self.pending_confirm
                    == Some(PendingConfirm::Inline(
                        ConfirmAction::ResetControllerDefaults,
                    ))
                {
                    self.execute_confirmed_action(ConfirmAction::ResetControllerDefaults);
                } else {
                    self.pending_confirm = Some(PendingConfirm::Inline(
                        ConfirmAction::ResetControllerDefaults,
                    ));
                    let ok = self.glyphs().confirm();
                    self.status_banner = Some(format!(
                        "Press {ok} again to reset all global hotkeys & bindings"
                    ));
                }
            }
        }
    }

    fn activate_hotkey_detail_item(&mut self, action: HotkeyAction, index: usize) {
        let has_primary = matches!(action, HotkeyAction::Nav(_));
        if index == 0 {
            self.pending_confirm = None;
            self.remap_capture = Some(RemapCapture {
                action,
                replace_primary: false,
                expires_at: Instant::now() + REMAP_CAPTURE_TIMEOUT,
            });
            let cancel_glyph = self.glyphs().menu();
            self.status_banner = Some(format!(
                "Press gamepad button, combo, or key for '{}' ({cancel_glyph}/Esc to cancel)...",
                action.label()
            ));
            return;
        }

        if has_primary && index == 1 {
            self.pending_confirm = None;
            self.remap_capture = Some(RemapCapture {
                action,
                replace_primary: true,
                expires_at: Instant::now() + REMAP_CAPTURE_TIMEOUT,
            });
            let cancel_glyph = self.glyphs().menu();
            self.status_banner = Some(format!(
                "Press primary controller button for '{}' ({cancel_glyph} to cancel)...",
                action.label()
            ));
            return;
        }

        let binding_start = 1 + usize::from(has_primary);
        let target_profile = self.remap_profile_id.clone();
        let list = self
            .config
            .controller
            .effective_hotkeys(target_profile.as_deref())
            .list(action)
            .to_vec();
        let list_len = list.len();
        if index >= binding_start && index < binding_start + list_len {
            let binding_idx = index - binding_start;
            if let Some(&binding) = list.get(binding_idx) {
                let label = format_hotkey_binding(self.glyphs(), binding);
                self.config.controller.remove_hotkey_for(
                    target_profile.as_deref(),
                    action,
                    binding,
                );
                self.status_banner = Some(format!("Removed {label} from {}", action.label()));
                self.pending_commands.push(AppCommand::SaveConfig);
                self.clamp_settings_and_addons_focus();
            }
            return;
        }

        // Last row: Reset just this action to defaults (if no hotkeys, tip card occupies 1 slot).
        let reset_idx = binding_start + list_len.max(1);
        if index == reset_idx {
            self.config
                .controller
                .reset_hotkey_action_for(target_profile.as_deref(), action);
            self.status_banner = Some(format!("Reset '{}' hotkeys to defaults", action.label()));
            self.pending_commands.push(AppCommand::SaveConfig);
            self.clamp_settings_and_addons_focus();
        }
    }

    fn activate_system_row(&mut self, index: usize, forward: bool) {
        let Some(row) = SystemSettingRow::from_index(index) else {
            return;
        };
        match row {
            SystemSettingRow::About | SystemSettingRow::AboutDetails => {}
            SystemSettingRow::PerformanceMode => {
                self.config.performance_mode = !self.config.performance_mode;
                self.pending_commands.push(AppCommand::SyncPerformanceMode(
                    self.config.performance_mode,
                ));
                self.pending_commands.push(AppCommand::SaveConfig);
            }
            SystemSettingRow::ShowPerfStats => {
                self.config.show_perf_stats = !self.config.show_perf_stats;
                self.pending_commands.push(AppCommand::SaveConfig);
            }
            SystemSettingRow::ResourceMonitor => {
                self.pending_confirm = None;
                self.settings_sub_page = SettingsSubPage::ResourceMonitor;
                self.focus = FocusRegion::Settings {
                    category: SettingsCategory::System,
                    pane: SettingsPane::Content { index: 0 },
                };
                self.pending_commands.push(AppCommand::RefreshResources {
                    include_storage: true,
                });
            }
            SystemSettingRow::Language => {
                self.config.locale.language = if forward {
                    self.config.locale.language.next()
                } else {
                    self.config.locale.language.prev()
                };
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands.push(AppCommand::SyncMoonlightConf);
                self.pending_commands
                    .push(AppCommand::ApplyLanguage(self.config.locale.language));
            }
            SystemSettingRow::Country => {
                self.config.locale.country = if forward {
                    self.config.locale.country.next()
                } else {
                    self.config.locale.country.prev()
                };
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands
                    .push(AppCommand::ApplyCountry(self.config.locale.country));
            }
            SystemSettingRow::AutoSleep => {
                self.config.power.auto_sleep = if forward {
                    self.config.power.auto_sleep.next()
                } else {
                    self.config.power.auto_sleep.prev()
                };
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands.push(AppCommand::UpdatePowerPolicy);
            }
            SystemSettingRow::ScreenOff => {
                self.config.power.screen_off = if forward {
                    self.config.power.screen_off.next()
                } else {
                    self.config.power.screen_off.prev()
                };
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands.push(AppCommand::UpdatePowerPolicy);
            }
            SystemSettingRow::LidClose => {
                self.config.power.lid_close = self.config.power.lid_close.toggle();
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands.push(AppCommand::UpdatePowerPolicy);
            }
            SystemSettingRow::SshServer => self.toggle_ssh_server(),
            SystemSettingRow::AutoUpdates => {
                self.config.check_updates_on_startup = !self.config.check_updates_on_startup;
                self.pending_commands.push(AppCommand::SaveConfig);
            }
            SystemSettingRow::CheckForUpdates => {
                if let Some(release) = self.pending_restart_release.clone() {
                    self.update_modal = Some(UpdateModalState {
                        release,
                        update_focused: true,
                        progress: None,
                        restart_ready: true,
                    });
                } else if let Some(release) = self.available_update.clone() {
                    self.update_modal = Some(UpdateModalState {
                        release,
                        update_focused: true,
                        progress: None,
                        restart_ready: false,
                    });
                } else if !self.checking_updates {
                    self.checking_updates = true;
                    self.status_banner = Some("Checking for updates...".to_owned());
                    self.pending_commands
                        .push(AppCommand::CheckForUpdates { manual: true });
                }
            }
        }
    }

    fn toggle_ssh_server(&mut self) {
        if self.system_ui.ssh_busy {
            return;
        }
        match self.system_ui.ssh_status {
            ToolResult::Available(status) => {
                let next = !status.active;
                self.system_ui.ssh_busy = true;
                self.status_banner = Some(if next && !status.installed {
                    "Installing and enabling OpenSSH server...".to_owned()
                } else if next {
                    "Enabling SSH server...".to_owned()
                } else {
                    "Disabling SSH server...".to_owned()
                });
                self.pending_commands.push(AppCommand::SetSshEnabled(next));
            }
            ToolResult::Unavailable(_) | ToolResult::Error(_) => {
                self.pending_commands.push(AppCommand::RefreshSshStatus);
            }
        }
    }

    fn adjust_system_horizontal(&mut self, index: usize, forward: bool) -> bool {
        if matches!(
            SystemSettingRow::from_index(index),
            Some(
                SystemSettingRow::PerformanceMode
                    | SystemSettingRow::ShowPerfStats
                    | SystemSettingRow::Language
                    | SystemSettingRow::Country
                    | SystemSettingRow::AutoSleep
                    | SystemSettingRow::ScreenOff
                    | SystemSettingRow::LidClose
                    | SystemSettingRow::SshServer
                    | SystemSettingRow::AutoUpdates
            )
        ) {
            self.activate_system_row(index, forward);
            return true;
        }
        false
    }

    fn adjust_network_horizontal(&mut self, index: usize, forward: bool) -> bool {
        if index == 2 {
            self.step_network_test_target(forward);
            return true;
        }
        let pre_wifi = self.network_pre_wifi_item_count();
        if index == pre_wifi && matches!(self.system_ui.wifi, ToolResult::Available(_)) {
            self.activate_wifi_item(0);
            return true;
        }
        let wol_start = pre_wifi + self.wifi_section_item_count();
        if index >= wol_start && !self.config.hosts.is_empty() {
            self.activate_network_row(index);
            return true;
        }
        false
    }

    fn activate_wifi_item(&mut self, index: usize) {
        let ToolResult::Available(snap) = &self.system_ui.wifi else {
            if !self.system_ui.wifi_scanning {
                self.system_ui.wifi_scanning = true;
                self.status_banner = Some("Scanning Wi-Fi networks...".to_owned());
                self.pending_commands
                    .push(AppCommand::RefreshWifi { rescan: true });
            }
            return;
        };
        if index == 0 {
            if snap.powered {
                self.open_confirm_modal(ConfirmAction::DisableWifi);
            } else {
                self.pending_confirm = None;
                self.status_banner = Some("Turning Wi-Fi on...".to_owned());
                self.pending_commands.push(AppCommand::SetWifiPower(true));
            }
            return;
        }
        if index == 1 {
            self.pending_confirm = None;
            let next_expanded = !self.system_ui.wifi_networks_expanded;
            self.system_ui.wifi_networks_expanded = next_expanded;
            if next_expanded && snap.powered && !self.system_ui.wifi_scanning {
                self.system_ui.wifi_scanning = true;
                self.pending_commands
                    .push(AppCommand::RefreshWifi { rescan: false });
            }
            self.clamp_settings_and_addons_focus();
            return;
        }
        if !self.system_ui.wifi_networks_expanded {
            return;
        }
        if index == 2 {
            self.pending_confirm = None;
            if !snap.powered {
                self.status_banner = Some("Turn Wi-Fi on first to scan for networks".to_owned());
            } else if !self.system_ui.wifi_scanning {
                self.system_ui.wifi_scanning = true;
                self.status_banner = Some("Scanning Wi-Fi networks...".to_owned());
                self.pending_commands
                    .push(AppCommand::RefreshWifi { rescan: true });
            }
        } else if index == 3 {
            if self.pending_confirm == Some(PendingConfirm::Inline(ConfirmAction::DisconnectWifi)) {
                self.execute_confirmed_action(ConfirmAction::DisconnectWifi);
            } else {
                self.pending_confirm = Some(PendingConfirm::Inline(ConfirmAction::DisconnectWifi));
                let ok = self.glyphs().confirm();
                self.status_banner = Some(format!("Press {ok} again to disconnect Wi-Fi"));
            }
        } else if let Some(net) = snap.networks.get(index - 4).cloned() {
            if net.in_use {
                self.open_confirm_modal(ConfirmAction::ForgetWifi { ssid: net.ssid });
            } else if net.is_secured() {
                self.system_ui.pending_wifi_ssid = Some(net.ssid);
                self.open_osk(OskTarget::WifiPassword);
            } else {
                self.pending_confirm = None;
                self.status_banner = Some(format!("Connecting to '{}'...", net.ssid));
                self.pending_commands.push(AppCommand::ConnectWifi {
                    ssid: net.ssid,
                    password: None,
                });
            }
        }
    }

    fn step_auto_pair_discovery_mode(&mut self, forward: bool) {
        let next = if forward {
            self.config.bluetooth.auto_pair_discovery_mode.next()
        } else {
            self.config.bluetooth.auto_pair_discovery_mode.prev()
        };
        self.config.bluetooth.auto_pair_discovery_mode = next;
        self.config.bluetooth.auto_pair_controllers = next != AutoPairDiscoveryMode::ManualOnly;
        self.status_banner = Some(format!("Auto-Pair Discovery: {}", next.label()));
        self.pending_commands.push(AppCommand::SaveConfig);
        self.pending_commands
            .push(AppCommand::UpdateBluetoothContext);
    }

    fn activate_bluetooth_item(&mut self, index: usize, forward: bool) {
        if !matches!(self.system_ui.bluetooth, ToolResult::Available(_)) {
            if index == 1 {
                self.config.bluetooth.auto_connect_controllers =
                    !self.config.bluetooth.auto_connect_controllers;
                self.pending_commands.push(AppCommand::SaveConfig);
                self.pending_commands
                    .push(AppCommand::UpdateBluetoothContext);
            } else if index == 2 {
                self.step_auto_pair_discovery_mode(forward);
            } else {
                self.pending_commands.push(AppCommand::RefreshBluetooth);
            }
            return;
        }

        let ToolResult::Available(snap) = &self.system_ui.bluetooth else {
            return;
        };

        let expanded = self.system_ui.bluetooth_devices_expanded;
        let auto_connect_idx = if expanded { 3 + snap.devices.len() } else { 2 };
        let auto_pair_idx = auto_connect_idx + 1;

        if index == 0 {
            if snap.powered {
                self.open_confirm_modal(ConfirmAction::DisableBluetooth);
            } else {
                self.pending_confirm = None;
                self.status_banner = Some("Turning Bluetooth on...".to_owned());
                self.pending_commands
                    .push(AppCommand::SetBluetoothPower(true));
            }
        } else if index == 1 {
            self.pending_confirm = None;
            let next_expanded = !self.system_ui.bluetooth_devices_expanded;
            self.system_ui.bluetooth_devices_expanded = next_expanded;
            if next_expanded {
                self.pending_commands.push(AppCommand::RefreshBluetooth);
            } else {
                self.stop_bt_scan_if_active();
            }
            self.clamp_settings_and_addons_focus();
            self.pending_commands
                .push(AppCommand::UpdateBluetoothContext);
        } else if expanded && index == 2 {
            self.pending_confirm = None;
            if self.system_ui.bluetooth_scanning {
                self.stop_bt_scan_if_active();
                self.status_banner = Some("Bluetooth scanning stopped".to_owned());
            } else {
                self.system_ui.bluetooth_scanning = true;
                self.status_banner = Some("Scanning for Bluetooth devices...".to_owned());
                self.pending_commands.push(AppCommand::StartBluetoothScan);
            }
        } else if expanded && index >= 3 && index < auto_connect_idx {
            if let Some(dev) = snap.devices.get(index - 3).cloned() {
                self.activate_bluetooth_device(dev);
            }
        } else if index == auto_connect_idx {
            self.config.bluetooth.auto_connect_controllers =
                !self.config.bluetooth.auto_connect_controllers;
            self.pending_commands.push(AppCommand::SaveConfig);
            self.pending_commands
                .push(AppCommand::UpdateBluetoothContext);
        } else if index == auto_pair_idx {
            self.step_auto_pair_discovery_mode(forward);
        }
    }

    fn activate_bluetooth_device(&mut self, dev: crate::system::bluetooth::BluetoothDevice) {
        let display = self
            .config
            .controller
            .display_name(Some(&dev.mac), &dev.name)
            .to_owned();
        if dev.connected {
            let expected = ConfirmAction::DisconnectBluetooth {
                mac: dev.mac,
                name: display,
            };
            if self.pending_confirm.as_ref() == Some(&PendingConfirm::Inline(expected.clone())) {
                self.execute_confirmed_action(expected);
            } else {
                let ok = self.glyphs().confirm();
                if let ConfirmAction::DisconnectBluetooth { ref name, .. } = expected {
                    self.status_banner = Some(format!("Press {ok} again to disconnect '{name}'"));
                }
                self.pending_confirm = Some(PendingConfirm::Inline(expected));
            }
        } else {
            self.pending_confirm = None;
            self.stop_bt_scan_if_active();
            self.status_banner = Some(format!("Pairing & connecting to {display}..."));
            self.pending_commands
                .push(AppCommand::PairConnectBluetooth { mac: dev.mac });
        }
    }

    pub(super) fn context_action_bluetooth_item(&mut self, index: usize) {
        if !self.system_ui.bluetooth_devices_expanded {
            return;
        }
        let ToolResult::Available(snap) = &self.system_ui.bluetooth else {
            return;
        };
        if index < 3 {
            return;
        }
        let Some(dev) = snap.devices.get(index - 3).cloned() else {
            return;
        };
        if !dev.paired && !dev.connected {
            return;
        }
        let display = self
            .config
            .controller
            .display_name(Some(&dev.mac), &dev.name)
            .to_owned();
        let expected = ConfirmAction::RemoveBluetooth {
            mac: dev.mac,
            name: display,
        };
        if self.pending_confirm.as_ref() == Some(&PendingConfirm::Inline(expected.clone())) {
            self.execute_confirmed_action(expected);
        } else {
            let ctx = self.glyphs().context_menu();
            if let ConfirmAction::RemoveBluetooth { ref name, .. } = expected {
                self.status_banner = Some(format!("Press {ctx} again to unpair '{name}'"));
            }
            self.pending_confirm = Some(PendingConfirm::Inline(expected));
        }
    }

    fn activate_display_item(&mut self, index: usize, forward: bool) {
        let has_brightness = self.system_ui.brightness_percent.is_some();
        if has_brightness && index == 0 {
            self.adjust_brightness(forward);
            return;
        }
        let dd_idx = index.saturating_sub(usize::from(has_brightness));
        if !matches!(self.system_ui.display_outputs, ToolResult::Available(_)) {
            self.pending_commands.push(AppCommand::RefreshDisplay);
            return;
        }
        let enabled = self.enabled_display_outputs();
        let has_output_dd = enabled.len() > 1;
        let Some(active_out) = self.active_display_output().cloned() else {
            self.pending_commands.push(AppCommand::RefreshDisplay);
            return;
        };

        if has_output_dd && dd_idx == 0 {
            let options: Vec<DropdownOption> = enabled
                .iter()
                .map(|o| DropdownOption {
                    label: o.name.clone(),
                    subtitle: (!o.description.is_empty()).then(|| o.description.clone()),
                    value: o.name.clone(),
                    active: o.name == active_out.name,
                })
                .collect();
            let selected_index = options.iter().position(|o| o.active).unwrap_or(0);
            self.dropdown_modal = Some(DropdownModalState {
                kind: DropdownKind::DisplayOutput,
                title: "Select Display Output".to_owned(),
                options,
                selected_index,
            });
            return;
        }

        let res_dd_idx = usize::from(has_output_dd);
        if dd_idx == res_dd_idx {
            let cur_res = active_out.current_mode().map(|m| (m.width, m.height));
            let resolutions = active_out.deduped_resolutions();
            let options: Vec<DropdownOption> = resolutions
                .into_iter()
                .map(|(w, h)| {
                    let rates = active_out.refresh_rates_for(w, h);
                    let show_dec = active_out.needs_decimal_hz(w, h);
                    let subtitle = rates.first().map(|best| {
                        if rates.len() == 1 {
                            best.format_hz(show_dec)
                        } else {
                            format!("Up to {} ({} rates)", best.format_hz(show_dec), rates.len())
                        }
                    });
                    DropdownOption {
                        label: format!("{w}x{h}"),
                        subtitle,
                        value: format!("{w}x{h}"),
                        active: cur_res == Some((w, h)),
                    }
                })
                .collect();
            let selected_index = options.iter().position(|o| o.active).unwrap_or(0);
            self.dropdown_modal = Some(DropdownModalState {
                kind: DropdownKind::DisplayResolution,
                title: format!("Resolution ({})", active_out.name),
                options,
                selected_index,
            });
            return;
        }

        let refresh_dd_idx = res_dd_idx + 1;
        if dd_idx == refresh_dd_idx
            && let Some(cur) = active_out.current_mode()
        {
            let rates = active_out.refresh_rates_for(cur.width, cur.height);
            if rates.len() > 1 {
                let show_dec = active_out.needs_decimal_hz(cur.width, cur.height);
                let options: Vec<DropdownOption> = rates
                    .into_iter()
                    .map(|mode| DropdownOption {
                        label: mode.format_hz(show_dec),
                        subtitle: Some(format!("{}x{}", mode.width, mode.height)),
                        value: mode.refresh_hz.clone(),
                        active: mode.current,
                    })
                    .collect();
                let selected_index = options.iter().position(|o| o.active).unwrap_or(0);
                self.dropdown_modal = Some(DropdownModalState {
                    kind: DropdownKind::DisplayRefreshRate,
                    title: format!("Refresh Rate ({}x{})", cur.width, cur.height),
                    options,
                    selected_index,
                });
            }
        }
    }

    fn adjust_brightness(&mut self, forward: bool) {
        let Some(current) = self.system_ui.brightness_percent else {
            return;
        };
        let next = if forward {
            current.saturating_add(10).min(100)
        } else {
            current.saturating_sub(10).max(5)
        };
        self.system_ui.brightness_percent = Some(next);
        self.pending_commands.push(AppCommand::SetBrightness(next));
    }

    fn open_audio_troubleshooting(&mut self) {
        self.pending_confirm = None;
        self.settings_sub_page = SettingsSubPage::AudioTroubleshooting;
        self.focus = FocusRegion::Settings {
            category: SettingsCategory::DisplayAndAudio,
            pane: SettingsPane::Content { index: 0 },
        };
        if !self.system_ui.audio_diagnostics_running {
            self.system_ui.audio_diagnostics_running = true;
            self.status_banner = Some("Running audio diagnostics...".to_owned());
            self.pending_commands.push(AppCommand::RunAudioDiagnostics);
        }
    }

    fn activate_audio_item(&mut self, index: usize, forward: bool) {
        let ToolResult::Available(snap) = &self.system_ui.audio else {
            match index {
                0 | 1 => {
                    self.status_banner = Some("Refreshing audio devices...".to_owned());
                    self.pending_commands.push(AppCommand::RefreshAudio);
                }
                2 => self.open_audio_troubleshooting(),
                _ => {}
            }
            return;
        };
        let sinks_rows = snap.sinks.len().max(1);
        let refresh_idx = 3 + sinks_rows;
        let diag_idx = refresh_idx + 1;

        if index == 0 {
            self.adjust_audio_volume(forward);
        } else if index == 1 {
            self.pending_commands.push(AppCommand::ToggleAudioMute);
        } else if index == 2 {
            self.status_banner = Some("Playing test tone...".to_owned());
            self.pending_commands.push(AppCommand::PlayTestTone);
        } else if index == refresh_idx {
            self.status_banner = Some("Refreshing audio devices...".to_owned());
            self.pending_commands.push(AppCommand::RefreshAudio);
        } else if index == diag_idx {
            self.open_audio_troubleshooting();
        } else if let Some(sink) = snap.sinks.get(index - 3) {
            self.pending_commands
                .push(AppCommand::SetDefaultAudioSink(sink.id));
        }
    }

    fn adjust_audio_volume(&mut self, forward: bool) {
        let current = match &self.system_ui.audio {
            ToolResult::Available(snap) => snap.volume.map_or(50, |v| v.percent),
            ToolResult::Unavailable(_) | ToolResult::Error(_) => return,
        };
        let next = if forward {
            current.saturating_add(5).min(100)
        } else {
            current.saturating_sub(5)
        };
        if let ToolResult::Available(snap) = &mut self.system_ui.audio
            && let Some(vol) = snap.volume.as_mut()
        {
            vol.percent = next;
        }
        self.pending_commands.push(AppCommand::SetAudioVolume(next));
    }

    fn activate_power_item(&mut self, index: usize) {
        let Some(item) = PowerMenuItem::from_index(index) else {
            return;
        };
        match item {
            PowerMenuItem::Suspend => {
                if self.pending_confirm == Some(PendingConfirm::Inline(ConfirmAction::Suspend)) {
                    self.execute_confirmed_action(ConfirmAction::Suspend);
                } else {
                    self.pending_confirm = Some(PendingConfirm::Inline(ConfirmAction::Suspend));
                    let ok = self.glyphs().confirm();
                    self.status_banner = Some(format!("Press {ok} again to confirm Suspend"));
                }
            }
            PowerMenuItem::Reboot => {
                self.open_confirm_modal(ConfirmAction::Reboot);
            }
            PowerMenuItem::PowerOff => {
                self.open_confirm_modal(ConfirmAction::PowerOff);
            }
            PowerMenuItem::ExitToTerminal => {
                self.pending_confirm = None;
                self.pending_commands.push(AppCommand::ExitToTerminal);
            }
        }
    }

    pub(super) fn reset_moonlight_defaults(&mut self) {
        self.config.stream = crate::config::StreamSettings::default();
        DEFAULT_MOONLIGHT_BIN.clone_into(&mut self.config.moonlight_bin);
        self.resolved_moonlight_bin = self.config.effective_moonlight_bin().to_owned();
        self.status_banner = Some("Moonlight settings reset to defaults".to_owned());
        self.rebuild_tiles();
        self.pending_commands.push(AppCommand::SaveConfig);
        self.pending_commands.push(AppCommand::SyncConfig);
        self.pending_commands.push(AppCommand::SyncMoonlightConf);
    }
}

/// Returns the first currently held [`ControllerButton`] in `mask`, if any.
fn first_held_button(mask: u16) -> Option<ControllerButton> {
    const CANDIDATES: [ControllerButton; 12] = [
        ControllerButton::LeftThumb,
        ControllerButton::RightThumb,
        ControllerButton::LeftBumper,
        ControllerButton::RightBumper,
        ControllerButton::LeftTrigger,
        ControllerButton::RightTrigger,
        ControllerButton::Select,
        ControllerButton::Start,
        ControllerButton::South,
        ControllerButton::East,
        ControllerButton::West,
        ControllerButton::North,
    ];
    CANDIDATES
        .into_iter()
        .find(|&btn| (mask & ControllerLiveState::button_bit(btn)) != 0)
}

fn pick_restorable_display_mode(
    outputs: &[crate::system::display::DisplayOutput],
    saved: &crate::config::DisplayConfig,
) -> Option<(String, String)> {
    let saved_mode = saved.mode.as_deref()?.trim();
    if saved_mode.is_empty() {
        return None;
    }

    let output = saved
        .output
        .as_deref()
        .and_then(|name| outputs.iter().find(|o| o.enabled && o.name == name))
        .or_else(|| outputs.iter().find(|o| o.enabled))?;

    if let Some(exact) = output.modes.iter().find(|m| m.mode_arg() == saved_mode) {
        return (!exact.current).then(|| (output.name.clone(), exact.mode_arg()));
    }

    // Fallback: match WxH@Hz loosely in case driver decimal formatting changed across updates.
    let (res, refresh_str) = saved_mode.split_once('@')?;
    let (w_str, h_str) = res.split_once('x')?;
    let (w, h) = (w_str.parse::<u32>().ok()?, h_str.parse::<u32>().ok()?);
    let hz_trimmed = refresh_str.trim();
    let hz_numeric = hz_trimmed
        .strip_suffix("Hz")
        .or_else(|| hz_trimmed.strip_suffix("hz"))
        .unwrap_or(hz_trimmed);
    let preferred_hz = hz_numeric.trim().parse::<f32>().ok();
    let best = output.pick_best_mode_for_resolution(w, h, preferred_hz)?;
    (!best.current).then(|| (output.name.clone(), best.mode_arg()))
}

fn flatten_display_modes(
    outputs: &ToolResult<Vec<crate::system::display::DisplayOutput>>,
) -> Vec<DisplayModeRow> {
    let ToolResult::Available(outputs) = outputs else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for output in outputs {
        for mode in &output.modes {
            rows.push(DisplayModeRow {
                output: output.name.clone(),
                mode_arg: mode.mode_arg(),
                label: format!("{}: {}", output.name, mode.label()),
                current: mode.current,
            });
        }
    }
    rows
}
