//! `eframe::App` implementation and UI module exports.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Returns `true` (and clears the flag) if the user chose to restart after an update.
#[must_use]
pub fn take_restart_requested() -> bool {
    RESTART_REQUESTED.swap(false, Ordering::AcqRel)
}

use chrono::{Local, Timelike};
use eframe::egui;

use crate::addons::default_addons_dir;
use crate::addons::service::{AddonEvent, AddonService};
use crate::config::{AppConfig, TrackpadClickAction};
use crate::input::cec::{CecEvent, CecService};
use crate::input::gamepad::GamepadListener;
use crate::input::hw_keys::HardwareKeyListener;
use crate::input::{
    GamepadEvent, NavAction, RIGHT_STICK_SCROLL_DEADZONE, poll_keyboard_actions,
    poll_keyboard_text, poll_pressed_keyboard_keys,
};
use crate::moonlight::service::{MoonlightService, StreamSuspension};
use crate::state::navigation::{LibraryView, SettingsCategory, SettingsSubPage};
use crate::state::{AppCommand, AppState};
use crate::system::power::{BatteryInfo, IdleAction, IdlePowerState, PowerAction};
use crate::system::service::SystemService;
use crate::system::updater;
use crate::ui::library::IconCache;
use crate::ui::perf_overlay::{
    ActivityState, PerfStatsTracker, RepaintGateInput, evaluate_repaint_gate,
};
use crate::ui::toast::ToastQueue;

pub mod confirm_modal;
pub mod controller_tester;
pub mod controls;
pub mod dropdown_modal;
pub mod glyphs;
pub mod library;
pub mod osk_widget;
pub mod pairing_modal;
pub mod perf_overlay;
pub mod settings_view;
pub mod sidebar;
pub(crate) mod status_icons;
pub mod stream_warning_modal;
pub mod system_sidebar;
pub mod theme;
pub mod toast;
pub mod top_bar;
pub mod update_modal;

/// Unique key identifying the focused Library view & tile for scroll-on-change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LibraryScrollKey {
    pub(crate) view: LibraryView,
    pub(crate) index: usize,
}

/// Unique key identifying the focused fullscreen Settings row for scroll-on-change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SettingsScrollKey {
    pub(crate) category: SettingsCategory,
    pub(crate) sub_page: SettingsSubPage,
    pub(crate) index: Option<usize>,
}

/// Caches formatted UI chrome strings and scroll focus state across frames to avoid per-frame
/// heap allocations in the top bar, settings, OSK, controller tester, and library view.
#[derive(Default)]
pub(crate) struct UiStringCache {
    clock_hm: Option<(u32, u32)>,
    clock_text: String,
    battery_state: Option<BatteryInfo>,
    battery_text: String,
    tile_count: Option<(usize, &'static str)>,
    tile_count_label: String,
    version_tag: String,
    pub(crate) last_scrolled_tile: Option<LibraryScrollKey>,
    pub(crate) last_scrolled_settings: Option<SettingsScrollKey>,
    pub(crate) last_scrolled_dropdown: Option<usize>,
    pub(crate) right_stick_scroll_delta: f32,
    pub(crate) confirm_pulse: f32,
    pub(crate) osk_preview_buf: String,
    pub(crate) scratch_buf: String,
    pub(crate) status_icons: status_icons::StatusIcons,
    pub(crate) topbar_gamepad_rects: Vec<(String, egui::Rect)>,
}

impl UiStringCache {
    pub(crate) fn clock_text(&mut self) -> &str {
        let now = Local::now();
        let key = (now.hour(), now.minute());
        if self.clock_hm != Some(key) {
            self.clock_hm = Some(key);
            self.clock_text.clear();
            let _ = write!(self.clock_text, "{:02}:{:02}", key.0, key.1);
        }
        &self.clock_text
    }

    pub(crate) fn version_tag(&mut self) -> &str {
        if self.version_tag.is_empty() {
            self.version_tag = updater::current_version().to_tag();
        }
        &self.version_tag
    }

    pub(crate) fn battery_text(&mut self, battery: BatteryInfo) -> &str {
        if self.battery_state != Some(battery) {
            self.battery_state = Some(battery);
            self.battery_text.clear();
            let _ = write!(self.battery_text, "{}%", battery.percent);
        }
        &self.battery_text
    }

    pub(crate) fn tile_count_label(
        &mut self,
        count: usize,
        singular: &'static str,
        plural: &'static str,
        empty: &'static str,
    ) -> &str {
        if self.tile_count != Some((count, singular)) {
            self.tile_count = Some((count, singular));
            self.tile_count_label.clear();
            match count {
                0 => self.tile_count_label.push_str(empty),
                1 => {
                    let _ = write!(self.tile_count_label, "1 {singular}");
                }
                n => {
                    let _ = write!(self.tile_count_label, "{n} {plural}");
                }
            }
        }
        &self.tile_count_label
    }
}

/// Root `eframe` application holding launcher state, gamepad listener, Moonlight, Addons, and System.
pub struct LauncherApp {
    runtime_handle: tokio::runtime::Handle,
    state: AppState,
    gamepad: GamepadListener,
    hw_keys: HardwareKeyListener,
    cec: CecService,
    moonlight: MoonlightService,
    addons: AddonService,
    system: SystemService,
    icon_cache: IconCache,
    ui_cache: UiStringCache,
    stream_suspension: Arc<StreamSuspension>,
    config_path: Option<PathBuf>,
    config_dirty: bool,
    config_save_lock: Arc<Mutex<()>>,
    config_save_seq: Arc<AtomicU64>,
    last_applied_perf_mode: bool,
    toast_queue: ToastQueue,
    perf_tracker: PerfStatsTracker,
    activity_state: ActivityState,
    frame_started_at: Instant,
    confirm_pulse_at: Option<Instant>,
    last_resource_refresh: Option<Instant>,
    resource_refresh_ticks: u32,
    idle_power: IdlePowerState,
    right_stick_scroll_y: f32,
    last_scroll_tick: Instant,
    cursor_hidden: bool,
    hidden_pointer_anchor: Option<egui::Pos2>,
    last_cursor_visible_sent: Option<bool>,
    pointer_cursor: egui::CustomCursorImage,
}

impl LauncherApp {
    /// Constructs a new [`LauncherApp`], applying fonts/theme and starting background services.
    #[must_use]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: AppConfig,
        config_path: Option<PathBuf>,
        runtime_handle: &tokio::runtime::Handle,
    ) -> Self {
        let perf_mode = config.performance_mode;
        let check_updates = config.check_updates_on_startup;
        theme::configure_fonts(&cc.egui_ctx);
        theme::apply_theme(&cc.egui_ctx, perf_mode);

        let stream_suspension = StreamSuspension::new();
        let tester_active = Arc::new(AtomicBool::new(false));
        let gamepad = GamepadListener::spawn(
            cc.egui_ctx.clone(),
            Arc::clone(&stream_suspension),
            tester_active,
        );
        let hw_keys = HardwareKeyListener::spawn(runtime_handle, &cc.egui_ctx);
        let cec = CecService::start(
            runtime_handle,
            &cc.egui_ctx,
            Arc::clone(&stream_suspension),
            config.controller.hdmi_cec_enabled,
        );
        let moonlight = MoonlightService::start(
            runtime_handle,
            cc.egui_ctx.clone(),
            &config,
            Arc::clone(&stream_suspension),
        );
        let addons_dir = default_addons_dir()
            .inspect_err(|err| tracing::warn!("Could not resolve addons directory: {err}"))
            .ok();
        let addons = AddonService::start(
            runtime_handle,
            cc.egui_ctx.clone(),
            addons_dir,
            Arc::clone(&stream_suspension),
        );
        let system = SystemService::start(
            runtime_handle,
            cc.egui_ctx.clone(),
            Arc::clone(&stream_suspension),
            config.power,
            config.controller.clone(),
            perf_mode,
        );
        system.update_bluetooth_context(
            0,
            false,
            config.bluetooth.auto_connect_controllers,
            config.bluetooth.auto_pair_discovery_mode,
            config.bluetooth.known_controllers.clone(),
        );
        if check_updates {
            system.check_for_updates(false);
        }
        if config.display.output.is_some() || config.display.mode.is_some() {
            system.refresh_display();
        }
        let icon_cache = IconCache::new(
            runtime_handle.clone(),
            cc.egui_ctx.clone(),
            Arc::clone(&stream_suspension),
        );

        let now = Instant::now();
        Self {
            runtime_handle: runtime_handle.clone(),
            state: AppState::new(config),
            gamepad,
            hw_keys,
            cec,
            moonlight,
            addons,
            system,
            icon_cache,
            ui_cache: UiStringCache::default(),
            stream_suspension,
            config_path,
            config_dirty: false,
            config_save_lock: Arc::new(Mutex::new(())),
            config_save_seq: Arc::new(AtomicU64::new(0)),
            last_applied_perf_mode: perf_mode,
            toast_queue: ToastQueue::default(),
            perf_tracker: PerfStatsTracker::default(),
            activity_state: ActivityState::Idle,
            frame_started_at: now,
            confirm_pulse_at: None,
            last_resource_refresh: None,
            resource_refresh_ticks: 0,
            idle_power: IdlePowerState::new(now),
            right_stick_scroll_y: 0.0,
            last_scroll_tick: now,
            cursor_hidden: false,
            hidden_pointer_anchor: None,
            last_cursor_visible_sent: None,
            pointer_cursor: build_pointer_cursor_image(),
        }
    }

    fn flush_config_sync(&mut self) {
        // Hold the save lock and bump the sequence number so any still-queued async save task
        // cannot race with or overwrite this final snapshot (especially before `exit(75)`).
        let _guard = self
            .config_save_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.config_save_seq.fetch_add(1, Ordering::AcqRel);
        if !self.config_dirty {
            return;
        }
        self.config_dirty = false;
        if let Some(path) = self.config_path.as_deref()
            && let Err(err) = self.state.config.save_to_path(path)
        {
            tracing::warn!("Failed to flush config to {}: {err}", path.display());
        }
    }

    fn save_config_async(&mut self) {
        let Some(path) = self.config_path.clone() else {
            return;
        };
        self.config_dirty = true;
        let seq = self.config_save_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let save_lock = Arc::clone(&self.config_save_lock);
        let save_seq = Arc::clone(&self.config_save_seq);
        let cfg_snapshot = self.state.config.clone();
        self.runtime_handle.spawn_blocking(move || {
            let _guard = save_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if save_seq.load(Ordering::Acquire) != seq {
                return;
            }
            if let Err(err) = cfg_snapshot.save_to_path(&path) {
                tracing::warn!("Failed to save config to {}: {err}", path.display());
            }
        });
    }

    fn prune_icon_cache(&mut self) {
        self.icon_cache.retain_paths(
            self.state
                .installed_addons
                .iter()
                .filter_map(|addon| addon.icon_path.as_deref()),
        );
    }

    #[expect(
        clippy::too_many_lines,
        reason = "flat dispatch over all AppCommand variants"
    )]
    fn dispatch_commands(&mut self, ctx: &egui::Context) {
        for command in self.state.drain_commands() {
            match command {
                AppCommand::SaveConfig => {
                    self.save_config_async();
                }
                AppCommand::SyncConfig => {
                    self.moonlight.sync_config(&self.state.config);
                }
                AppCommand::SyncPerformanceMode(enabled) => {
                    self.system.set_performance_mode(enabled);
                    self.moonlight.set_performance_mode(enabled);
                }
                AppCommand::SyncMoonlightConf => {
                    let display_mode = self.state.active_display_mode();
                    self.moonlight.sync_moonlight_conf(
                        self.state.config.stream,
                        display_mode,
                        self.state.config.locale.language,
                    );
                }
                AppCommand::UpdateBluetoothContext => {
                    self.sync_bt_context();
                }
                AppCommand::SyncControllerProfiles => {
                    self.system
                        .sync_controller_profiles(self.state.config.controller.clone());
                }
                AppCommand::RefreshControllerHardware => {
                    self.system.refresh_controller_hardware();
                }
                AppCommand::SetHdmiCecEnabled(enabled) => {
                    self.cec.set_enabled(enabled);
                }
                AppCommand::UpdatePowerPolicy => {
                    self.system.update_power_policy(self.state.config.power);
                }
                AppCommand::SetScreenBlanked(blanked) => {
                    self.system.set_screen_blanked(blanked);
                }
                AppCommand::ApplyLanguage(lang) => {
                    self.system.apply_language(lang);
                }
                AppCommand::ApplyCountry(country) => {
                    self.system.apply_country(country);
                }
                AppCommand::WakeHost { host_id } => {
                    if let Some(host) = self.find_host(&host_id) {
                        self.moonlight.wake_host(host);
                    } else {
                        self.clear_stale_progress_banner();
                    }
                }
                AppCommand::ShutdownHost { host_id } => {
                    if let Some(host) = self.find_host(&host_id) {
                        self.moonlight.shutdown_host(host);
                    } else {
                        self.clear_stale_progress_banner();
                    }
                }
                AppCommand::RefreshHostApps { host_id } => {
                    if let Some(host) = self.find_host(&host_id) {
                        self.moonlight.refresh_apps(host);
                    } else {
                        self.clear_stale_progress_banner();
                    }
                }
                AppCommand::StartPair { host_id } => {
                    if let Some(host) = self.find_host(&host_id) {
                        self.moonlight.start_pair(host);
                    }
                }
                AppCommand::CancelPair => {
                    self.moonlight.cancel_pair();
                }
                AppCommand::StartHostDiscovery => {
                    self.moonlight
                        .start_discovery(crate::moonlight::discovery::ACTIVE_DISCOVERY_DURATION);
                }
                AppCommand::StopHostDiscovery => {
                    self.moonlight.stop_discovery();
                }
                AppCommand::LaunchStream { host_id, app_name } => {
                    if !self.stream_suspension.is_active()
                        && let Some(host) = self.find_host(&host_id)
                    {
                        let settings = host.effective_stream_settings(&self.state.config.stream);
                        let display_mode = self.state.active_display_mode();
                        let display_hz = self.state.active_display_refresh_hz();
                        let lightbar_mode = self.state.config.controller.lightbar_mode;
                        let capture_post_stream =
                            self.state.config.stream_health.post_stream_analysis;
                        self.moonlight.launch_stream(
                            host,
                            app_name,
                            settings,
                            display_mode,
                            display_hz,
                            lightbar_mode,
                            capture_post_stream,
                        );
                    } else {
                        self.clear_stale_progress_banner();
                    }
                }
                AppCommand::RunStreamHealthCheck {
                    host_id,
                    pending_launch,
                } => {
                    let host = host_id.as_deref().and_then(|id| self.find_host(id));
                    let settings = host.as_ref().map_or(self.state.config.stream, |h| {
                        h.effective_stream_settings(&self.state.config.stream)
                    });
                    let host_target = host.map(|h| (h.name, h.address));
                    let display_mode = self.state.active_display_mode();
                    let display_hz = self.state.active_display_refresh_hz();
                    self.moonlight.run_stream_health_check(
                        display_hz,
                        settings,
                        display_mode,
                        host_target,
                        pending_launch,
                    );
                }
                AppCommand::QuitHostApp { host_id } => {
                    if let Some(host) = self.find_host(&host_id) {
                        self.moonlight.quit_host_app(host);
                    } else {
                        self.clear_stale_progress_banner();
                    }
                }
                AppCommand::InstallAddon { repo_url } => {
                    self.addons.install_from_github(repo_url);
                }
                AppCommand::UpdateAddon { addon_id } => {
                    if let Some(addon) = self.find_addon(&addon_id) {
                        self.addons.update_addon(addon);
                    } else {
                        self.clear_stale_progress_banner();
                    }
                }
                AppCommand::UninstallAddon { addon_id } => {
                    if let Some(addon) = self.find_addon(&addon_id) {
                        self.addons.uninstall_addon(addon);
                    } else {
                        self.clear_stale_progress_banner();
                    }
                }
                AppCommand::LaunchAddon { addon_id } => {
                    if !self.stream_suspension.is_active()
                        && let Some(addon) = self.find_addon(&addon_id)
                    {
                        self.addons.launch_addon(addon);
                    } else {
                        self.clear_stale_progress_banner();
                    }
                }
                AppCommand::RefreshWifi { rescan } => {
                    let force_emit = rescan
                        || self.state.system_ui.wifi_scanning
                        || self.state.status_banner.as_deref()
                            == Some("Scanning Wi-Fi networks...");
                    self.system.refresh_wifi(rescan, force_emit);
                }
                AppCommand::SetWifiPower(on) => self.system.set_wifi_power(on),
                AppCommand::RefreshDeviceNetworkInfo => {
                    let force_emit = self.state.status_banner.as_deref()
                        == Some("Refreshing device network info...");
                    self.system.refresh_device_network_info(force_emit);
                }
                AppCommand::RefreshResources { include_storage } => {
                    self.last_resource_refresh = Some(Instant::now());
                    self.system.refresh_resources(include_storage);
                }
                AppCommand::RefreshSshStatus => self.system.refresh_ssh_status(),
                AppCommand::SetSshEnabled(enable) => self.system.set_ssh_enabled(enable),
                AppCommand::ConnectWifi { ssid, password } => {
                    self.system.connect_wifi(ssid, password);
                }
                AppCommand::DisconnectWifi => self.system.disconnect_wifi(),
                AppCommand::ForgetWifi { ssid } => self.system.forget_wifi(ssid),
                AppCommand::RefreshBluetooth => self.system.refresh_bluetooth(),
                AppCommand::SetBluetoothPower(on) => self.system.set_bluetooth_power(on),
                AppCommand::StartBluetoothScan => self.system.start_bluetooth_scan(),
                AppCommand::StopBluetoothScan => self.system.stop_bluetooth_scan(),
                AppCommand::PairConnectBluetooth { mac } => {
                    self.system.pair_connect_bluetooth(mac);
                }
                AppCommand::DisconnectBluetooth { mac } => self.system.disconnect_bluetooth(mac),
                AppCommand::RemoveBluetooth { mac } => self.system.remove_bluetooth(mac),
                AppCommand::RefreshDisplay => self.system.refresh_display(),
                AppCommand::ApplyDisplayMode { output, mode_arg } => {
                    self.system.apply_display_mode(output, mode_arg);
                }
                AppCommand::SetBrightness(pct) => self.system.set_brightness(pct),
                AppCommand::StepBrightness(delta) => self.system.step_brightness(delta),
                AppCommand::RefreshAudio => {
                    let force_emit =
                        self.state.status_banner.as_deref() == Some("Refreshing audio devices...");
                    self.system.refresh_audio(force_emit);
                }
                AppCommand::SetDefaultAudioSink(id) => self.system.set_default_audio_sink(id),
                AppCommand::SetAudioVolume(pct) => self.system.set_audio_volume(pct),
                AppCommand::StepAudioVolume(delta) => self.system.step_audio_volume(delta),
                AppCommand::ToggleAudioMute => self.system.toggle_audio_mute(),
                AppCommand::PlayTestTone => self.system.play_test_tone(),
                AppCommand::RunAudioDiagnostics => self.system.run_audio_diagnostics(),
                AppCommand::RestartAudioStack => self.system.restart_audio_stack(),
                AppCommand::ResetWirePlumberState => self.system.reset_wireplumber_state(),
                AppCommand::RunNetworkTest { host_target } => {
                    self.system.run_network_test(host_target);
                }
                AppCommand::ExecutePowerAction(action) => {
                    self.flush_config_sync();
                    self.system.execute_power_action(action);
                }
                AppCommand::ExitToTerminal => {
                    self.flush_config_sync();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                AppCommand::CheckForUpdates { manual } => {
                    self.system.check_for_updates(manual);
                }
                AppCommand::InstallUpdate { tag } => {
                    self.flush_config_sync();
                    self.system.install_update(tag);
                }
                AppCommand::RestartLauncher => {
                    self.flush_config_sync();
                    RESTART_REQUESTED.store(true, Ordering::Release);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn drain_addon_events(&mut self) {
        let mut prune_icons = false;
        let mut invalidated_icons: Vec<PathBuf> = Vec::new();
        for event in self.addons.drain_events() {
            match &event {
                AddonEvent::CatalogLoaded(_)
                | AddonEvent::UninstallFinished { result: Ok(()), .. } => {
                    prune_icons = true;
                }
                AddonEvent::UpdateFinished {
                    addon_id,
                    result: Ok(updated),
                    ..
                } => {
                    if let Some(old_path) = self
                        .state
                        .installed_addons
                        .iter()
                        .find(|a| a.manifest.id == *addon_id)
                        .and_then(|a| a.icon_path.clone())
                    {
                        invalidated_icons.push(old_path);
                    }
                    if let Some(new_path) = updated.icon_path.clone() {
                        invalidated_icons.push(new_path);
                    }
                    prune_icons = true;
                }
                _ => {}
            }
            self.state.apply_addon_event(event);
        }
        for path in &invalidated_icons {
            self.icon_cache.invalidate(path);
        }
        if prune_icons {
            self.prune_icon_cache();
        }
    }

    fn sync_bt_context(&self) {
        self.system.update_bluetooth_context(
            self.state.status.connected_gamepads,
            self.state.is_bluetooth_manual_ui_active(),
            self.state.config.bluetooth.auto_connect_controllers,
            self.state.config.bluetooth.auto_pair_discovery_mode,
            self.state.config.bluetooth.known_controllers.clone(),
        );
    }

    fn find_host(&self, host_id: &str) -> Option<crate::config::HostConfig> {
        self.state
            .config
            .hosts
            .iter()
            .find(|h| h.id == host_id)
            .cloned()
    }

    fn find_addon(&self, addon_id: &str) -> Option<crate::addons::InstalledAddon> {
        self.state
            .installed_addons
            .iter()
            .find(|a| a.manifest.id == addon_id)
            .cloned()
    }

    fn clear_stale_progress_banner(&mut self) {
        if self
            .state
            .status_banner
            .as_deref()
            .is_some_and(|msg| msg.ends_with("..."))
        {
            self.state.status_banner = None;
        }
    }

    fn apply_cursor_visibility(&mut self, ctx: &egui::Context) {
        let want_visible = !self.cursor_hidden;
        if self.last_cursor_visible_sent != Some(want_visible) {
            self.last_cursor_visible_sent = Some(want_visible);
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(want_visible));
        }
        if self.cursor_hidden {
            ctx.set_cursor_image(None);
            ctx.set_cursor_icon(egui::CursorIcon::None);
        } else {
            // `egui 0.38` keeps `PlatformOutput::cursor_icon` sticky between frames, so always
            // restore `Default` + our embedded RGBA cursor (which uploads directly via `wl_shm`
            // on minimal Wayland/cage systems even when no XCursor theme package is installed).
            ctx.set_cursor_icon(egui::CursorIcon::Default);
            ctx.set_cursor_image(Some(self.pointer_cursor.clone()));
        }
    }
}

/// Detects genuine mouse, laptop trackpad, `DualSense` touchpad, scroll, or touch input that should
/// reveal the hidden cursor. Uses accumulated displacement from `hidden_anchor` so slow,
/// high-frequency touchpad movements (`< 1px` per frame) still wake the cursor immediately.
fn detect_pointer_wake(
    events: &[egui::Event],
    latest_pos: Option<egui::Pos2>,
    delta: egui::Vec2,
    hidden_anchor: Option<egui::Pos2>,
) -> bool {
    if delta.length_sq() >= 0.5 {
        return true;
    }
    for event in events {
        match event {
            egui::Event::PointerMoved(pos) => {
                if hidden_anchor.is_none_or(|anchor| (*pos - anchor).length_sq() >= 1.0) {
                    return true;
                }
            }
            egui::Event::MouseWheel { .. } | egui::Event::Touch { .. } => {
                return true;
            }
            egui::Event::PointerButton {
                button,
                pressed: true,
                ..
            } if *button != egui::PointerButton::Primary => {
                return true;
            }
            _ => {}
        }
    }
    if let (Some(pos), Some(anchor)) = (latest_pos, hidden_anchor)
        && (pos - anchor).length_sq() >= 1.0
    {
        return true;
    }
    false
}

/// Builds a crisp 20×20 white-with-dark-outline RGBA arrow cursor stored in a shared `Arc<[u8]>`.
/// `egui-winit` dedupes custom cursors by `Arc::as_ptr`, avoiding per-frame uploads while
/// guaranteeing a visible pointer under `cage` even without `XCursor` themes installed.
fn build_pointer_cursor_image() -> egui::CustomCursorImage {
    const ROWS: [&str; 20] = [
        "#...................",
        "##..................",
        "#W#.................",
        "#WW#................",
        "#WWW#...............",
        "#WWWW#..............",
        "#WWWWW#.............",
        "#WWWWWW#............",
        "#WWWWWWW#...........",
        "#WWWWWWWW#..........",
        "#WWWWWWWWW#.........",
        "#WWWWWWWWWW#........",
        "#WWWWWW#####........",
        "#WWW#WW#............",
        "#WW#.#WW#...........",
        "#W#..#WW#...........",
        "##....#WW#..........",
        "#.....#WW#..........",
        ".......##...........",
        "....................",
    ];
    let mut rgba = Vec::with_capacity(20 * 20 * 4);
    for row in ROWS {
        for ch in row.bytes() {
            let px: [u8; 4] = match ch {
                b'#' => [16, 20, 30, 255],
                b'W' => [248, 250, 255, 255],
                _ => [0, 0, 0, 0],
            };
            rgba.extend_from_slice(&px);
        }
    }
    egui::CustomCursorImage {
        rgba: Arc::from(rgba),
        size: [20, 20],
        hotspot: [0, 0],
    }
}

impl eframe::App for LauncherApp {
    #[expect(
        clippy::too_many_lines,
        reason = "main event-driven logic loop draining services, input, idle power, and wakeup scheduling"
    )]
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let frame_start = Instant::now();
        self.frame_started_at = frame_start;

        for event in self.moonlight.drain_events() {
            self.state.apply_moonlight_event(event);
        }
        self.drain_addon_events();
        for event in self.system.drain_events() {
            self.state.apply_system_event(event);
        }

        // Always process laptop hardware volume/brightness Fn keys (even while streaming!).
        let hw_keys: Vec<_> = self.hw_keys.drain_keys().collect();
        for key in hw_keys {
            let _ = self.state.handle_keyboard_hotkey(key, true);
        }

        // Drain HDMI-CEC events: status & volume/mute apply anytime; nav/digits apply when awake.
        let cec_events: Vec<_> = self.cec.drain_events().collect();
        let mut pending_cec_ui: Vec<CecEvent> = Vec::new();
        for ev in cec_events {
            match ev {
                CecEvent::StatusChanged(status) => {
                    self.state.system_ui.hdmi_cec_status = Some(status);
                }
                CecEvent::MediaKey(key) => {
                    let _ = self.state.handle_keyboard_hotkey(key, true);
                }
                nav_or_digit => pending_cec_ui.push(nav_or_digit),
            }
        }

        // Suspend input processing, texture uploads, decorative animations, and idle repaints
        // while a Moonlight stream or addon is actively running.
        if self.stream_suspension.is_active() {
            self.activity_state = ActivityState::Streaming;
            self.confirm_pulse_at = None;
            self.ui_cache.confirm_pulse = 0.0;
            self.state.system_ui.bluetooth_pairing_window_until = None;
            self.dispatch_commands(ctx);
            return;
        }

        let now = frame_start;
        self.icon_cache.poll_decoded();
        self.state.check_remap_timeout(now);
        self.state.tick_controller_tester(now);

        let mut had_user_activity = false;
        let mut had_gamepad_input = false;
        let mut had_confirm_press = false;
        let mut toggle_cursor_requested = false;

        for ev in pending_cec_ui {
            had_user_activity = true;
            had_gamepad_input = true;
            match ev {
                CecEvent::Nav(action) => {
                    if action == NavAction::Confirm {
                        had_confirm_press = true;
                    }
                    self.state.handle_action(action);
                }
                CecEvent::Digit(ch) => {
                    if let Some(osk) = self.state.osk.as_mut() {
                        osk.push_char(ch);
                    }
                }
                CecEvent::MediaKey(_) | CecEvent::StatusChanged(_) => {}
            }
        }
        for event in self.gamepad.drain_events() {
            match event {
                GamepadEvent::Action { action, source } => {
                    if !self.state.is_controller_permitted_for_ui(
                        source.info.profile_key.as_deref(),
                        source.is_primary,
                    ) {
                        continue;
                    }
                    self.state.active_gamepad = Some(source.info);
                    had_user_activity = true;
                    had_gamepad_input = true;
                    if action == NavAction::Confirm {
                        had_confirm_press = true;
                    }
                    self.state.handle_action(action);
                }
                GamepadEvent::ButtonPressed { button, source } => {
                    if !self.state.is_controller_permitted_for_ui(
                        source.info.profile_key.as_deref(),
                        source.is_primary,
                    ) {
                        continue;
                    }
                    self.state.active_gamepad = Some(source.info);
                    had_user_activity = true;
                    had_gamepad_input = true;
                    if self
                        .state
                        .glyphs()
                        .effective_button(crate::config::BindableAction::Confirm)
                        == button
                    {
                        had_confirm_press = true;
                    }
                    self.state.handle_controller_button(button);
                }
                GamepadEvent::ButtonReleased { button, source } => {
                    if !self.state.is_controller_permitted_for_ui(
                        source.info.profile_key.as_deref(),
                        source.is_primary,
                    ) {
                        continue;
                    }
                    self.state.handle_controller_button_released(button);
                }
                GamepadEvent::RightStickScroll { value, source } => {
                    if let Some(src) = source {
                        if !self.state.is_controller_permitted_for_ui(
                            src.info.profile_key.as_deref(),
                            src.is_primary,
                        ) {
                            continue;
                        }
                        if value.abs() >= RIGHT_STICK_SCROLL_DEADZONE {
                            self.state.active_gamepad = Some(src.info);
                            had_user_activity = true;
                            had_gamepad_input = true;
                        }
                    }
                    self.right_stick_scroll_y = value;
                }
                GamepadEvent::TrackpadClick { source } => {
                    if !self.state.is_controller_permitted_for_ui(
                        source.info.profile_key.as_deref(),
                        source.is_primary,
                    ) {
                        continue;
                    }
                    self.state.active_gamepad = Some(source.info);
                    had_user_activity = true;
                    if self.state.handle_trackpad_click() {
                        toggle_cursor_requested = true;
                    }
                }
                GamepadEvent::LiveState(live) => {
                    if live.pressed_mask != 0 || live.left_trigger > 0.1 || live.right_trigger > 0.1
                    {
                        had_user_activity = true;
                        had_gamepad_input = true;
                    }
                    self.state.apply_live_controller_state(live, now);
                }
                GamepadEvent::ConnectedCount(count) => {
                    self.state.status.connected_gamepads = count;
                    if count == 0 {
                        self.right_stick_scroll_y = 0.0;
                        self.state.held_gamepad_buttons = 0;
                        self.state.session_ui_control_ids.clear();
                    } else {
                        self.state.system_ui.bluetooth_pairing_window_until = None;
                    }
                    self.state.clamp_settings_and_addons_focus();
                    self.sync_bt_context();
                    self.system.refresh_controller_hardware();
                }
                GamepadEvent::ConnectedKeys(keys) => {
                    self.state.update_connected_gamepad_keys(keys);
                }
                GamepadEvent::ActiveController(info) => {
                    if info.is_none() || self.state.active_gamepad.is_none() {
                        self.state.active_gamepad = info;
                    }
                }
            }
        }

        // Check custom keyboard hotkeys & hotkey capture before default navigation keys.
        let mut consumed_by_hotkey = false;
        for key in poll_pressed_keyboard_keys(ctx) {
            if self.state.handle_keyboard_hotkey(key, false) {
                had_user_activity = true;
                consumed_by_hotkey = true;
            }
        }

        let osk_open = self.state.osk.is_some();
        let at_library_root = self.state.is_at_library_root();
        if !consumed_by_hotkey {
            let kb_actions = poll_keyboard_actions(ctx, osk_open, at_library_root);
            if !kb_actions.is_empty() {
                had_user_activity = true;
            }
            for action in kb_actions {
                if action == NavAction::Confirm {
                    had_confirm_press = true;
                }
                self.state.handle_action(action);
            }
        }

        if let Some(osk) = self.state.osk.as_mut() {
            if ctx.input(|i| i.key_pressed(egui::Key::F1)) && osk.is_masked() {
                had_user_activity = true;
                osk.toggle_reveal();
            }
            for ch in poll_keyboard_text(ctx) {
                had_user_activity = true;
                osk.push_char(ch);
            }
        }

        // Pointer / DualSense touchpad / laptop trackpad movement reveals the cursor;
        // controller input hides it when auto-hide is enabled.
        let (pointer_woke, pointer_primary_clicked, pointer_pos) = ctx.input(|i| {
            let latest_pos = i.pointer.latest_pos();
            let woke = detect_pointer_wake(
                &i.events,
                latest_pos,
                i.pointer.delta(),
                self.hidden_pointer_anchor,
            );
            (woke, i.pointer.primary_clicked(), latest_pos)
        });
        if pointer_woke {
            had_user_activity = true;
            self.cursor_hidden = false;
            self.hidden_pointer_anchor = None;
        } else if toggle_cursor_requested {
            self.cursor_hidden = !self.cursor_hidden;
            self.hidden_pointer_anchor = self.cursor_hidden.then_some(pointer_pos).flatten();
        } else if had_gamepad_input && self.state.config.controller.auto_hide_cursor {
            if !self.cursor_hidden {
                self.cursor_hidden = true;
                self.hidden_pointer_anchor = pointer_pos;
            }
        } else if !self.state.config.controller.auto_hide_cursor {
            self.cursor_hidden = false;
            self.hidden_pointer_anchor = None;
        }

        // When the cursor is hidden (e.g. accidental DualSense touchpad click without moving
        // the cursor first), apply the configured TrackpadClickAction cleanly (never injecting
        // blind Confirm clicks while the OSK is open).
        if pointer_primary_clicked {
            had_user_activity = true;
            if self.cursor_hidden && self.state.osk.is_none() {
                match self.state.config.controller.trackpad_click_action {
                    TrackpadClickAction::LeftClick => {
                        self.cursor_hidden = false;
                        self.hidden_pointer_anchor = None;
                    }
                    TrackpadClickAction::Confirm
                    | TrackpadClickAction::ContextMenu
                    | TrackpadClickAction::ToggleCursor
                    | TrackpadClickAction::Disabled => {
                        if self.state.handle_trackpad_click() {
                            self.cursor_hidden = !self.cursor_hidden;
                            self.hidden_pointer_anchor =
                                self.cursor_hidden.then_some(pointer_pos).flatten();
                        }
                    }
                }
            }
        }

        // Compute smooth right-stick menu scroll delta (disabled inside OSK / Controller Tester).
        // Allow up to 100 ms per frame so 30 Hz displays (33.3 ms nominal) scroll at full speed.
        let dt = now
            .saturating_duration_since(self.last_scroll_tick)
            .as_secs_f32()
            .clamp(0.0, 0.10);
        self.last_scroll_tick = now;
        let allow_right_stick_scroll = self.right_stick_scroll_y.abs()
            >= RIGHT_STICK_SCROLL_DEADZONE
            && self.state.osk.is_none()
            && self.state.controller_tester.is_none();
        self.ui_cache.right_stick_scroll_delta = if allow_right_stick_scroll {
            self.right_stick_scroll_y * 650.0 * dt
        } else {
            0.0
        };

        if had_user_activity && self.idle_power.record_activity(now) {
            self.system.set_screen_blanked(false);
        }

        let idle_suppressed = self.stream_suspension.is_active()
            || self.state.is_update_installing()
            || self.state.system_ui.bluetooth_pairing_busy;
        match self
            .idle_power
            .evaluate(now, self.state.config.power, idle_suppressed)
        {
            IdleAction::None => {}
            IdleAction::BlankScreen => self.system.set_screen_blanked(true),
            IdleAction::Sleep => self.system.execute_power_action(PowerAction::Suspend),
        }

        self.gamepad
            .set_tester_active(self.state.controller_tester.is_some());

        self.dispatch_commands(ctx);

        // Re-check after command dispatch so launching a stream does not schedule a minute timer.
        if self.stream_suspension.is_active() {
            self.activity_state = ActivityState::Streaming;
            self.confirm_pulse_at = None;
            self.ui_cache.confirm_pulse = 0.0;
            return;
        }

        let perf_mode = self.state.config.performance_mode;
        if perf_mode != self.last_applied_perf_mode {
            self.last_applied_perf_mode = perf_mode;
            theme::apply_theme(ctx, perf_mode);
            self.system.set_performance_mode(perf_mode);
            self.moonlight.set_performance_mode(perf_mode);
        }

        theme::sync_zoom_factor(ctx, self.state.config.ui_scale);

        let now = Instant::now();
        if had_confirm_press && !perf_mode {
            self.confirm_pulse_at = Some(now);
        }
        self.ui_cache.confirm_pulse = if perf_mode {
            self.confirm_pulse_at = None;
            0.0
        } else if let Some(started) = self.confirm_pulse_at {
            let elapsed = now.saturating_duration_since(started).as_secs_f32();
            if elapsed >= theme::CONFIRM_PULSE_DURATION_SECS {
                self.confirm_pulse_at = None;
                0.0
            } else {
                1.0 - theme::ease_out_cubic(elapsed / theme::CONFIRM_PULSE_DURATION_SECS)
            }
        } else {
            0.0
        };

        self.toast_queue
            .sync_with_banner(&mut self.state.status_banner, now, perf_mode);

        let (toast_animating, toast_next_deadline) = self.toast_queue.repaint_state(now, perf_mode);
        let remap_deadline = self
            .state
            .remap_capture
            .map(|capture| capture.expires_at.saturating_duration_since(now));
        let controller_tester_hold = self
            .state
            .controller_tester
            .as_ref()
            .is_some_and(|tester| tester.back_held_since.is_some());
        let idle_power_deadline =
            self.idle_power
                .time_until_next_event(now, self.state.config.power, idle_suppressed);
        let pairing_window_tick = self
            .state
            .bluetooth_pairing_window_remaining(now)
            .map(|_| std::time::Duration::from_secs(1));

        // Foreground-only Resource Monitor refresh (0% CPU / zero wakeups when page is closed).
        let resource_monitor_deadline = if self.state.is_resource_monitor_open() {
            let interval = if perf_mode {
                std::time::Duration::from_secs(3)
            } else {
                std::time::Duration::from_secs(2)
            };
            match self.last_resource_refresh {
                None => {
                    self.last_resource_refresh = Some(now);
                    self.resource_refresh_ticks = 0;
                    self.system.refresh_resources(true);
                    Some(interval)
                }
                Some(last) => {
                    let elapsed = now.saturating_duration_since(last);
                    if elapsed >= interval {
                        self.last_resource_refresh = Some(now);
                        self.resource_refresh_ticks = self.resource_refresh_ticks.wrapping_add(1);
                        self.system
                            .refresh_resources(self.resource_refresh_ticks.is_multiple_of(5));
                        Some(interval)
                    } else {
                        Some(interval.saturating_sub(elapsed))
                    }
                }
            }
        } else {
            self.last_resource_refresh = None;
            self.resource_refresh_ticks = 0;
            None
        };

        let secs_until_next_minute = u64::from(60_u32.saturating_sub(Local::now().second())).max(1);

        let display_hz = self.state.active_display_mode().map(|(_, _, hz)| hz);
        let decision = evaluate_repaint_gate(RepaintGateInput {
            streaming: false,
            performance_mode: perf_mode,
            egui_animating: ctx.has_requested_repaint(),
            right_stick_scrolling: allow_right_stick_scroll,
            controller_tester_hold,
            toast_animating,
            toast_next_deadline,
            confirm_pulse_active: self.confirm_pulse_at.is_some(),
            remap_deadline,
            idle_power_deadline,
            pairing_window_tick,
            resource_monitor_deadline,
            show_perf_stats: self.state.config.show_perf_stats,
            secs_until_next_minute,
            display_hz,
        });
        self.activity_state = decision.state;
        if let Some(next_wakeup) = decision.next_wakeup {
            ctx.request_repaint_after(next_wakeup);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.stream_suspension.is_active() {
            return;
        }

        let now = Instant::now();
        let perf_mode = self.state.config.performance_mode;

        top_bar::show(ui, &mut self.state, &mut self.ui_cache);
        library::show(
            ui,
            &mut self.state,
            &mut self.icon_cache,
            &mut self.ui_cache,
        );
        settings_view::show(ui, &mut self.state, &mut self.ui_cache);
        pairing_modal::show(ui, &mut self.state);
        dropdown_modal::show(ui, &mut self.state, &mut self.ui_cache);
        confirm_modal::show(ui, &mut self.state);
        stream_warning_modal::show(ui, &mut self.state);
        update_modal::show(ui, &mut self.state, &mut self.ui_cache);
        controller_tester::show(ui, &mut self.state, &mut self.ui_cache);
        osk_widget::show(ui, &mut self.state, &mut self.ui_cache);
        self.toast_queue.show(ui, now, perf_mode);

        self.gamepad
            .set_tester_active(self.state.controller_tester.is_some());

        // Re-apply cursor visibility after all widgets have run so hovered buttons cannot
        // override a hidden cursor and Wayland always receives a valid cursor surface when shown.
        self.apply_cursor_visibility(ui.ctx());

        // Prevent `egui` from holding native keyboard focus on mouse-clicked buttons, which
        // would otherwise double-activate alongside `poll_keyboard_actions`.
        ui.ctx().memory_mut(|mem| {
            if let Some(id) = mem.focused() {
                mem.surrender_focus(id);
            }
        });

        self.dispatch_commands(ui.ctx());

        let finished = Instant::now();
        self.perf_tracker.record_frame(
            finished,
            finished.saturating_duration_since(self.frame_started_at),
        );
        if self.state.config.show_perf_stats {
            self.perf_tracker.refresh_display(
                finished,
                self.activity_state,
                self.state.status.connected_gamepads,
            );
            self.perf_tracker.show(ui);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.flush_config_sync();
        self.system.stop();
        self.moonlight.stop();
        self.gamepad.stop();
        self.hw_keys.stop();
        self.cec.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_count_label_pluralizes_zero_one_and_many() {
        let mut cache = UiStringCache::default();
        assert_eq!(
            cache.tile_count_label(0, "app", "apps", "No apps yet"),
            "No apps yet"
        );
        assert_eq!(
            cache.tile_count_label(1, "app", "apps", "No apps yet"),
            "1 app"
        );
        assert_eq!(
            cache.tile_count_label(4, "app", "apps", "No apps yet"),
            "4 apps"
        );
    }

    #[test]
    fn battery_text_cache_formats_percentage_only() {
        let mut cache = UiStringCache::default();
        assert_eq!(
            cache.battery_text(BatteryInfo {
                percent: 85,
                charging: false,
            }),
            "85%"
        );
        assert_eq!(
            cache.battery_text(BatteryInfo {
                percent: 85,
                charging: true,
            }),
            "85%"
        );
    }

    #[test]
    fn multi_resolution_headless_layout_renders_cleanly() {
        let resolutions = [
            (1280.0, 720.0),
            (1280.0, 800.0),
            (1920.0, 1080.0),
            (2560.0, 1440.0),
            (3840.0, 2160.0),
        ];

        for (w, h) in resolutions {
            let ctx = egui::Context::default();
            let mut state = AppState::default();
            state.open_controller_tester();
            let mut ui_cache = UiStringCache::default();
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w, h),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                theme::sync_zoom_factor(ui.ctx(), state.config.ui_scale);
                top_bar::show(ui, &mut state, &mut ui_cache);
                controller_tester::show(ui, &mut state, &mut ui_cache);
            });
            out.textures_delta.clear();
            assert!(
                !out.shapes.is_empty(),
                "expected non-empty rendered shapes at {w}x{h}"
            );
        }
    }

    #[test]
    fn pointer_wake_detects_slow_accumulated_trackpad_movement_scroll_and_touch() {
        let anchor = egui::pos2(400.0, 300.0);

        // Stationary pointer with zero delta stays hidden.
        assert!(!detect_pointer_wake(
            &[egui::Event::PointerMoved(anchor)],
            Some(anchor),
            egui::Vec2::ZERO,
            Some(anchor),
        ));

        // Slow high-Hz trackpad movement (< 1px per frame delta, > 1px accumulated from anchor) wakes!
        let nudged = egui::pos2(401.2, 300.4);
        assert!(detect_pointer_wake(
            &[egui::Event::PointerMoved(nudged)],
            Some(nudged),
            egui::vec2(0.3, 0.1),
            Some(anchor),
        ));

        // First movement when pointer had not entered before hiding wakes immediately.
        assert!(detect_pointer_wake(
            &[egui::Event::PointerMoved(anchor)],
            Some(anchor),
            egui::Vec2::ZERO,
            None,
        ));

        // Two-finger trackpad scroll wakes immediately.
        assert!(detect_pointer_wake(
            &[egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -4.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            }],
            Some(anchor),
            egui::Vec2::ZERO,
            Some(anchor),
        ));
    }

    #[test]
    fn pointer_cursor_bitmap_is_valid_rgba_and_restores_sticky_cursor_icon() {
        let img = build_pointer_cursor_image();
        assert_eq!(img.size, [20, 20]);
        assert_eq!(img.rgba.len(), 20 * 20 * 4);
        assert_eq!(img.hotspot, [0, 0]);
        assert!(img.rgba.as_chunks::<4>().0.iter().any(|px| px[3] == 255));

        // Verify `egui`'s sticky `CursorIcon::None` is cleanly cleared when unhiding.
        let ctx = egui::Context::default();
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.ctx().set_cursor_image(None);
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        });
        assert_eq!(out1.platform_output.cursor_icon, egui::CursorIcon::None);
        assert!(out1.platform_output.cursor_image.is_none());
        out1.textures_delta.clear();

        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
            ui.ctx().set_cursor_image(Some(img.clone()));
        });
        assert_eq!(out2.platform_output.cursor_icon, egui::CursorIcon::Default);
        assert!(out2.platform_output.cursor_image.is_some());
        out2.textures_delta.clear();
    }
}
