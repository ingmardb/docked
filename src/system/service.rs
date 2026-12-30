//! Async `tokio` background service for Linux system settings and low-overhead top-bar status polling.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::time::{Duration, Instant};

use eframe::egui;
use tokio::sync::{Notify, mpsc as tokio_mpsc};

use crate::config::{
    AppLanguage, AutoPairDiscoveryMode, ControllerConfig, CountryRegion, LidCloseAction,
    PowerConfig,
};
use crate::error::SystemError;
use crate::moonlight::service::StreamSuspension;
use crate::system::ToolResult;
use crate::system::audio::{self, AudioDiagnosticsReport, AudioSnapshot};
use crate::system::bluetooth::{
    self, BluetoothCoordinator, BluetoothMode, BluetoothSnapshot, HuntAction,
    ScanNonControllerCache,
};
use crate::system::controller_hw::{self, ControllerHwInfo};
use crate::system::display::{self, DisplayOutput, ScreenBlankState};
use crate::system::locale;
use crate::system::nettest::{self, NetworkTestReport};
use crate::system::power::{self, BatteryInfo, InhibitorGuard, PowerAction};
use crate::system::resources::{self, CpuSample, StorageMountInfo, SystemResourcesSnapshot};
use crate::system::ssh::{self, SshStatus};
use crate::system::updater::{self, DEFAULT_UPDATE_REPO, ReleaseInfo};
use crate::system::wifi::{self, DeviceNetworkInfo, WifiSnapshot};

const STATUS_POLL_INTERVAL: Duration = Duration::from_secs(30);
const PERF_STATUS_POLL_INTERVAL: Duration = Duration::from_secs(90);
const CTRL_HW_POLL_INTERVAL: Duration = Duration::from_secs(30);
const PERF_CTRL_HW_POLL_INTERVAL: Duration = Duration::from_secs(60);

/// Returns the status-poller interval adjusted for Performance Mode.
#[must_use]
pub const fn status_poll_interval(performance_mode: bool) -> Duration {
    if performance_mode {
        PERF_STATUS_POLL_INTERVAL
    } else {
        STATUS_POLL_INTERVAL
    }
}

/// Returns the controller hardware battery/LED poll interval adjusted for Performance Mode.
#[must_use]
pub const fn controller_hw_poll_interval(performance_mode: bool) -> Duration {
    if performance_mode {
        PERF_CTRL_HW_POLL_INTERVAL
    } else {
        CTRL_HW_POLL_INTERVAL
    }
}

/// Tracks the last emitted snapshot for a background query so unchanged silent refreshes
/// skip sending redundant UI events and avoid wasted `request_repaint()` calls.
#[derive(Debug)]
pub(crate) struct DiffCache<T> {
    last: Option<T>,
}

impl<T> Default for DiffCache<T> {
    fn default() -> Self {
        Self { last: None }
    }
}

impl<T: PartialEq + Clone> DiffCache<T> {
    /// Returns `true` when `next` differs from the cached value (or when `force` is `true`),
    /// updating the cache whenever the value changes.
    pub(crate) fn should_emit(&mut self, next: &T, force: bool) -> bool {
        if self.last.as_ref() == Some(next) {
            force
        } else {
            self.last = Some(next.clone());
            true
        }
    }
}

#[derive(Default)]
struct EmittedSnapshotCache {
    wifi: DiffCache<ToolResult<WifiSnapshot>>,
    device_net: DiffCache<DeviceNetworkInfo>,
    ssh: DiffCache<ToolResult<SshStatus>>,
    display: DiffCache<(ToolResult<Vec<DisplayOutput>>, Option<u8>)>,
    audio: DiffCache<ToolResult<AudioSnapshot>>,
}

/// Live top-bar system status snapshot polled in the background.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemStatusSnapshot {
    /// Network summary (e.g. `"Wi-Fi: Home"`, `"Ethernet"`, `"Offline"`, or `"Desktop"`).
    pub network_label: String,
    /// Bluetooth adapter power state (`None` when `bluetoothctl` is unavailable).
    pub bluetooth_powered: Option<bool>,
    /// Battery status (`None` on desktops/SBCs without a battery).
    pub battery: Option<BatteryInfo>,
}

/// Asynchronous events emitted by [`SystemService`] to the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub enum SystemEvent {
    /// Top-bar status changed.
    StatusUpdated(SystemStatusSnapshot),
    /// Wi-Fi radio state and scan results loaded.
    WifiLoaded(ToolResult<WifiSnapshot>),
    /// Wi-Fi power/connect/disconnect/forget completed.
    WifiActionFinished(Result<String, String>),
    /// Bluetooth adapter & device snapshot loaded.
    BluetoothLoaded(ToolResult<BluetoothSnapshot>),
    /// Timed Bluetooth discovery scan completed.
    BluetoothScanFinished(Result<(), String>),
    /// Bluetooth pair/connect/disconnect/remove/power completed.
    BluetoothActionFinished(Result<String, String>),
    /// Display outputs and optional laptop brightness loaded.
    DisplayLoaded {
        /// Outputs parsed from `wlr-randr`.
        outputs: ToolResult<Vec<DisplayOutput>>,
        /// Backlight percentage (`None` if no backlight device is present).
        brightness: Option<u8>,
    },
    /// Display mode or brightness adjustment completed.
    DisplayActionFinished(Result<String, String>),
    /// `PipeWire` audio sinks and volume loaded.
    AudioLoaded(ToolResult<AudioSnapshot>),
    /// Audio sink/volume/mute adjustment completed.
    AudioActionFinished(Result<String, String>),
    /// Power action completed or failed.
    PowerActionFinished(Result<String, String>),
    /// Background GitHub release check completed.
    UpdateCheckFinished {
        /// Whether the check was triggered manually by the user (shows toast even if up-to-date/offline).
        manual: bool,
        /// Latest release metadata or error string.
        result: Result<ReleaseInfo, String>,
    },
    /// Live progress stage emitted while installing an update.
    UpdateProgress(String),
    /// Self-update installation finished (or failed).
    UpdateInstallFinished(Result<(), String>),
    /// Background Bluetooth controller hunting active state changed.
    BluetoothHuntingChanged(bool),
    /// Timed `On Display Wake` Bluetooth auto-pair window state changed (`Some(expires_at)` when
    /// active, `None` when inactive, expired, or cancelled).
    BluetoothPairingWindowChanged(Option<Instant>),
    /// Bluetooth pairing/connecting busy state changed (suppresses idle sleep).
    BluetoothPairingBusy(bool),
    /// Background auto-pair or reconnect succeeded for a controller.
    BluetoothAutoPaired {
        /// Paired controller MAC address.
        mac: String,
        /// Paired controller display name.
        name: String,
    },
    /// Language or country/region update finished.
    LocaleActionFinished(Result<String, String>),
    /// Live stage update while the network diagnostics test is running.
    NetworkTestProgress(String),
    /// Network diagnostics test finished with a complete report.
    NetworkTestFinished(NetworkTestReport),
    /// Connected controller battery percentages, player slots, and LED status updated.
    ControllersHwUpdated(Vec<ControllerHwInfo>),
    /// Writing a controller RGB lightbar color failed (e.g. missing udev write permissions).
    ControllerLedError(String),
    /// Local device IPv4/IPv6 and MAC addresses loaded.
    DeviceNetworkInfoLoaded(DeviceNetworkInfo),
    /// `OpenSSH` server status loaded.
    SshStatusLoaded(ToolResult<SshStatus>),
    /// `OpenSSH` server enable/install/disable action completed.
    SshActionFinished(Result<SshStatus, String>),
    /// On-demand foreground system resource snapshot loaded (CPU, RAM, GPU, Storage).
    ResourcesLoaded(SystemResourcesSnapshot),
    /// Read-only audio diagnostics finished with a summary report and log path.
    AudioDiagnosticsFinished(AudioDiagnosticsReport),
}

enum BtManagerCommand {
    UpdateContext {
        connected_gamepads: usize,
        manual_ui_active: bool,
        auto_connect_enabled: bool,
        auto_pair_mode: AutoPairDiscoveryMode,
        known_controllers: Vec<String>,
    },
    RefreshSnapshot,
    SetPower(bool),
    SetManualScan(bool),
    ManualPairConnect(String),
    ManualDisconnect(String),
    ManualRemove(String),
    Shutdown,
}

enum PowerManagerCommand {
    UpdatePolicy(PowerConfig),
    SetScreenBlanked(bool),
    Shutdown,
}

/// Coordinates background `tokio` tasks for native Linux system settings.
pub struct SystemService {
    runtime: tokio::runtime::Handle,
    egui_ctx: egui::Context,
    tx: mpsc::Sender<SystemEvent>,
    rx: mpsc::Receiver<SystemEvent>,
    shutdown: Arc<AtomicBool>,
    notify: Arc<Notify>,
    suspension: Arc<StreamSuspension>,
    performance_mode: Arc<AtomicBool>,
    emitted_cache: Arc<Mutex<EmittedSnapshotCache>>,
    controller_cfg: Arc<RwLock<ControllerConfig>>,
    ctrl_notify: Arc<Notify>,
    ctrl_profile_gen: Arc<AtomicU64>,
    connected_gamepads: Arc<AtomicUsize>,
    bt_cmd_tx: tokio_mpsc::UnboundedSender<BtManagerCommand>,
    power_cmd_tx: tokio_mpsc::UnboundedSender<PowerManagerCommand>,
    resource_prev_cpu: Arc<Mutex<Option<CpuSample>>>,
    resource_prev_storage: Arc<Mutex<Vec<StorageMountInfo>>>,
    resource_in_flight: Arc<AtomicBool>,
}

impl SystemService {
    /// Starts the background status poller, centralized Bluetooth manager, and power inhibitor
    /// manager, all of which pause/cooperate cleanly while `suspension` is active.
    #[must_use]
    pub fn start(
        runtime: &tokio::runtime::Handle,
        egui_ctx: egui::Context,
        suspension: Arc<StreamSuspension>,
        initial_power: PowerConfig,
        initial_controller_cfg: ControllerConfig,
        initial_performance_mode: bool,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let shutdown = Arc::new(AtomicBool::new(false));
        let notify = Arc::new(Notify::new());
        let ctrl_notify = Arc::new(Notify::new());
        let ctrl_profile_gen = Arc::new(AtomicU64::new(0));
        let connected_gamepads = Arc::new(AtomicUsize::new(0));
        let performance_mode = Arc::new(AtomicBool::new(initial_performance_mode));
        let emitted_cache = Arc::new(Mutex::new(EmittedSnapshotCache::default()));
        let controller_cfg = Arc::new(RwLock::new(initial_controller_cfg));
        let (bt_cmd_tx, bt_cmd_rx) = tokio_mpsc::unbounded_channel();
        let (power_cmd_tx, power_cmd_rx) = tokio_mpsc::unbounded_channel();

        runtime.spawn(run_status_poller(
            Arc::clone(&shutdown),
            Arc::clone(&notify),
            Arc::clone(&suspension),
            Arc::clone(&performance_mode),
            tx.clone(),
            egui_ctx.clone(),
        ));

        runtime.spawn(run_controller_hw_poller(
            Arc::clone(&controller_cfg),
            Arc::clone(&ctrl_notify),
            Arc::clone(&ctrl_profile_gen),
            Arc::clone(&connected_gamepads),
            Arc::clone(&shutdown),
            Arc::clone(&suspension),
            Arc::clone(&performance_mode),
            tx.clone(),
            egui_ctx.clone(),
        ));

        runtime.spawn(run_bluetooth_manager(
            bt_cmd_rx,
            Arc::clone(&shutdown),
            Arc::clone(&notify),
            Arc::clone(&suspension),
            tx.clone(),
            egui_ctx.clone(),
        ));

        runtime.spawn(run_power_manager(
            power_cmd_rx,
            initial_power,
            Arc::clone(&shutdown),
            Arc::clone(&suspension),
        ));

        Self {
            runtime: runtime.clone(),
            egui_ctx,
            tx,
            rx,
            shutdown,
            notify,
            suspension,
            performance_mode,
            emitted_cache,
            controller_cfg,
            ctrl_notify,
            ctrl_profile_gen,
            connected_gamepads,
            bt_cmd_tx,
            power_cmd_tx,
            resource_prev_cpu: Arc::new(Mutex::new(None)),
            resource_prev_storage: Arc::new(Mutex::new(Vec::new())),
            resource_in_flight: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Updates whether Performance Mode is active, adjusting non-critical polling intervals.
    pub fn set_performance_mode(&self, enabled: bool) {
        let prev = self.performance_mode.swap(enabled, Ordering::AcqRel);
        if prev != enabled {
            self.notify.notify_one();
            self.ctrl_notify.notify_one();
        }
    }

    /// Updates saved controller names/colors and immediately refreshes battery & RGB LEDs.
    pub fn sync_controller_profiles(&self, config: ControllerConfig) {
        if let Ok(mut guard) = self.controller_cfg.write() {
            *guard = config;
        }
        self.ctrl_profile_gen.fetch_add(1, Ordering::AcqRel);
        self.ctrl_notify.notify_one();
    }

    /// Triggers an immediate controller battery & player-slot LED refresh (e.g. on hotplug).
    pub fn refresh_controller_hardware(&self) {
        self.ctrl_notify.notify_one();
    }

    /// Syncs controller count, UI visibility, and auto-connect/auto-pair preferences to the
    /// centralized Bluetooth manager.
    pub fn update_bluetooth_context(
        &self,
        connected_gamepads: usize,
        manual_ui_active: bool,
        auto_connect_enabled: bool,
        auto_pair_mode: AutoPairDiscoveryMode,
        known_controllers: Vec<String>,
    ) {
        let prev = self
            .connected_gamepads
            .swap(connected_gamepads, Ordering::AcqRel);
        if prev != connected_gamepads {
            self.ctrl_notify.notify_one();
        }
        let _ = self.bt_cmd_tx.send(BtManagerCommand::UpdateContext {
            connected_gamepads,
            manual_ui_active,
            auto_connect_enabled,
            auto_pair_mode,
            known_controllers,
        });
    }

    /// Updates the runtime `systemd-inhibit` lock and lid-close policy immediately.
    pub fn update_power_policy(&self, policy: PowerConfig) {
        let _ = self
            .power_cmd_tx
            .send(PowerManagerCommand::UpdatePolicy(policy));
    }

    /// Blanks or restores the display for idle screen-off.
    pub fn set_screen_blanked(&self, blanked: bool) {
        let _ = self
            .power_cmd_tx
            .send(PowerManagerCommand::SetScreenBlanked(blanked));
    }

    /// Applies the selected system language asynchronously via `localectl`.
    pub fn apply_language(&self, lang: AppLanguage) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = match locale::apply_language(lang).await {
                Ok(msg) => Ok(msg),
                Err(SystemError::Unavailable(_)) => Ok(format!("Language: {}", lang.label())),
                Err(err) => Err(err.to_string()),
            };
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::LocaleActionFinished(res),
            );
        });
    }

    /// Applies the selected country/region timezone & Wi-Fi regulatory domain asynchronously.
    pub fn apply_country(&self, country: CountryRegion) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = match locale::apply_country_region(country).await {
                Ok(msg) => Ok(msg),
                Err(SystemError::Unavailable(_)) => {
                    Ok(format!("Country / Region: {}", country.label()))
                }
                Err(err) => Err(err.to_string()),
            };
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::LocaleActionFinished(res),
            );
        });
    }

    /// Runs the asynchronous network diagnostics test (latency, jitter, packet loss, and speed).
    pub fn run_network_test(&self, host_target: Option<(String, String)>) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let tx_cb = tx.clone();
            let ctx_cb = ctx.clone();
            let susp_cb = Arc::clone(&suspension);
            let report = nettest::run_network_test(host_target, move |stage| {
                send_event(
                    &tx_cb,
                    &ctx_cb,
                    &susp_cb,
                    SystemEvent::NetworkTestProgress(stage),
                );
            })
            .await;
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::NetworkTestFinished(report),
            );
        });
    }

    /// Scans Wi-Fi radio state and networks asynchronously (`rescan = true` forces a fresh AP scan).
    ///
    /// When `force_emit` is `false`, unchanged scan results are dropped without waking the UI.
    pub fn refresh_wifi(&self, rescan: bool, force_emit: bool) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let cache = Arc::clone(&self.emitted_cache);
        self.runtime.spawn(async move {
            let res = ToolResult::from_system_result(wifi::get_snapshot(rescan).await);
            let should_send = cache
                .lock()
                .map_or(true, |mut g| g.wifi.should_emit(&res, force_emit));
            if should_send {
                send_event(&tx, &ctx, &suspension, SystemEvent::WifiLoaded(res));
            }
        });
    }

    /// Turns the Wi-Fi radio on or off asynchronously via `nmcli radio wifi on|off`.
    pub fn set_wifi_power(&self, on: bool) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let notify = Arc::clone(&self.notify);
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = wifi::set_wifi_power(on)
                .await
                .map(|()| {
                    if on {
                        "Wi-Fi enabled".to_owned()
                    } else {
                        "Wi-Fi disabled".to_owned()
                    }
                })
                .map_err(|err| err.to_string());
            send_event(&tx, &ctx, &suspension, SystemEvent::WifiActionFinished(res));
            notify.notify_one();
        });
    }

    /// Collects this device's local hostname, IPv4/IPv6 addresses, and hardware MAC addresses.
    ///
    /// When `force_emit` is `false`, unchanged snapshots are dropped without waking the UI.
    pub fn refresh_device_network_info(&self, force_emit: bool) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let cache = Arc::clone(&self.emitted_cache);
        self.runtime.spawn(async move {
            let info = wifi::collect_device_network_info().await;
            let should_send = cache
                .lock()
                .map_or(true, |mut g| g.device_net.should_emit(&info, force_emit));
            if should_send {
                send_event(
                    &tx,
                    &ctx,
                    &suspension,
                    SystemEvent::DeviceNetworkInfoLoaded(info),
                );
            }
        });
    }

    /// Queries `OpenSSH` server installation and active service status asynchronously.
    pub fn refresh_ssh_status(&self) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let cache = Arc::clone(&self.emitted_cache);
        self.runtime.spawn(async move {
            let res = ToolResult::from_system_result(ssh::get_status().await);
            let should_send = cache
                .lock()
                .map_or(true, |mut g| g.ssh.should_emit(&res, false));
            if should_send {
                send_event(&tx, &ctx, &suspension, SystemEvent::SshStatusLoaded(res));
            }
        });
    }

    /// Enables (installing `openssh-server` if needed) or disables SSH access asynchronously.
    pub fn set_ssh_enabled(&self, enable: bool) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = ssh::set_enabled(enable)
                .await
                .map_err(|err| err.to_string());
            send_event(&tx, &ctx, &suspension, SystemEvent::SshActionFinished(res));
        });
    }

    /// Connects to a Wi-Fi network asynchronously.
    pub fn connect_wifi(&self, ssid: String, password: Option<String>) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let notify = Arc::clone(&self.notify);
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = wifi::connect_network(&ssid, password.as_deref())
                .await
                .map(|()| format!("Connected to '{ssid}'"))
                .map_err(|err| err.to_string());
            send_event(&tx, &ctx, &suspension, SystemEvent::WifiActionFinished(res));
            notify.notify_one();
        });
    }

    /// Disconnects Wi-Fi asynchronously.
    pub fn disconnect_wifi(&self) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let notify = Arc::clone(&self.notify);
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = wifi::disconnect_wifi()
                .await
                .map(|()| "Disconnected Wi-Fi".to_owned())
                .map_err(|err| err.to_string());
            send_event(&tx, &ctx, &suspension, SystemEvent::WifiActionFinished(res));
            notify.notify_one();
        });
    }

    /// Forgets a saved Wi-Fi profile asynchronously.
    pub fn forget_wifi(&self, ssid: String) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let notify = Arc::clone(&self.notify);
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = wifi::forget_network(&ssid)
                .await
                .map(|()| format!("Forgot Wi-Fi '{ssid}'"))
                .map_err(|err| err.to_string());
            send_event(&tx, &ctx, &suspension, SystemEvent::WifiActionFinished(res));
            notify.notify_one();
        });
    }

    /// Refreshes Bluetooth power and device list asynchronously via the centralized BT manager.
    pub fn refresh_bluetooth(&self) {
        let _ = self.bt_cmd_tx.send(BtManagerCommand::RefreshSnapshot);
    }

    /// Toggles Bluetooth adapter power asynchronously (stopping any active scan immediately).
    pub fn set_bluetooth_power(&self, on: bool) {
        let _ = self.bt_cmd_tx.send(BtManagerCommand::SetPower(on));
    }

    /// Starts continuous live Bluetooth discovery for the manual UI.
    pub fn start_bluetooth_scan(&self) {
        let _ = self.bt_cmd_tx.send(BtManagerCommand::SetManualScan(true));
    }

    /// Stops any active manual live Bluetooth discovery session immediately.
    pub fn stop_bluetooth_scan(&self) {
        let _ = self.bt_cmd_tx.send(BtManagerCommand::SetManualScan(false));
    }

    /// Pairs, trusts, and connects a Bluetooth device via the centralized BT manager.
    pub fn pair_connect_bluetooth(&self, mac: String) {
        let _ = self
            .bt_cmd_tx
            .send(BtManagerCommand::ManualPairConnect(mac));
    }

    /// Disconnects a Bluetooth device via the centralized BT manager (adds session ignore).
    pub fn disconnect_bluetooth(&self, mac: String) {
        let _ = self.bt_cmd_tx.send(BtManagerCommand::ManualDisconnect(mac));
    }

    /// Removes/unpairs a Bluetooth device via the centralized BT manager (adds session ignore).
    pub fn remove_bluetooth(&self, mac: String) {
        let _ = self.bt_cmd_tx.send(BtManagerCommand::ManualRemove(mac));
    }

    /// Queries Wayland display outputs and optional laptop brightness asynchronously.
    pub fn refresh_display(&self) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let cache = Arc::clone(&self.emitted_cache);
        self.runtime.spawn(async move {
            let outputs = ToolResult::from_system_result(display::list_outputs().await);
            let brightness = display::read_brightness_percent().await;
            let key = (outputs, brightness);
            let should_send = cache
                .lock()
                .map_or(true, |mut g| g.display.should_emit(&key, false));
            if should_send {
                send_event(
                    &tx,
                    &ctx,
                    &suspension,
                    SystemEvent::DisplayLoaded {
                        outputs: key.0,
                        brightness: key.1,
                    },
                );
            }
        });
    }

    /// Applies a display mode via `wlr-randr` asynchronously.
    pub fn apply_display_mode(&self, output: String, mode_arg: String) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = display::apply_mode(&output, &mode_arg)
                .await
                .map(|()| format!("Applied {mode_arg} on {output}"))
                .map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::DisplayActionFinished(res),
            );
        });
    }

    /// Sets laptop screen brightness asynchronously.
    pub fn set_brightness(&self, percent: u8) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = display::set_brightness_percent(percent)
                .await
                .map(|()| format!("Brightness: {percent}%"))
                .map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::DisplayActionFinished(res),
            );
        });
    }

    /// Adjusts laptop screen brightness relatively (works from hardware Fn keys / hotkeys).
    pub fn step_brightness(&self, delta_pct: i8) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = display::step_brightness_percent(delta_pct)
                .await
                .map(|pct| format!("Brightness: {pct}%"))
                .map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::DisplayActionFinished(res),
            );
        });
    }

    /// Queries `PipeWire` audio sinks and volume asynchronously.
    pub fn refresh_audio(&self, force_emit: bool) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let cache = Arc::clone(&self.emitted_cache);
        self.runtime.spawn(async move {
            let res = ToolResult::from_system_result(audio::get_snapshot().await);
            let should_send = cache
                .lock()
                .map_or(true, |mut g| g.audio.should_emit(&res, force_emit));
            if should_send {
                send_event(&tx, &ctx, &suspension, SystemEvent::AudioLoaded(res));
            }
        });
    }

    /// Runs read-only audio diagnostics asynchronously off the UI thread and writes the full
    /// report to a user-writable log file.
    pub fn run_audio_diagnostics(&self) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let report = audio::run_audio_diagnostics().await;
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::AudioDiagnosticsFinished(report),
            );
        });
    }

    /// Safely restarts the user's `PipeWire` / `WirePlumber` stack without `sudo` and triggers
    /// a forced audio device refresh.
    pub fn restart_audio_stack(&self) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let cache = Arc::clone(&self.emitted_cache);
        self.runtime.spawn(async move {
            let res = audio::restart_audio_stack()
                .await
                .map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::AudioActionFinished(res),
            );
            let snap = ToolResult::from_system_result(audio::get_snapshot().await);
            if let Ok(mut guard) = cache.lock() {
                let _ = guard.audio.should_emit(&snap, true);
            }
            send_event(&tx, &ctx, &suspension, SystemEvent::AudioLoaded(snap));
        });
    }

    /// Safely backs up `~/.local/state/wireplumber` to a timestamped directory, restarts the
    /// user's `PipeWire` / `WirePlumber` stack, and triggers a forced audio device refresh.
    pub fn reset_wireplumber_state(&self) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let cache = Arc::clone(&self.emitted_cache);
        self.runtime.spawn(async move {
            let res = audio::reset_wireplumber_state()
                .await
                .map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::AudioActionFinished(res),
            );
            let snap = ToolResult::from_system_result(audio::get_snapshot().await);
            if let Ok(mut guard) = cache.lock() {
                let _ = guard.audio.should_emit(&snap, true);
            }
            send_event(&tx, &ctx, &suspension, SystemEvent::AudioLoaded(snap));
        });
    }

    /// Switches default `PipeWire` audio output sink asynchronously.
    pub fn set_default_audio_sink(&self, id: u32) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = audio::set_default_sink(id)
                .await
                .map(|()| format!("Switched audio output to sink #{id}"))
                .map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::AudioActionFinished(res),
            );
        });
    }

    /// Sets `PipeWire` default sink volume asynchronously.
    pub fn set_audio_volume(&self, percent: u8) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = audio::set_volume_percent(percent)
                .await
                .map(|()| format!("Volume: {percent}%"))
                .map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::AudioActionFinished(res),
            );
        });
    }

    /// Adjusts `PipeWire` default sink volume relatively (works from hardware Fn keys / hotkeys).
    pub fn step_audio_volume(&self, delta_pct: i8) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = audio::step_volume_percent(delta_pct)
                .await
                .map(|vol| match vol {
                    Some(v) if v.muted => format!("Volume: {}% (Muted)", v.percent),
                    Some(v) => format!("Volume: {}%", v.percent),
                    None => "Adjusted volume".to_owned(),
                })
                .map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::AudioActionFinished(res),
            );
        });
    }

    /// Toggles `PipeWire` default sink mute asynchronously.
    pub fn toggle_audio_mute(&self) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = audio::toggle_mute()
                .await
                .map(|vol| match vol {
                    Some(v) if v.muted => format!("Audio Muted ({}%)", v.percent),
                    Some(v) => format!("Audio Unmuted ({}%)", v.percent),
                    None => "Toggled audio mute".to_owned(),
                })
                .map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::AudioActionFinished(res),
            );
        });
    }

    /// Plays a single short test tone on the active default audio output asynchronously.
    pub fn play_test_tone(&self) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = audio::play_test_tone()
                .await
                .map(|()| "Played test tone".to_owned())
                .map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::AudioActionFinished(res),
            );
        });
    }

    /// Executes a [`PowerAction`] asynchronously via `systemctl`.
    pub fn execute_power_action(&self, action: PowerAction) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let res = power::execute_power_action(action)
                .await
                .map(|()| format!("Executed {}", action.label()))
                .map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::PowerActionFinished(res),
            );
        });
    }

    /// Collects a one-shot system resource snapshot (CPU, RAM, GPU, Storage) asynchronously
    /// strictly on demand — never runs in the background. Drops overlapping requests if a
    /// previous sample is still in flight on slower SBCs.
    pub fn refresh_resources(&self, include_storage: bool) {
        if self.suspension.is_active() {
            return;
        }
        if self
            .resource_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }

        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let prev_cpu_lock = Arc::clone(&self.resource_prev_cpu);
        let prev_storage_lock = Arc::clone(&self.resource_prev_storage);
        let in_flight = Arc::clone(&self.resource_in_flight);

        let prev_cpu = prev_cpu_lock.lock().ok().and_then(|g| *g);
        let prev_storage = prev_storage_lock
            .lock()
            .map_or_else(|_| Vec::new(), |g| g.clone());

        self.runtime.spawn(async move {
            let (snapshot, next_cpu) =
                resources::collect_snapshot(prev_cpu, prev_storage, include_storage).await;
            if let Ok(mut guard) = prev_cpu_lock.lock() {
                *guard = next_cpu;
            }
            if let Ok(mut guard) = prev_storage_lock.lock() {
                guard.clone_from(&snapshot.storage);
            }
            in_flight.store(false, Ordering::Release);
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::ResourcesLoaded(snapshot),
            );
        });
    }

    /// Checks GitHub Releases asynchronously for a newer launcher version.
    pub fn check_for_updates(&self, manual: bool) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let result = updater::check_latest_release(DEFAULT_UPDATE_REPO)
                .await
                .map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::UpdateCheckFinished { manual, result },
            );
        });
    }

    /// Runs the root-safe self-update helper asynchronously, emitting progress stages.
    pub fn install_update(&self, tag: String) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let tx_cb = tx.clone();
            let ctx_cb = ctx.clone();
            let susp_cb = Arc::clone(&suspension);
            let result = updater::run_self_update(&tag, move |stage| {
                send_event(
                    &tx_cb,
                    &ctx_cb,
                    &susp_cb,
                    SystemEvent::UpdateProgress(stage),
                );
            })
            .await
            .map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::UpdateInstallFinished(result),
            );
        });
    }

    /// Returns a zero-allocation iterator over all currently queued [`SystemEvent`]s.
    #[must_use]
    pub fn drain_events(&self) -> mpsc::TryIter<'_, SystemEvent> {
        self.rx.try_iter()
    }

    /// Stops the background status poller, Bluetooth manager, and power inhibitor cleanly.
    pub fn stop(&mut self) {
        let _ = self.bt_cmd_tx.send(BtManagerCommand::Shutdown);
        let _ = self.power_cmd_tx.send(PowerManagerCommand::Shutdown);
        self.shutdown.store(true, Ordering::Release);
        self.notify.notify_one();
        self.ctrl_notify.notify_one();
        self.suspension.wake_async_waiters();
    }
}

impl Drop for SystemService {
    fn drop(&mut self) {
        self.stop();
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "background controller hardware worker owns shared config, notify, perf mode, and channel handles"
)]
async fn run_controller_hw_poller(
    controller_cfg: Arc<RwLock<ControllerConfig>>,
    notify: Arc<Notify>,
    profile_gen: Arc<AtomicU64>,
    connected_gamepads: Arc<AtomicUsize>,
    shutdown: Arc<AtomicBool>,
    suspension: Arc<StreamSuspension>,
    performance_mode: Arc<AtomicBool>,
    tx: mpsc::Sender<SystemEvent>,
    ctx: egui::Context,
) {
    let mut last_snapshot: Option<Vec<ControllerHwInfo>> = None;
    let mut last_applied_leds: HashMap<String, [u8; 3]> = HashMap::new();
    let mut slot_tracker = controller_hw::PlayerSlotTracker::default();
    let mut cached_scan: Option<controller_hw::ControllerScanResult> = None;
    let mut need_full_scan = true;
    let mut last_gen = profile_gen.load(Ordering::Acquire);
    let mut reported_led_error = false;

    while !shutdown.load(Ordering::Acquire) {
        if suspension.is_active() {
            suspension.wait_until_resumed(&shutdown).await;
            // After returning from a Moonlight stream (where a game may have changed the
            // lightbar via SDL2 HIDAPI), clear the applied cache so Docked cleanly restores
            // its configured menu color.
            last_applied_leds.clear();
            need_full_scan = true;
            continue;
        }

        let cur_gen = profile_gen.load(Ordering::Acquire);
        let user_changed_profile = cur_gen != last_gen;
        if user_changed_profile {
            last_gen = cur_gen;
            last_applied_leds.clear();
            reported_led_error = false;
            need_full_scan = true;
        }

        // Park with zero periodic timer when no gamepads are connected and our last
        // emitted snapshot was already empty.
        if !user_changed_profile
            && !need_full_scan
            && connected_gamepads.load(Ordering::Acquire) == 0
            && last_snapshot.as_ref().is_some_and(Vec::is_empty)
        {
            tokio::select! {
                () = notify.notified() => {
                    need_full_scan = true;
                }
                () = suspension.wait_for_change() => {}
            }
            continue;
        }

        let cfg_snapshot = controller_cfg
            .read()
            .map_or_else(|_| ControllerConfig::default(), |g| g.clone());
        let manages_leds = cfg_snapshot.lightbar_mode.manages_sysfs_leds();

        let (ctrls, next_leds) = if need_full_scan || cached_scan.is_none() {
            let mut tracker_snapshot = slot_tracker.clone();
            let (scan, updated_tracker) = tokio::task::spawn_blocking(move || {
                let scan = controller_hw::scan_system_controllers_cached(
                    &cfg_snapshot,
                    &mut tracker_snapshot,
                );
                (scan, tracker_snapshot)
            })
            .await
            .unwrap_or_else(|_| {
                (
                    controller_hw::ControllerScanResult::default(),
                    slot_tracker.clone(),
                )
            });
            slot_tracker = updated_tracker;
            let ctrls = scan.controllers.clone();
            let mut leds = Vec::with_capacity(ctrls.len());
            for ctrl in &ctrls {
                if let (Some(target), Some(rgb)) = (&ctrl.led_target, ctrl.current_color_rgb) {
                    leds.push((ctrl.id.clone(), target.clone(), rgb));
                }
            }
            cached_scan = Some(scan);
            need_full_scan = false;
            (ctrls, Some(leds))
        } else if let Some(mut scan) = cached_scan.take() {
            let updated_scan = tokio::task::spawn_blocking(move || {
                controller_hw::refresh_controller_batteries_in_place(
                    &mut scan.controllers,
                    &scan.battery_dirs,
                );
                scan
            })
            .await
            .unwrap_or_default();
            let ctrls = updated_scan.controllers.clone();
            cached_scan = Some(updated_scan);
            (ctrls, None)
        } else {
            (Vec::new(), None)
        };

        // Re-check suspension after the blocking scan so an in-flight scan never writes to
        // `/sys/class/leds` after Moonlight has started.
        if suspension.is_active() {
            last_applied_leds.clear();
            need_full_scan = true;
            continue;
        }

        if manages_leds {
            if let Some(next_leds) = next_leds {
                apply_controller_leds_if_needed(
                    next_leds,
                    &mut last_applied_leds,
                    &mut reported_led_error,
                    user_changed_profile,
                    &suspension,
                    &tx,
                    &ctx,
                )
                .await;
            }
        } else {
            last_applied_leds.clear();
        }

        if last_snapshot.as_ref() != Some(&ctrls) {
            last_snapshot = Some(ctrls.clone());
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::ControllersHwUpdated(ctrls),
            );
        }

        if shutdown.load(Ordering::Acquire) {
            break;
        }

        // If no controllers are connected, park until notified instead of waking on a timer.
        if connected_gamepads.load(Ordering::Acquire) == 0
            && last_snapshot.as_ref().is_some_and(Vec::is_empty)
        {
            tokio::select! {
                () = notify.notified() => {
                    need_full_scan = true;
                }
                () = suspension.wait_for_change() => {}
            }
            continue;
        }

        let poll_interval = controller_hw_poll_interval(performance_mode.load(Ordering::Acquire));
        tokio::select! {
            () = tokio::time::sleep(poll_interval) => {}
            () = notify.notified() => {
                need_full_scan = true;
            }
            () = suspension.wait_for_change() => {}
        }
    }
}

async fn apply_controller_leds_if_needed(
    next_leds: Vec<(String, controller_hw::ControllerLedTarget, [u8; 3])>,
    last_applied_leds: &mut HashMap<String, [u8; 3]>,
    reported_led_error: &mut bool,
    user_changed_profile: bool,
    suspension: &StreamSuspension,
    tx: &mpsc::Sender<SystemEvent>,
    ctx: &egui::Context,
) {
    // Only write sysfs LEDs when a controller newly connects or its target color changes.
    let active_ids: std::collections::HashSet<&str> =
        next_leds.iter().map(|(id, _, _)| id.as_str()).collect();
    last_applied_leds.retain(|id, _| active_ids.contains(id.as_str()));

    for (id, target, rgb) in next_leds {
        if suspension.is_active() {
            last_applied_leds.clear();
            break;
        }
        if last_applied_leds.get(&id).copied() != Some(rgb) {
            let res = tokio::task::spawn_blocking(move || {
                controller_hw::write_controller_led(&target, rgb)
            })
            .await;
            match res {
                Ok(Ok(())) => {
                    tracing::info!("Applied controller LED color {rgb:?} to {id}");
                    last_applied_leds.insert(id, rgb);
                    *reported_led_error = false;
                }
                Ok(Err(err)) => {
                    tracing::warn!("Could not write controller LED for {id}: {err}");
                    if !*reported_led_error || user_changed_profile {
                        *reported_led_error = true;
                        let msg = if err.kind() == std::io::ErrorKind::PermissionDenied {
                            "Controller lightbar permission denied — re-run scripts/install.sh to apply LED udev rules".to_owned()
                        } else {
                            format!("Could not change controller lightbar: {err}")
                        };
                        send_event(tx, ctx, suspension, SystemEvent::ControllerLedError(msg));
                    }
                }
                Err(_) => {}
            }
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "background status poller batches sysfs reads, network diffing, and BT power checks"
)]
async fn run_status_poller(
    shutdown: Arc<AtomicBool>,
    notify: Arc<Notify>,
    suspension: Arc<StreamSuspension>,
    performance_mode: Arc<AtomicBool>,
    tx: mpsc::Sender<SystemEvent>,
    ctx: egui::Context,
) {
    // Discover battery sysfs path once on a blocking thread (returns None on desktops/SBCs).
    let battery_dir = tokio::task::spawn_blocking(power::discover_system_battery_dir)
        .await
        .ok()
        .flatten();

    let mut last_snapshot: Option<SystemStatusSnapshot> = None;
    let mut cached_network_label = default_network_label().to_owned();
    let mut cached_bt_powered: Option<bool> = None;
    let mut last_net_sysfs_sig: Option<String> = None;
    let mut nmcli_unavailable = false;
    let mut bluetoothctl_unavailable = false;
    let mut force_refresh = true;
    let mut poll_tick: u64 = 0;

    while !shutdown.load(Ordering::Acquire) {
        if suspension.is_active() {
            suspension.wait_until_resumed(&shutdown).await;
            force_refresh = true;
            continue;
        }

        // Batch all fast `/sys` reads (network signature, Bluetooth adapter presence, and
        // laptop battery) into a single `spawn_blocking` call to avoid per-file thread hops.
        let need_bt_check =
            !bluetoothctl_unavailable && (force_refresh || poll_tick.is_multiple_of(2));
        let battery_dir_for_batch = battery_dir.clone();
        let (sysfs_sig, has_bt_adapter, battery) = tokio::task::spawn_blocking(move || {
            let sig = read_linux_net_signature_sync();
            let has_bt = if need_bt_check {
                has_linux_bluetooth_adapter_sync()
            } else {
                false
            };
            let bat = battery_dir_for_batch
                .as_deref()
                .and_then(power::read_battery_from_dir);
            (sig, has_bt, bat)
        })
        .await
        .unwrap_or((None, false, None));

        // Only query `nmcli` / sysfs when forced (startup / user Wi-Fi action) or when Linux
        // `/sys/class/net/*/{operstate,carrier}` actually changed, avoiding subprocess storms.
        let net_changed = force_refresh || sysfs_sig.is_none() || sysfs_sig != last_net_sysfs_sig;
        if net_changed {
            last_net_sysfs_sig = sysfs_sig;
            if nmcli_unavailable {
                cached_network_label = wifi::sysfs_network_summary()
                    .await
                    .unwrap_or_else(|| default_network_label().to_owned());
            } else {
                match wifi::nmcli_network_summary().await {
                    Ok(label) if label != "Offline" => cached_network_label = label,
                    Ok(_) => {
                        cached_network_label = wifi::sysfs_network_summary()
                            .await
                            .unwrap_or_else(|| "Offline".to_owned());
                    }
                    Err(SystemError::Unavailable(_)) => {
                        nmcli_unavailable = true;
                        cached_network_label = wifi::sysfs_network_summary()
                            .await
                            .unwrap_or_else(|| default_network_label().to_owned());
                    }
                    Err(_) => {
                        cached_network_label = wifi::sysfs_network_summary()
                            .await
                            .unwrap_or_else(|| default_network_label().to_owned());
                    }
                }
            }
        }

        // Check Bluetooth adapter power only on forced refreshes or every 2nd cycle (60s),
        // skipping `bluetoothctl` entirely when unavailable or no HCI adapter exists on Linux.
        if need_bt_check {
            if has_bt_adapter {
                match bluetooth::is_powered().await {
                    Ok(powered) => cached_bt_powered = Some(powered),
                    Err(SystemError::Unavailable(_)) => {
                        bluetoothctl_unavailable = true;
                        cached_bt_powered = None;
                    }
                    Err(_) => cached_bt_powered = None,
                }
            } else {
                cached_bt_powered = None;
            }
        }

        let snapshot = SystemStatusSnapshot {
            network_label: cached_network_label.clone(),
            bluetooth_powered: cached_bt_powered,
            battery,
        };

        // Only wake the UI when a top-bar value actually changes.
        if last_snapshot.as_ref() != Some(&snapshot) {
            last_snapshot = Some(snapshot.clone());
            send_event(&tx, &ctx, &suspension, SystemEvent::StatusUpdated(snapshot));
        }

        force_refresh = false;
        poll_tick = poll_tick.wrapping_add(1);

        if shutdown.load(Ordering::Acquire) {
            break;
        }
        if suspension.is_active() {
            continue;
        }

        let poll_interval = status_poll_interval(performance_mode.load(Ordering::Acquire));
        tokio::select! {
            () = tokio::time::sleep(poll_interval) => {}
            () = notify.notified() => {
                force_refresh = true;
            }
            () = suspension.wait_for_change() => {}
        }
    }
}

const fn default_network_label() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "Offline"
    }
    #[cfg(not(target_os = "linux"))]
    {
        "Desktop"
    }
}

fn read_linux_net_signature_sync() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let entries = std::fs::read_dir("/sys/class/net").ok()?;
        let mut pairs = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "lo" {
                continue;
            }
            let state = std::fs::read_to_string(entry.path().join("operstate")).unwrap_or_default();
            let carrier = std::fs::read_to_string(entry.path().join("carrier")).unwrap_or_default();
            pairs.push((name, format!("{}:{}", state.trim(), carrier.trim())));
        }
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        let mut sig = String::new();
        for (name, state) in pairs {
            sig.push_str(&name);
            sig.push('=');
            sig.push_str(&state);
            sig.push(';');
        }
        Some(sig)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn has_linux_bluetooth_adapter_sync() -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/sys/class/bluetooth") else {
            return false;
        };
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("hci"))
            {
                return true;
            }
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

async fn has_linux_bluetooth_adapter() -> bool {
    tokio::task::spawn_blocking(has_linux_bluetooth_adapter_sync)
        .await
        .unwrap_or(false)
}

fn send_event(
    tx: &mpsc::Sender<SystemEvent>,
    ctx: &egui::Context,
    suspension: &StreamSuspension,
    event: SystemEvent,
) {
    if tx.send(event).is_ok() && !suspension.is_active() {
        ctx.request_repaint();
    }
}

/// Manages a single `bluetoothctl` discovery child process so manual UI scans and background
/// auto-pair discovery never collide.
#[derive(Default)]
struct ScanChild {
    #[cfg(target_os = "linux")]
    child: Option<tokio::process::Child>,
    #[cfg(target_os = "linux")]
    stdin: Option<tokio::process::ChildStdin>,
    active: bool,
}

impl ScanChild {
    /// Returns `true` if a `bluetoothctl` scan child is currently running and has not exited.
    fn is_alive(&mut self) -> bool {
        if !self.active {
            return false;
        }
        #[cfg(target_os = "linux")]
        {
            if let Some(child) = self.child.as_mut() {
                match child.try_wait() {
                    Ok(None) => return true,
                    Ok(Some(_)) | Err(_) => {
                        self.child = None;
                        self.stdin = None;
                        self.active = false;
                        return false;
                    }
                }
            }
            self.active = false;
            false
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            clippy::unused_async,
            clippy::unused_async_trait_impl,
            clippy::needless_bool,
            reason = "spawns bluetoothctl scan process asynchronously on Linux"
        )
    )]
    async fn ensure_running(&mut self) -> bool {
        if self.is_alive() {
            return true;
        }
        #[cfg(target_os = "linux")]
        {
            use std::process::Stdio;
            use tokio::io::AsyncWriteExt;
            use tokio::process::Command;

            let Ok(mut child) = Command::new("bluetoothctl")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
            else {
                return false;
            };
            let mut stdin = child.stdin.take();
            if let Some(ref mut w) = stdin {
                let _ = w.write_all(b"scan on\n").await;
                let _ = w.flush().await;
            }
            self.child = Some(child);
            self.stdin = stdin;
            self.active = true;
            true
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            clippy::unused_async,
            reason = "stops bluetoothctl scan child asynchronously on Linux"
        )
    )]
    async fn stop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        #[cfg(target_os = "linux")]
        {
            use tokio::io::AsyncWriteExt;
            if let Some(mut stdin) = self.stdin.take() {
                let _ = stdin.write_all(b"scan off\nquit\n").await;
                let _ = stdin.flush().await;
            }
            if let Some(mut child) = self.child.take() {
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            }
            let _ = bluetooth::stop_scan().await;
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "centralized Bluetooth actor supervising DRM wake detection, duty-cycled scans, and commands"
)]
async fn run_bluetooth_manager(
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<BtManagerCommand>,
    shutdown: Arc<AtomicBool>,
    status_notify: Arc<Notify>,
    suspension: Arc<StreamSuspension>,
    tx: mpsc::Sender<SystemEvent>,
    ctx: egui::Context,
) {
    let mut coord = BluetoothCoordinator::default();
    let mut known_controllers: Vec<String> = Vec::new();
    let mut scan_child = ScanChild::default();
    let mut scan_cache = ScanNonControllerCache::default();
    let mut passive_no_paired = false;
    let mut last_hunting = false;
    let mut last_pairing_window: Option<Instant> = None;
    let mut startup_wake_pending = true;
    let mut last_bt_result: DiffCache<ToolResult<BluetoothSnapshot>> = DiffCache::default();
    let mut next_drm_poll_at: Option<Instant> = None;
    let mut next_hunt_poll_at: Option<Instant> = None;

    // Discover external DRM connector status paths once and seed baseline states without
    // firing an initial edge. Reuses preallocated buffers on subsequent polls (zero `read_dir`).
    let mut drm_probe = tokio::task::spawn_blocking(display::DrmConnectorProbe::discover_system)
        .await
        .unwrap_or_default();

    // Initial adapter power check (best-effort; fails silently on non-Linux or no HCI adapter).
    if has_linux_bluetooth_adapter().await
        && let Ok(powered) = bluetooth::is_powered().await
    {
        let mut c = coord.context();
        c.adapter_powered = powered;
        coord.update_context(c);
    }

    while !shutdown.load(Ordering::Acquire) {
        let now = Instant::now();
        let mut c = coord.context();
        c.stream_active = suspension.is_active();
        coord.update_context(c);
        coord.tick(now);

        let mode = coord.mode_at(now);
        let hunting = matches!(
            mode,
            BluetoothMode::BackgroundHunt {
                auto_pair_scanning: true,
                ..
            } | BluetoothMode::BackgroundHunt {
                periodic_paused: true,
                ..
            }
        );
        if hunting != last_hunting {
            last_hunting = hunting;
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::BluetoothHuntingChanged(hunting),
            );
        }

        let pairing_window = coord.pairing_window_expires_at(now);
        if pairing_window != last_pairing_window {
            last_pairing_window = pairing_window;
            send_event(
                &tx,
                &ctx,
                &suspension,
                SystemEvent::BluetoothPairingWindowChanged(pairing_window),
            );
        }

        let need_scan = matches!(
            mode,
            BluetoothMode::ManualUi { scanning: true }
                | BluetoothMode::BackgroundHunt {
                    auto_pair_scanning: true,
                    ..
                }
        );
        if need_scan {
            if !scan_child.is_alive() {
                if has_linux_bluetooth_adapter().await
                    && matches!(bluetooth::is_powered().await, Ok(false))
                {
                    let mut c = coord.context();
                    c.adapter_powered = false;
                    coord.update_context(c);
                    scan_child.stop().await;
                    continue;
                }
                let _ = scan_child.ensure_running().await;
            }
        } else {
            if scan_child.is_alive() {
                scan_cache.clear();
            }
            scan_child.stop().await;
        }

        let c_now = coord.context();
        let monitor_drm = !drm_probe.is_empty()
            && c_now.adapter_powered
            && !c_now.stream_active
            && !c_now.manual_ui_active
            && c_now.connected_gamepads == 0
            && c_now.auto_pair_mode == AutoPairDiscoveryMode::OnDisplayWake;
        if monitor_drm {
            if next_drm_poll_at.is_none() {
                next_drm_poll_at = Some(now + bluetooth::DRM_WAKE_POLL_INTERVAL);
            }
        } else {
            next_drm_poll_at = None;
        }

        let hunt_interval = match mode {
            BluetoothMode::ManualUi { scanning: true } => {
                Some(bluetooth::LIVE_BT_SCAN_POLL_INTERVAL)
            }
            BluetoothMode::BackgroundHunt {
                auto_pair_scanning: true,
                ..
            } => Some(bluetooth::HUNT_BT_POLL_INTERVAL),
            BluetoothMode::BackgroundHunt {
                auto_connect: true,
                auto_pair_scanning: false,
                ..
            } => Some(if passive_no_paired {
                bluetooth::PASSIVE_NO_PAIRED_POLL_INTERVAL
            } else {
                bluetooth::PASSIVE_AUTO_CONNECT_POLL_INTERVAL
            }),
            BluetoothMode::Idle
            | BluetoothMode::ManualUi { scanning: false }
            | BluetoothMode::BackgroundHunt {
                auto_connect: false,
                auto_pair_scanning: false,
                ..
            } => None,
        };
        if let Some(interval) = hunt_interval {
            if next_hunt_poll_at.is_none() {
                next_hunt_poll_at = Some(now + interval);
            }
        } else {
            next_hunt_poll_at = None;
        }

        let mut next_wake_at = now + Duration::from_secs(3600);
        if let Some(t) = next_drm_poll_at {
            next_wake_at = next_wake_at.min(t);
        }
        if let Some(t) = next_hunt_poll_at {
            next_wake_at = next_wake_at.min(t);
        }
        if let Some(t) = coord.next_transition_at(now) {
            next_wake_at = next_wake_at.min(t);
        }
        let sleep_dur = next_wake_at.saturating_duration_since(now);

        tokio::select! {
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else { break; };
                if matches!(cmd, BtManagerCommand::Shutdown) {
                    break;
                }
                let was_update_ctx = matches!(cmd, BtManagerCommand::UpdateContext { .. });
                handle_bt_manager_cmd(
                    cmd,
                    &mut coord,
                    &mut known_controllers,
                    &mut scan_child,
                    &mut scan_cache,
                    &mut last_bt_result,
                    &status_notify,
                    &suspension,
                    &tx,
                    &ctx,
                ).await;
                if was_update_ctx && startup_wake_pending {
                    startup_wake_pending = false;
                    let _ = coord.trigger_display_wake_window(Instant::now());
                }
                passive_no_paired = false;
                next_hunt_poll_at = None;
            }
            () = suspension.wait_for_change() => {}
            () = tokio::time::sleep(sleep_dur) => {
                let tick_now = Instant::now();
                if let Some(due) = next_drm_poll_at
                    && tick_now >= due
                {
                    next_drm_poll_at = Some(tick_now + bluetooth::DRM_WAKE_POLL_INTERVAL);
                    let probe = std::mem::take(&mut drm_probe);
                    let (returned_probe, woke) = tokio::task::spawn_blocking(move || {
                        let mut probe = probe;
                        let woke = probe.poll_wake_edge();
                        (probe, woke)
                    })
                    .await
                    .unwrap_or_else(|_| (display::DrmConnectorProbe::default(), false));
                    drm_probe = returned_probe;
                    if woke {
                        let _ = coord.trigger_display_wake_window(Instant::now());
                        next_hunt_poll_at = None;
                    }
                }

                if let Some(due) = next_hunt_poll_at
                    && tick_now >= due
                {
                    next_hunt_poll_at = None;
                    match coord.mode_at(tick_now) {
                        BluetoothMode::ManualUi { scanning: true } => {
                            if let Ok(snap) = bluetooth::get_snapshot_cached(Some(&mut scan_cache)).await {
                                let res = ToolResult::Available(snap);
                                if last_bt_result.should_emit(&res, false) {
                                    send_event(
                                        &tx,
                                        &ctx,
                                        &suspension,
                                        SystemEvent::BluetoothLoaded(res),
                                    );
                                }
                            }
                        }
                        BluetoothMode::BackgroundHunt {
                            auto_connect,
                            auto_pair_scanning,
                            ..
                        } if auto_connect || auto_pair_scanning => {
                            let has_paired_controllers = run_bt_hunt_step(
                                &mut coord,
                                &known_controllers,
                                &mut scan_child,
                                auto_pair_scanning.then_some(&mut scan_cache),
                                &suspension,
                                &tx,
                                &ctx,
                            ).await;
                            passive_no_paired = !auto_pair_scanning && !has_paired_controllers;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    scan_child.stop().await;
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "actor command handler dispatches all BtManagerCommand variants sequentially"
)]
async fn handle_bt_manager_cmd(
    cmd: BtManagerCommand,
    coord: &mut BluetoothCoordinator,
    known_controllers: &mut Vec<String>,
    scan_child: &mut ScanChild,
    scan_cache: &mut ScanNonControllerCache,
    last_bt_result: &mut DiffCache<ToolResult<BluetoothSnapshot>>,
    status_notify: &Arc<Notify>,
    suspension: &Arc<StreamSuspension>,
    tx: &mpsc::Sender<SystemEvent>,
    ctx: &egui::Context,
) {
    match cmd {
        BtManagerCommand::UpdateContext {
            connected_gamepads,
            manual_ui_active,
            auto_connect_enabled,
            auto_pair_mode,
            known_controllers: next_known,
        } => {
            *known_controllers = next_known;
            let mut c = coord.context();
            c.connected_gamepads = connected_gamepads;
            if c.manual_ui_active && !manual_ui_active {
                c.manual_scan_requested = false;
            }
            c.manual_ui_active = manual_ui_active;
            c.auto_connect_enabled = auto_connect_enabled;
            c.auto_pair_mode = auto_pair_mode;
            coord.update_context(c);
        }
        BtManagerCommand::RefreshSnapshot => {
            let res = ToolResult::from_system_result(bluetooth::get_snapshot().await);
            if let ToolResult::Available(ref snap) = res {
                let mut c = coord.context();
                c.adapter_powered = snap.powered;
                coord.update_context(c);
            }
            if last_bt_result.should_emit(&res, false) {
                send_event(tx, ctx, suspension, SystemEvent::BluetoothLoaded(res));
            }
        }
        BtManagerCommand::SetPower(on) => {
            if !on {
                scan_cache.clear();
                scan_child.stop().await;
            }
            let res = bluetooth::set_power(on)
                .await
                .map(|()| {
                    if on {
                        "Bluetooth turned on".to_owned()
                    } else {
                        "Bluetooth turned off".to_owned()
                    }
                })
                .map_err(|err| err.to_string());
            let mut c = coord.context();
            c.adapter_powered = on && res.is_ok();
            if !on {
                c.manual_scan_requested = false;
            }
            coord.update_context(c);
            send_event(
                tx,
                ctx,
                suspension,
                SystemEvent::BluetoothActionFinished(res),
            );
            status_notify.notify_one();
        }
        BtManagerCommand::SetManualScan(enable) => {
            let mut c = coord.context();
            c.manual_scan_requested = enable;
            coord.update_context(c);
            scan_cache.clear();
            if !enable {
                scan_child.stop().await;
                send_event(
                    tx,
                    ctx,
                    suspension,
                    SystemEvent::BluetoothScanFinished(Ok(())),
                );
            }
        }
        BtManagerCommand::ManualPairConnect(mac) => {
            let mut c = coord.context();
            c.manual_scan_requested = false;
            coord.update_context(c);
            scan_cache.clear();
            scan_child.stop().await;
            coord.clear_manual_ignored(&mac);
            send_event(tx, ctx, suspension, SystemEvent::BluetoothPairingBusy(true));
            let res = bluetooth::pair_trust_connect(&mac)
                .await
                .map(|()| format!("Connected to {mac}"))
                .map_err(|err| err.to_string());
            send_event(
                tx,
                ctx,
                suspension,
                SystemEvent::BluetoothPairingBusy(false),
            );
            send_event(
                tx,
                ctx,
                suspension,
                SystemEvent::BluetoothActionFinished(res),
            );
        }
        BtManagerCommand::ManualDisconnect(mac) => {
            coord.mark_manual_ignored(&mac);
            let res = bluetooth::disconnect_device(&mac)
                .await
                .map(|()| format!("Disconnected {mac}"))
                .map_err(|err| err.to_string());
            send_event(
                tx,
                ctx,
                suspension,
                SystemEvent::BluetoothActionFinished(res),
            );
        }
        BtManagerCommand::ManualRemove(mac) => {
            coord.mark_manual_ignored(&mac);
            let res = bluetooth::remove_device(&mac)
                .await
                .map(|()| format!("Removed {mac}"))
                .map_err(|err| err.to_string());
            send_event(
                tx,
                ctx,
                suspension,
                SystemEvent::BluetoothActionFinished(res),
            );
        }
        BtManagerCommand::Shutdown => {}
    }
}

async fn run_bt_hunt_step(
    coord: &mut BluetoothCoordinator,
    known_controllers: &[String],
    scan_child: &mut ScanChild,
    scan_cache: Option<&mut ScanNonControllerCache>,
    suspension: &Arc<StreamSuspension>,
    tx: &mpsc::Sender<SystemEvent>,
    ctx: &egui::Context,
) -> bool {
    let snap = if let Some(cache) = scan_cache {
        let Ok(snap) = bluetooth::get_snapshot_cached(Some(cache)).await else {
            return true;
        };
        snap
    } else {
        // Passive auto-connect mode (no active scan): query paired devices only so cached
        // unpaired BLE/BT devices never trigger per-device `bluetoothctl info` subprocesses.
        let Ok(snap) = bluetooth::get_paired_snapshot().await else {
            return true;
        };
        snap
    };
    if !snap.powered {
        let mut c = coord.context();
        c.adapter_powered = false;
        coord.update_context(c);
        scan_child.stop().await;
        return false;
    }

    let has_paired_controllers = snap.devices.iter().any(|d| {
        d.paired
            && (d.is_controller
                || known_controllers
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(&d.mac)))
    });

    let now = Instant::now();
    let action = coord.next_hunt_action(now, &snap.devices, known_controllers);
    match action {
        HuntAction::None => {}
        HuntAction::ConnectKnown { mac, name } => {
            let is_advertising = snap
                .devices
                .iter()
                .find(|d| d.mac.eq_ignore_ascii_case(&mac))
                .is_some_and(|d| d.rssi.is_some());
            scan_child.stop().await;
            let ok = bluetooth::connect_known_device(&mac).await.is_ok();
            coord.record_connect_result(&mac, ok, is_advertising, Instant::now());
            if ok {
                send_event(
                    tx,
                    ctx,
                    suspension,
                    SystemEvent::BluetoothAutoPaired { mac, name },
                );
            }
        }
        HuntAction::RemoveAndRepairKnown { mac, name } => {
            scan_child.stop().await;
            send_event(tx, ctx, suspension, SystemEvent::BluetoothPairingBusy(true));
            let ok = bluetooth::remove_and_pair_connect(&mac).await.is_ok();
            send_event(
                tx,
                ctx,
                suspension,
                SystemEvent::BluetoothPairingBusy(false),
            );
            coord.record_pair_result(&mac, ok, Instant::now());
            if ok {
                send_event(
                    tx,
                    ctx,
                    suspension,
                    SystemEvent::BluetoothAutoPaired { mac, name },
                );
            }
        }
        HuntAction::AutoPairNew { mac, name } => {
            scan_child.stop().await;
            send_event(tx, ctx, suspension, SystemEvent::BluetoothPairingBusy(true));
            let ok = bluetooth::pair_trust_connect(&mac).await.is_ok();
            send_event(
                tx,
                ctx,
                suspension,
                SystemEvent::BluetoothPairingBusy(false),
            );
            coord.record_pair_result(&mac, ok, Instant::now());
            if ok {
                send_event(
                    tx,
                    ctx,
                    suspension,
                    SystemEvent::BluetoothAutoPaired { mac, name },
                );
            }
        }
    }

    has_paired_controllers
}

async fn run_power_manager(
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<PowerManagerCommand>,
    initial_policy: PowerConfig,
    shutdown: Arc<AtomicBool>,
    suspension: Arc<StreamSuspension>,
) {
    let mut policy = initial_policy;
    let mut inhibitor = InhibitorGuard::default();
    let mut blank_state = ScreenBlankState::default();

    // Discover `/proc/acpi/button/lid/*/state` once at startup. On SBCs/desktops without a
    // lid switch, `lid_state_path` is `None` and the 3 s lid-polling timer is disabled completely.
    let lid_state_path: Option<PathBuf> =
        tokio::task::spawn_blocking(power::discover_system_lid_state_path)
            .await
            .ok()
            .flatten();
    let mut last_lid_closed = if let Some(ref path) = lid_state_path {
        let p = path.clone();
        tokio::task::spawn_blocking(move || power::read_lid_closed_from_path(&p))
            .await
            .ok()
            .flatten()
            .unwrap_or(false)
    } else {
        false
    };

    inhibitor.sync(policy.lid_close).await;

    while !shutdown.load(Ordering::Acquire) {
        let Some(lid_path) = lid_state_path
            .as_ref()
            .filter(|_| policy.lid_close == LidCloseAction::Suspend)
        else {
            // No lid hardware or lid-close suspend disabled: park purely on commands (0 wakeups).
            let Some(cmd) = cmd_rx.recv().await else {
                break;
            };
            if handle_power_cmd(cmd, &mut policy, &mut inhibitor, &mut blank_state).await {
                break;
            }
            continue;
        };

        if suspension.is_active() {
            // While streaming, do not wake every 3 s; wait for commands or stream resume.
            tokio::select! {
                maybe_cmd = cmd_rx.recv() => {
                    let Some(cmd) = maybe_cmd else { break; };
                    if handle_power_cmd(cmd, &mut policy, &mut inhibitor, &mut blank_state).await {
                        break;
                    }
                }
                () = suspension.wait_for_change() => {}
            }
            continue;
        }

        tokio::select! {
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else { break; };
                if handle_power_cmd(cmd, &mut policy, &mut inhibitor, &mut blank_state).await {
                    break;
                }
            }
            () = suspension.wait_for_change() => {}
            () = tokio::time::sleep(Duration::from_secs(3)) => {
                if !suspension.is_active() {
                    let p = lid_path.clone();
                    if let Some(closed) = tokio::task::spawn_blocking(move || {
                        power::read_lid_closed_from_path(&p)
                    })
                    .await
                    .ok()
                    .flatten()
                    {
                        if closed && !last_lid_closed {
                            let _ = power::execute_power_action(PowerAction::Suspend).await;
                        }
                        last_lid_closed = closed;
                    }
                }
            }
        }
    }

    display::restore_screen(&mut blank_state).await;
    inhibitor.release().await;
}

/// Processes a single [`PowerManagerCommand`]. Returns `true` if the manager should shut down.
async fn handle_power_cmd(
    cmd: PowerManagerCommand,
    policy: &mut PowerConfig,
    inhibitor: &mut InhibitorGuard,
    blank_state: &mut ScreenBlankState,
) -> bool {
    match cmd {
        PowerManagerCommand::UpdatePolicy(next) => {
            *policy = next;
            inhibitor.sync(policy.lid_close).await;
            false
        }
        PowerManagerCommand::SetScreenBlanked(true) => {
            display::blank_screen(blank_state).await;
            false
        }
        PowerManagerCommand::SetScreenBlanked(false) => {
            display::restore_screen(blank_state).await;
            false
        }
        PowerManagerCommand::Shutdown => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_cache_skips_unchanged_values_unless_forced() {
        let mut cache: DiffCache<Vec<String>> = DiffCache::default();
        let first = vec!["SSID-A".to_owned()];
        assert!(cache.should_emit(&first, false));
        assert!(!cache.should_emit(&first, false));
        assert!(cache.should_emit(&first, true));

        let changed = vec!["SSID-A".to_owned(), "SSID-B".to_owned()];
        assert!(cache.should_emit(&changed, false));
        assert!(!cache.should_emit(&changed, false));
    }

    #[test]
    fn performance_mode_lengthens_background_telemetry_intervals() {
        assert!(status_poll_interval(true) > status_poll_interval(false));
        assert!(controller_hw_poll_interval(true) > controller_hw_poll_interval(false));
    }
}
