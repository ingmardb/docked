//! Background `tokio` service coordinating Moonlight host polling, `WoL`, pairing, and streaming.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, mpsc};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use tokio::sync::{Notify, OnceCell, oneshot};
use tokio::task::JoinSet;

use crate::config::{AppConfig, AppLanguage, ControllerLightbarMode, HostConfig, StreamSettings};
use crate::moonlight::discovery::{self, DiscoveredHost};
use crate::moonlight::health::{self, PostStreamReport, PreStreamFlightReport, VaapiCapabilities};
use crate::moonlight::wol::{
    DEFAULT_PROBE_TIMEOUT, MacAddress, discover_host_mac, discover_host_mac_arp_only,
    fetch_serverinfo, probe_host_serverinfo, send_magic_packet,
};
use crate::moonlight::{
    AppsLoadError, classify_list_apps_error, conf, list_apps, pair_host, quit_app,
    resolve_moonlight_binary, stream_app,
};

const FAST_HOST_POLL_INTERVAL: Duration = Duration::from_secs(5);
const IDLE_HOST_POLL_INTERVAL: Duration = Duration::from_secs(20);
const PERF_IDLE_HOST_POLL_INTERVAL: Duration = Duration::from_secs(45);
const FAST_POLL_WINDOW: Duration = Duration::from_secs(60);

/// Returns `true` when `mDNS` host discovery should launch immediately at startup (no hosts saved).
#[must_use]
pub const fn should_start_mdns_immediately(saved_host_count: usize) -> bool {
    saved_host_count == 0
}

/// Returns `true` when a one-shot post-probe `mDNS` burst should run after the first host poll
/// (to recover DHCP IP changes when at least one saved host probed offline).
#[must_use]
pub const fn should_trigger_post_probe_mdns(
    already_triggered: bool,
    any_host_offline: bool,
) -> bool {
    !already_triggered && any_host_offline
}

/// Returns the idle host polling interval adjusted for Performance Mode.
#[must_use]
pub const fn idle_host_poll_interval(performance_mode: bool) -> Duration {
    if performance_mode {
        PERF_IDLE_HOST_POLL_INTERVAL
    } else {
        IDLE_HOST_POLL_INTERVAL
    }
}

/// Pending Moonlight launch target held while an optional Layer 1 pre-stream check completes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingStreamLaunch {
    /// Target host ID.
    pub host_id: String,
    /// Target Moonlight application title.
    pub app_name: String,
}

/// Events emitted asynchronously from [`MoonlightService`] back to the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub enum MoonlightEvent {
    /// Resolved path of the Moonlight CLI binary computed off the UI thread.
    BinaryResolved(String),
    /// A configured host transitioned between online and offline reachability.
    HostStatusChanged {
        /// Identifier of the host whose status changed.
        host_id: String,
        /// `true` if the host is reachable on the Moonlight port.
        online: bool,
    },
    /// Completed `moonlight list` result for a host.
    AppsLoaded {
        /// Identifier of the host that was queried.
        host_id: String,
        /// Parsed application names or a categorized load error.
        apps: Result<Vec<String>, AppsLoadError>,
    },
    /// Result of sending a Wake-on-LAN magic packet.
    WolSent {
        /// Identifier of the target host.
        host_id: String,
        /// Display name of the target host.
        host_name: String,
        /// `Ok(())` on success or an error description.
        result: Result<(), String>,
    },
    /// Result of executing a host's remote shutdown command.
    HostShutdownFinished {
        /// Identifier of the target host.
        host_id: String,
        /// Display name of the target host.
        host_name: String,
        /// `Ok(())` on success or an error description.
        result: Result<(), String>,
    },
    /// Result of terminating the active remote app/session on a host via `moonlight quit`.
    QuitFinished {
        /// Identifier of the target host.
        host_id: String,
        /// Display name of the target host.
        host_name: String,
        /// `Ok(())` on success or an error description.
        result: Result<(), String>,
    },
    /// Pairing PIN extracted from `moonlight pair` output.
    PairPin {
        /// Identifier of the host being paired.
        host_id: String,
        /// 4-digit PIN to enter on the host PC.
        pin: String,
    },
    /// Pairing process exited or was cancelled.
    PairFinished {
        /// Identifier of the host being paired.
        host_id: String,
        /// Display name of the host.
        host_name: String,
        /// `Ok(())` on success or an error/cancellation description.
        result: Result<(), String>,
    },
    /// Active `moonlight stream` child process exited.
    StreamFinished {
        /// Identifier of the streamed host.
        host_id: String,
        /// Name of the streamed application.
        app_name: String,
        /// Optional error message if Moonlight exited with a non-zero status.
        error: Option<String>,
    },
    /// Host `/serverinfo` active session status changed (`Resume` vs `Stream`).
    HostSessionChanged {
        /// Identifier of the host.
        host_id: String,
        /// Active GameStream/Sunshine application ID (`0` when idle).
        current_game_id: u32,
        /// Whether the host currently reports an active/busy session.
        is_busy: bool,
    },
    /// Automatically discovered a host's Wake-on-LAN MAC address after pairing or online probe.
    MacDiscovered {
        /// Identifier of the host whose MAC address was discovered.
        host_id: String,
        /// Canonical uppercase MAC address (`AA:BB:CC:DD:EE:FF`).
        mac: String,
    },
    /// Learned a saved host's stable `<uniqueid>` UUID from `/serverinfo`.
    UniqueIdDiscovered {
        /// Identifier of the host whose UUID was learned.
        host_id: String,
        /// Stable GameStream/Sunshine `<uniqueid>` string.
        unique_id: String,
    },
    /// A Moonlight/Sunshine host was resolved on the LAN over `mDNS` (`_nvstream._tcp.local.`).
    HostDiscovered(DiscoveredHost),
    /// Local `mDNS` host discovery active state changed (`true` = scanning, `false` = stopped).
    DiscoveryStateChanged(bool),
    /// Layer 1 cached Linux VA-API hardware decode capabilities probed once per session.
    VaapiCapabilitiesLoaded(VaapiCapabilities),
    /// Layer 1 Pre-Stream Flight Check completed (manual on-demand check).
    PreStreamCheckFinished {
        /// Completed flight check report.
        report: PreStreamFlightReport,
        /// Optional pending launch if triggered from a pre-launch flow.
        pending_launch: Option<PendingStreamLaunch>,
    },
    /// Layer 2 Post-Stream Moonlight Telemetry Analysis completed after a stream exited.
    PostStreamReportReady(PostStreamReport),
}

/// Shared suspension coordinator that pauses gamepad polling, background network/system pollers,
/// and UI rendering while an external child process (Moonlight stream or addon) is active.
#[derive(Debug)]
pub struct StreamSuspension {
    active: AtomicBool,
    gamepad_released: AtomicBool,
    gamepad_released_notify: Notify,
    async_notify: Notify,
    sync_lock: Mutex<bool>,
    sync_cvar: Condvar,
}

impl Default for StreamSuspension {
    fn default() -> Self {
        Self {
            active: AtomicBool::new(false),
            gamepad_released: AtomicBool::new(true),
            gamepad_released_notify: Notify::new(),
            async_notify: Notify::new(),
            sync_lock: Mutex::new(false),
            sync_cvar: Condvar::new(),
        }
    }
}

impl StreamSuspension {
    /// Creates a new unsuspended [`StreamSuspension`] coordinator.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Returns `true` while a Moonlight stream or addon process is active.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Marks whether the launcher's `gilrs` gamepad listener has closed its `/dev/input/event*`
    /// file descriptors so child processes (like Moonlight's SDL2) can open controllers cleanly.
    pub fn set_gamepad_released(&self, released: bool) {
        self.gamepad_released.store(released, Ordering::Release);
        if released {
            self.gamepad_released_notify.notify_waiters();
        }
    }

    /// Returns `true` when the launcher's gamepad listener is not currently holding input devices.
    #[must_use]
    pub fn is_gamepad_released(&self) -> bool {
        self.gamepad_released.load(Ordering::Acquire)
    }

    /// Waits up to `timeout` for the launcher's gamepad listener to drop `gilrs` and close
    /// `/dev/input/event*` before launching a Moonlight stream.
    pub async fn wait_for_gamepad_released(&self, timeout: Duration) {
        let deadline = tokio::time::Instant::now() + timeout;
        while !self.is_gamepad_released() {
            let notified = self.gamepad_released_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_gamepad_released() {
                break;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                break;
            }
        }
    }

    /// Marks the launcher as suspended until the returned [`StreamSuspensionGuard`] is dropped.
    #[must_use]
    pub fn acquire(self: &Arc<Self>, egui_ctx: egui::Context) -> StreamSuspensionGuard {
        StreamSuspensionGuard::acquire(Arc::clone(self), egui_ctx)
    }

    /// Parks the calling OS thread on a `Condvar` while suspended (zero wakeups/sec).
    pub fn wait_while_active_sync(&self, shutdown: &AtomicBool) {
        let mut paused = self
            .sync_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *paused && !shutdown.load(Ordering::Acquire) {
            paused = self
                .sync_cvar
                .wait(paused)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// Wakes any OS threads parked in [`Self::wait_while_active_sync`] (e.g. during shutdown).
    pub fn wake_sync_waiters(&self) {
        let _guard = self
            .sync_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.sync_cvar.notify_all();
    }

    /// Wakes any async tasks waiting in [`Self::wait_until_resumed`] (e.g. during shutdown).
    pub fn wake_async_waiters(&self) {
        self.async_notify.notify_waiters();
    }

    /// Suspends until [`Self::is_active`] changes or [`Self::wake_async_waiters`] is called.
    pub async fn wait_for_change(&self) {
        self.async_notify.notified().await;
    }

    /// Suspends the calling async task with zero timers until streaming ends or `shutdown` is set.
    pub async fn wait_until_resumed(&self, shutdown: &AtomicBool) {
        while self.is_active() && !shutdown.load(Ordering::Acquire) {
            let notified = self.async_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.is_active() || shutdown.load(Ordering::Acquire) {
                break;
            }
            notified.await;
        }
    }

    fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Release);
        {
            let mut guard = self
                .sync_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = active;
        }
        self.sync_cvar.notify_all();
        self.async_notify.notify_waiters();
    }
}

/// RAII guard that suspends gamepad input, background pollers, and UI repaints for the lifetime
/// of an external child process (such as a Moonlight stream or an installed addon).
pub struct StreamSuspensionGuard {
    suspension: Arc<StreamSuspension>,
    egui_ctx: egui::Context,
}

impl StreamSuspensionGuard {
    /// Marks the launcher as suspended until the returned guard is dropped.
    #[must_use]
    pub fn acquire(suspension: Arc<StreamSuspension>, egui_ctx: egui::Context) -> Self {
        suspension.set_active(true);
        Self {
            suspension,
            egui_ctx,
        }
    }
}

impl Drop for StreamSuspensionGuard {
    fn drop(&mut self) {
        self.suspension.set_active(false);
        self.egui_ctx.request_repaint();
    }
}

/// Coordinates background `tokio` tasks for Moonlight CLI commands, `WoL`, and host reachability.
pub struct MoonlightService {
    runtime: tokio::runtime::Handle,
    egui_ctx: egui::Context,
    tx: mpsc::Sender<MoonlightEvent>,
    rx: mpsc::Receiver<MoonlightEvent>,
    hosts: Arc<RwLock<Vec<HostConfig>>>,
    moonlight_bin: Arc<RwLock<String>>,
    poller_notify: Arc<Notify>,
    fast_poll_until: Arc<Mutex<Option<Instant>>>,
    poller_shutdown: Arc<AtomicBool>,
    suspension: Arc<StreamSuspension>,
    performance_mode: Arc<AtomicBool>,
    pair_cancel: Option<oneshot::Sender<()>>,
    discovery_cancel: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    vaapi_caps: Arc<OnceCell<VaapiCapabilities>>,
}

impl MoonlightService {
    /// Starts the background host poller and dispatches Auto-WoL packets for configured hosts.
    #[must_use]
    pub fn start(
        runtime: &tokio::runtime::Handle,
        egui_ctx: egui::Context,
        config: &AppConfig,
        suspension: Arc<StreamSuspension>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let hosts = Arc::new(RwLock::new(config.hosts.clone()));
        let configured_bin = config.effective_moonlight_bin().to_owned();
        let moonlight_bin = Arc::new(RwLock::new(configured_bin.clone()));
        let poller_notify = Arc::new(Notify::new());
        let has_auto_wol = config
            .hosts
            .iter()
            .any(|h| h.auto_wol_on_boot && h.mac_address.is_some());
        let fast_poll_until = Arc::new(Mutex::new(
            has_auto_wol.then(|| Instant::now() + FAST_POLL_WINDOW),
        ));
        let poller_shutdown = Arc::new(AtomicBool::new(false));
        let performance_mode = Arc::new(AtomicBool::new(config.performance_mode));
        let discovery_cancel = Arc::new(Mutex::new(None));
        let immediate_mdns = should_start_mdns_immediately(config.hosts.len());

        let mut service = Self {
            runtime: runtime.clone(),
            egui_ctx: egui_ctx.clone(),
            tx: tx.clone(),
            rx,
            hosts: Arc::clone(&hosts),
            moonlight_bin: Arc::clone(&moonlight_bin),
            poller_notify: Arc::clone(&poller_notify),
            fast_poll_until: Arc::clone(&fast_poll_until),
            poller_shutdown: Arc::clone(&poller_shutdown),
            suspension: Arc::clone(&suspension),
            performance_mode: Arc::clone(&performance_mode),
            pair_cancel: None,
            discovery_cancel: Arc::clone(&discovery_cancel),
            vaapi_caps: Arc::new(OnceCell::new()),
        };

        // Resolve the Moonlight binary path off the UI thread so startup never blocks on PATH I/O.
        let bin_store = Arc::clone(&moonlight_bin);
        let bin_tx = tx.clone();
        let bin_ctx = egui_ctx.clone();
        let bin_suspension = Arc::clone(&suspension);
        runtime.spawn(async move {
            let resolved =
                tokio::task::spawn_blocking(move || resolve_moonlight_binary(&configured_bin))
                    .await
                    .unwrap_or_else(|_| "moonlight".to_owned());
            if let Ok(mut guard) = bin_store.write() {
                (*guard).clone_from(&resolved);
            }
            send_event(
                &bin_tx,
                &bin_ctx,
                &bin_suspension,
                MoonlightEvent::BinaryResolved(resolved),
            );
        });

        // Probe VA-API hardware decode capabilities once per session off the UI thread when
        // Layer 1 pre-stream flight checks are enabled (zero cost when disabled).
        if config.stream_health.pre_stream_checks {
            let vaapi_store = Arc::clone(&service.vaapi_caps);
            let vaapi_tx = tx.clone();
            let vaapi_ctx = egui_ctx.clone();
            let vaapi_suspension = Arc::clone(&suspension);
            runtime.spawn(async move {
                let caps = vaapi_store
                    .get_or_init(health::probe_vaapi_capabilities)
                    .await
                    .clone();
                send_event(
                    &vaapi_tx,
                    &vaapi_ctx,
                    &vaapi_suspension,
                    MoonlightEvent::VaapiCapabilitiesLoaded(caps),
                );
            });
        }

        runtime.spawn(run_host_poller(
            runtime.clone(),
            hosts,
            moonlight_bin,
            poller_notify,
            fast_poll_until,
            poller_shutdown,
            suspension,
            performance_mode,
            discovery_cancel,
            immediate_mdns,
            tx,
            egui_ctx,
        ));

        for host in &config.hosts {
            if host.auto_wol_on_boot && host.mac_address.is_some() {
                service.wake_host(host.clone());
            }
        }

        // Only run immediate startup mDNS when no hosts are configured yet; when hosts are saved,
        // `run_host_poller` triggers a one-shot mDNS burst only if a saved host probes offline.
        if immediate_mdns {
            service.start_discovery(discovery::STARTUP_DISCOVERY_DURATION);
        }

        service
    }

    /// Starts a bounded `mDNS` browse strictly for `_nvstream._tcp.local.`, cancelling any prior
    /// discovery task and skipping immediately if a Moonlight stream is active.
    pub fn start_discovery(&mut self, duration: Duration) {
        spawn_discovery_burst(
            &self.runtime,
            &self.discovery_cancel,
            &self.suspension,
            &self.tx,
            &self.egui_ctx,
            duration,
        );
    }

    /// Stops any active `mDNS` host discovery browse cleanly.
    pub fn stop_discovery(&mut self) {
        if let Ok(mut guard) = self.discovery_cancel.lock()
            && let Some(cancel_tx) = guard.take()
        {
            let _ = cancel_tx.send(());
        }
    }

    /// Updates whether Performance Mode is active, adjusting idle host polling intervals.
    pub fn set_performance_mode(&self, enabled: bool) {
        let prev = self.performance_mode.swap(enabled, Ordering::AcqRel);
        if prev != enabled {
            self.poller_notify.notify_one();
        }
    }

    /// Updates the shared host list and Moonlight binary path and triggers an immediate poll.
    pub fn sync_config(&self, config: &AppConfig) {
        if let Ok(mut guard) = self.hosts.write() {
            (*guard).clone_from(&config.hosts);
        }

        let configured_bin = config.effective_moonlight_bin().to_owned();
        let bin_store = Arc::clone(&self.moonlight_bin);
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        self.runtime.spawn(async move {
            let resolved =
                tokio::task::spawn_blocking(move || resolve_moonlight_binary(&configured_bin))
                    .await
                    .unwrap_or_else(|_| "moonlight".to_owned());
            let changed = if let Ok(mut guard) = bin_store.write() {
                if *guard == resolved {
                    false
                } else {
                    (*guard).clone_from(&resolved);
                    true
                }
            } else {
                true
            };
            if changed {
                send_event(
                    &tx,
                    &ctx,
                    &suspension,
                    MoonlightEvent::BinaryResolved(resolved),
                );
            }
        });

        self.request_fast_poll();
    }

    /// Sends a Wake-on-LAN magic packet for `host` asynchronously.
    pub fn wake_host(&self, host: HostConfig) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let notify = Arc::clone(&self.poller_notify);
        let fast_poll = Arc::clone(&self.fast_poll_until);
        let suspension = Arc::clone(&self.suspension);

        self.runtime.spawn(async move {
            let result = match host.mac_address.as_deref() {
                Some(raw_mac) => match MacAddress::parse(raw_mac) {
                    Ok(mac) => send_magic_packet(mac, Some(&host.address))
                        .await
                        .map_err(|err| err.to_string()),
                    Err(err) => Err(err.to_string()),
                },
                None => Err("no MAC address configured for this host".to_owned()),
            };

            let succeeded = result.is_ok();
            send_event(
                &tx,
                &ctx,
                &suspension,
                MoonlightEvent::WolSent {
                    host_id: host.id,
                    host_name: host.name,
                    result,
                },
            );
            if succeeded {
                if let Ok(mut guard) = fast_poll.lock() {
                    *guard = Some(Instant::now() + FAST_POLL_WINDOW);
                }
                notify.notify_one();
            }
        });
    }

    /// Executes `host.shutdown_command` asynchronously (with a 15s timeout) to shut down the
    /// remote streaming host PC.
    pub fn shutdown_host(&self, host: HostConfig) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let notify = Arc::clone(&self.poller_notify);
        let fast_poll = Arc::clone(&self.fast_poll_until);
        let suspension = Arc::clone(&self.suspension);

        self.runtime.spawn(async move {
            let result = match host
                .shutdown_command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(cmd) => run_shutdown_command(cmd).await,
                None => Err("no remote shutdown command configured for this host".to_owned()),
            };

            let succeeded = result.is_ok();
            send_event(
                &tx,
                &ctx,
                &suspension,
                MoonlightEvent::HostShutdownFinished {
                    host_id: host.id,
                    host_name: host.name,
                    result,
                },
            );
            if succeeded {
                if let Ok(mut guard) = fast_poll.lock() {
                    *guard = Some(Instant::now() + FAST_POLL_WINDOW);
                }
                notify.notify_one();
            }
        });
    }

    /// Executes `moonlight quit <address>` asynchronously to end the currently running remote
    /// game or application (e.g. Steam Big Picture) on `host`.
    pub fn quit_host_app(&self, host: HostConfig) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let notify = Arc::clone(&self.poller_notify);
        let fast_poll = Arc::clone(&self.fast_poll_until);
        let suspension = Arc::clone(&self.suspension);
        let binary = self.current_binary();

        self.runtime.spawn(async move {
            let result = quit_app(&binary, &host.address)
                .await
                .map_err(|err| err.to_string());
            let succeeded = result.is_ok();

            if let Some(info) = fetch_serverinfo(&host.address).await {
                send_event(
                    &tx,
                    &ctx,
                    &suspension,
                    MoonlightEvent::HostSessionChanged {
                        host_id: host.id.clone(),
                        current_game_id: info.current_game_id,
                        is_busy: info.is_busy,
                    },
                );
            }

            send_event(
                &tx,
                &ctx,
                &suspension,
                MoonlightEvent::QuitFinished {
                    host_id: host.id,
                    host_name: host.name,
                    result,
                },
            );

            if succeeded {
                if let Ok(mut guard) = fast_poll.lock() {
                    *guard = Some(Instant::now() + FAST_POLL_WINDOW);
                }
                notify.notify_one();
            }
        });
    }

    /// Queries `moonlight list` for `host` asynchronously.
    pub fn refresh_apps(&self, host: HostConfig) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let binary = self.current_binary();

        self.runtime.spawn(async move {
            let apps = list_apps(&binary, &host.address)
                .await
                .map_err(|err| classify_list_apps_error(&err));
            send_event(
                &tx,
                &ctx,
                &suspension,
                MoonlightEvent::AppsLoaded {
                    host_id: host.id,
                    apps,
                },
            );
        });
    }

    /// Starts an asynchronous `moonlight pair` session, cancelling any prior pairing attempt.
    pub fn start_pair(&mut self, host: HostConfig) {
        self.cancel_pair();

        let (cancel_tx, cancel_rx) = oneshot::channel();
        self.pair_cancel = Some(cancel_tx);

        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let binary = self.current_binary();
        let host_id = host.id.clone();

        self.runtime.spawn(async move {
            let pin_tx = tx.clone();
            let pin_ctx = ctx.clone();
            let pin_suspension = Arc::clone(&suspension);
            let pin_host_id = host_id.clone();

            let result = pair_host(
                &binary,
                &host.address,
                move |pin| {
                    send_event(
                        &pin_tx,
                        &pin_ctx,
                        &pin_suspension,
                        MoonlightEvent::PairPin {
                            host_id: pin_host_id.clone(),
                            pin,
                        },
                    );
                },
                cancel_rx,
            )
            .await
            .map_err(|err| err.to_string());

            let paired_ok = result.is_ok();
            let should_discover_mac = paired_ok && host.mac_address.is_none();

            // Report pairing completion immediately so the modal closes and shows "Paired"
            // without waiting on optional /serverinfo / ARP MAC discovery timeouts.
            send_event(
                &tx,
                &ctx,
                &suspension,
                MoonlightEvent::PairFinished {
                    host_id: host_id.clone(),
                    host_name: host.name,
                    result,
                },
            );

            if should_discover_mac && let Some(mac) = discover_host_mac(&host.address).await {
                send_event(
                    &tx,
                    &ctx,
                    &suspension,
                    MoonlightEvent::MacDiscovered {
                        host_id,
                        mac: mac.to_string(),
                    },
                );
            }
        });
    }

    /// Cancels an in-progress `moonlight pair` child process, if any.
    pub fn cancel_pair(&mut self) {
        if let Some(cancel_tx) = self.pair_cancel.take() {
            let _ = cancel_tx.send(());
        }
    }

    /// Atomically syncs global streaming preferences and language to `Moonlight.conf` when no
    /// stream is active.
    pub fn sync_moonlight_conf(
        &self,
        settings: StreamSettings,
        display_mode: Option<(u32, u32, u32)>,
        language: AppLanguage,
    ) {
        if self.suspension.is_active() {
            return;
        }
        let Some(path) = conf::default_moonlight_conf_path() else {
            return;
        };
        self.runtime.spawn(async move {
            let _ = tokio::task::spawn_blocking(move || {
                if let Err(err) =
                    conf::write_moonlight_conf_atomic(&path, &settings, display_mode, language)
                {
                    tracing::warn!("Failed to sync {}: {err}", path.display());
                }
            })
            .await;
        });
    }

    /// Runs the Layer 1 Pre-Stream Flight Check off the UI thread using session-cached VA-API
    /// hardware decode capabilities.
    ///
    /// - When `pending_launch` is `Some(...)`: runs fast local checks only (never slow network
    ///   probes) before launching a stream.
    /// - When `pending_launch` is `None`: runs the full on-demand check including the optional
    ///   short LAN jitter & Wi-Fi power-save probe to `host_target`.
    pub fn run_stream_health_check(
        &self,
        display_hz: Option<f32>,
        settings: StreamSettings,
        display_mode: Option<(u32, u32, u32)>,
        host_target: Option<(String, String)>,
        pending_launch: Option<PendingStreamLaunch>,
    ) {
        if self.suspension.is_active() {
            return;
        }
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let vaapi_cache = Arc::clone(&self.vaapi_caps);
        let (_, _, target_fps) = settings.resolve_video_mode(display_mode);
        let include_lan_probe = pending_launch.is_none();

        self.runtime.spawn(async move {
            let caps = vaapi_cache
                .get_or_init(health::probe_vaapi_capabilities)
                .await;
            let report = health::run_pre_stream_flight_check(
                display_hz,
                target_fps,
                settings.video_codec,
                settings.video_decoder,
                Some(caps),
                include_lan_probe,
                host_target,
            )
            .await;

            send_event(
                &tx,
                &ctx,
                &suspension,
                MoonlightEvent::PreStreamCheckFinished {
                    report,
                    pending_launch,
                },
            );
        });
    }

    /// Launches `moonlight stream` while suspending launcher gamepad input, background pollers,
    /// and UI repaints.
    ///
    /// When `capture_post_stream` is `true`, Moonlight's stdout/stderr are redirected directly via
    /// OS file descriptors to a single overwritten `tmpfs` log file (zero wakeups during streaming)
    /// and parsed strictly *after* Moonlight exits. When `false`, Moonlight's stdio is left
    /// completely untouched and no post-exit parsing occurs.
    #[expect(
        clippy::too_many_arguments,
        reason = "launch passes host, app, stream config, display Hz, lightbar mode, and telemetry toggle explicitly"
    )]
    pub fn launch_stream(
        &self,
        host: HostConfig,
        app_name: String,
        settings: StreamSettings,
        display_mode: Option<(u32, u32, u32)>,
        display_hz: Option<f32>,
        lightbar_mode: ControllerLightbarMode,
        capture_post_stream: bool,
    ) {
        if self.suspension.is_active() {
            return;
        }

        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let binary = self.current_binary();
        let guard = self.suspension.acquire(ctx.clone());
        let (_, _, target_fps) = settings.resolve_video_mode(display_mode);

        self.runtime.spawn(async move {
            let suspension_guard = guard;
            // Ensure the launcher's `gilrs` listener has dropped all `/dev/input/event*` fds
            // before Moonlight's SDL2 opens controllers to prevent evdev/hidraw contention.
            suspension
                .wait_for_gamepad_released(Duration::from_millis(200))
                .await;

            let capture_path = capture_post_stream.then(health::resolve_moonlight_capture_log_path);
            let stream_started_at = SystemTime::now();

            let error = stream_app(
                &binary,
                &host.address,
                &app_name,
                &settings,
                display_mode,
                lightbar_mode,
                capture_path.as_deref(),
            )
            .await
            .err()
            .map(|err| err.to_string());

            // Drop the guard before notifying so `suspension.is_active()` is false on wakeup.
            drop(suspension_guard);

            // Re-probe `/serverinfo` right after exiting Moonlight so tiles switch immediately
            // between `Resume` (app still running on host) and `Stream` (app exited).
            let host_id = host.id.clone();
            if let Some(info) = fetch_serverinfo(&host.address).await {
                send_event(
                    &tx,
                    &ctx,
                    &suspension,
                    MoonlightEvent::HostSessionChanged {
                        host_id: host_id.clone(),
                        current_game_id: info.current_game_id,
                        is_busy: info.is_busy,
                    },
                );
            }

            let app_for_report = app_name.clone();
            send_event(
                &tx,
                &ctx,
                &suspension,
                MoonlightEvent::StreamFinished {
                    host_id,
                    app_name,
                    error,
                },
            );

            // Layer 2: parse captured Moonlight log strictly after Moonlight exits.
            if let Some(log_path) = capture_path {
                let report = health::analyze_post_stream_log(
                    log_path,
                    stream_started_at,
                    host.name,
                    app_for_report,
                    target_fps,
                    display_hz,
                    settings.video_codec,
                )
                .await;
                send_event(
                    &tx,
                    &ctx,
                    &suspension,
                    MoonlightEvent::PostStreamReportReady(report),
                );
            }
        });
    }

    /// Returns a zero-allocation iterator over all currently queued [`MoonlightEvent`]s.
    #[must_use]
    pub fn drain_events(&self) -> mpsc::TryIter<'_, MoonlightEvent> {
        self.rx.try_iter()
    }

    /// Stops background polling and cancels any active pairing or discovery process.
    pub fn stop(&mut self) {
        self.cancel_pair();
        self.stop_discovery();
        self.poller_shutdown.store(true, Ordering::Release);
        self.poller_notify.notify_one();
        self.suspension.wake_async_waiters();
    }

    fn request_fast_poll(&self) {
        if let Ok(mut guard) = self.fast_poll_until.lock() {
            *guard = Some(Instant::now() + FAST_POLL_WINDOW);
        }
        self.poller_notify.notify_one();
    }

    fn current_binary(&self) -> String {
        self.moonlight_bin
            .read()
            .map_or_else(|_| "moonlight".to_owned(), |guard| guard.clone())
    }
}

impl Drop for MoonlightService {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_discovery_burst(
    runtime: &tokio::runtime::Handle,
    discovery_cancel: &Arc<Mutex<Option<oneshot::Sender<()>>>>,
    suspension: &Arc<StreamSuspension>,
    tx: &mpsc::Sender<MoonlightEvent>,
    ctx: &egui::Context,
    duration: Duration,
) {
    if let Ok(mut guard) = discovery_cancel.lock()
        && let Some(prev) = guard.take()
    {
        let _ = prev.send(());
    }
    if suspension.is_active() {
        return;
    }

    let (cancel_tx, cancel_rx) = oneshot::channel();
    if let Ok(mut guard) = discovery_cancel.lock() {
        *guard = Some(cancel_tx);
    }

    let tx = tx.clone();
    let ctx = ctx.clone();
    let suspension = Arc::clone(suspension);

    send_event(
        &tx,
        &ctx,
        &suspension,
        MoonlightEvent::DiscoveryStateChanged(true),
    );

    runtime.spawn(async move {
        let tx_found = tx.clone();
        let ctx_found = ctx.clone();
        let susp_found = Arc::clone(&suspension);
        discovery::run_mdns_browse(duration, Arc::clone(&suspension), cancel_rx, move |host| {
            send_event(
                &tx_found,
                &ctx_found,
                &susp_found,
                MoonlightEvent::HostDiscovered(host),
            );
        })
        .await;

        send_event(
            &tx,
            &ctx,
            &suspension,
            MoonlightEvent::DiscoveryStateChanged(false),
        );
    });
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "background poller coordinates host reachability, /serverinfo session polling, MAC discovery, and app refresh"
)]
async fn run_host_poller(
    runtime: tokio::runtime::Handle,
    hosts: Arc<RwLock<Vec<HostConfig>>>,
    moonlight_bin: Arc<RwLock<String>>,
    notify: Arc<Notify>,
    fast_poll_until: Arc<Mutex<Option<Instant>>>,
    shutdown: Arc<AtomicBool>,
    suspension: Arc<StreamSuspension>,
    performance_mode: Arc<AtomicBool>,
    discovery_cancel: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    mut startup_mdns_done: bool,
    tx: mpsc::Sender<MoonlightEvent>,
    ctx: egui::Context,
) {
    let mut last_status: HashMap<String, bool> = HashMap::new();
    let mut last_session: HashMap<String, (u32, bool)> = HashMap::new();

    while !shutdown.load(Ordering::Acquire) {
        if suspension.is_active() {
            suspension.wait_until_resumed(&shutdown).await;
            continue;
        }

        let snapshot = hosts
            .read()
            .map_or_else(|_| Vec::new(), |guard| guard.clone());

        if !snapshot.is_empty() {
            let mut probes = JoinSet::new();
            for (idx, host) in snapshot.iter().enumerate() {
                let address = host.address.clone();
                probes.spawn(async move {
                    let (online, server_info) =
                        probe_host_serverinfo(&address, DEFAULT_PROBE_TIMEOUT).await;
                    (idx, online, server_info)
                });
            }

            let mut results: Vec<(bool, Option<crate::moonlight::wol::ServerInfoSnapshot>)> =
                vec![(false, None); snapshot.len()];
            while let Some(res) = probes.join_next().await {
                if let Ok((idx, online, info)) = res {
                    results[idx] = (online, info);
                }
            }

            let any_offline = results.iter().any(|(online, _)| !*online);
            if should_trigger_post_probe_mdns(startup_mdns_done, any_offline) {
                startup_mdns_done = true;
                spawn_discovery_burst(
                    &runtime,
                    &discovery_cancel,
                    &suspension,
                    &tx,
                    &ctx,
                    discovery::STARTUP_DISCOVERY_DURATION,
                );
            } else {
                startup_mdns_done = true;
            }

            for (host, (online, server_info)) in snapshot.iter().zip(results) {
                if shutdown.load(Ordering::Acquire) || suspension.is_active() {
                    break;
                }

                let previous = last_status.insert(host.id.clone(), online);

                // Emit session status changes (`Resume` vs `Stream`) without waking UI unnecessarily.
                let session_key = if online {
                    server_info
                        .as_ref()
                        .map_or((0, false), |i| (i.current_game_id, i.is_busy))
                } else {
                    (0, false)
                };
                if last_session.insert(host.id.clone(), session_key) != Some(session_key) {
                    send_event(
                        &tx,
                        &ctx,
                        &suspension,
                        MoonlightEvent::HostSessionChanged {
                            host_id: host.id.clone(),
                            current_game_id: session_key.0,
                            is_busy: session_key.1,
                        },
                    );
                }

                if online
                    && host.unique_id.is_none()
                    && let Some(unique_id) = server_info.as_ref().and_then(|i| i.unique_id.clone())
                {
                    send_event(
                        &tx,
                        &ctx,
                        &suspension,
                        MoonlightEvent::UniqueIdDiscovered {
                            host_id: host.id.clone(),
                            unique_id,
                        },
                    );
                }

                // Only wake the UI when a host's status actually changes.
                if previous != Some(online) {
                    send_event(
                        &tx,
                        &ctx,
                        &suspension,
                        MoonlightEvent::HostStatusChanged {
                            host_id: host.id.clone(),
                            online,
                        },
                    );

                    if online {
                        let discovered_mac = match server_info.as_ref().and_then(|i| i.mac) {
                            Some(mac) => Some(mac),
                            None if host.mac_address.is_none() => {
                                discover_host_mac_arp_only(&host.address).await
                            }
                            None => None,
                        };
                        if host.mac_address.is_none()
                            && let Some(mac) = discovered_mac
                        {
                            send_event(
                                &tx,
                                &ctx,
                                &suspension,
                                MoonlightEvent::MacDiscovered {
                                    host_id: host.id.clone(),
                                    mac: mac.to_string(),
                                },
                            );
                        }

                        if suspension.is_active() {
                            break;
                        }

                        let binary = moonlight_bin
                            .read()
                            .map_or_else(|_| "moonlight".to_owned(), |guard| guard.clone());
                        let apps = list_apps(&binary, &host.address)
                            .await
                            .map_err(|err| classify_list_apps_error(&err));
                        send_event(
                            &tx,
                            &ctx,
                            &suspension,
                            MoonlightEvent::AppsLoaded {
                                host_id: host.id.clone(),
                                apps,
                            },
                        );
                    }
                }
            }
        }

        // Remove stale entries for deleted hosts.
        last_status.retain(|id, _| snapshot.iter().any(|h| h.id == *id));
        last_session.retain(|id, _| snapshot.iter().any(|h| h.id == *id));

        if shutdown.load(Ordering::Acquire) {
            break;
        }
        if suspension.is_active() {
            continue;
        }

        let interval =
            current_poll_interval(&fast_poll_until, performance_mode.load(Ordering::Acquire));
        tokio::select! {
            () = tokio::time::sleep(interval) => {}
            () = notify.notified() => {}
            () = suspension.wait_for_change() => {}
        }
    }
}

fn current_poll_interval(
    fast_poll_until: &Mutex<Option<Instant>>,
    performance_mode: bool,
) -> Duration {
    let now = Instant::now();
    if let Ok(mut guard) = fast_poll_until.lock()
        && let Some(deadline) = *guard
    {
        if now < deadline {
            return FAST_HOST_POLL_INTERVAL;
        }
        *guard = None;
    }
    idle_host_poll_interval(performance_mode)
}

async fn run_shutdown_command(command: &str) -> Result<(), String> {
    #[cfg(unix)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/C").arg(command);
        c
    };
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    cmd.kill_on_drop(true);

    let output = tokio::time::timeout(Duration::from_secs(15), cmd.output())
        .await
        .map_err(|_| "shutdown command timed out after 15s".to_owned())?
        .map_err(|err| format!("failed to run shutdown command: {err}"))?;

    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let detail = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        format!("exit status {}", output.status)
    };
    Err(detail)
}

fn send_event(
    tx: &mpsc::Sender<MoonlightEvent>,
    ctx: &egui::Context,
    suspension: &StreamSuspension,
    event: MoonlightEvent,
) {
    if tx.send(event).is_ok() && !suspension.is_active() {
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn performance_mode_lengthens_idle_host_poll_interval() {
        assert!(idle_host_poll_interval(true) > idle_host_poll_interval(false));
    }

    #[test]
    fn conditional_startup_mdns_triggers_only_when_empty_or_saved_host_offline() {
        assert!(should_start_mdns_immediately(0));
        assert!(!should_start_mdns_immediately(1));
        assert!(!should_start_mdns_immediately(3));

        assert!(should_trigger_post_probe_mdns(false, true));
        assert!(!should_trigger_post_probe_mdns(false, false));
        assert!(!should_trigger_post_probe_mdns(true, true));
    }

    #[tokio::test]
    async fn run_shutdown_command_reports_success_and_failure() {
        #[cfg(windows)]
        let ok_cmd = "exit /b 0";
        #[cfg(unix)]
        let ok_cmd = "true";
        assert_eq!(run_shutdown_command(ok_cmd).await, Ok(()));

        #[cfg(windows)]
        let err_cmd = "echo boom 1>&2 & exit /b 1";
        #[cfg(unix)]
        let err_cmd = "echo boom >&2; exit 1";
        let err = run_shutdown_command(err_cmd).await.unwrap_err();
        assert!(err.contains("boom"), "unexpected error: {err}");
    }

    #[tokio::test]
    async fn stream_suspension_waits_for_gamepad_release_handshake() {
        let suspension = StreamSuspension::new();
        assert!(suspension.is_gamepad_released());

        suspension.set_gamepad_released(false);
        assert!(!suspension.is_gamepad_released());

        let releaser = Arc::clone(&suspension);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            releaser.set_gamepad_released(true);
        });

        suspension
            .wait_for_gamepad_released(Duration::from_millis(250))
            .await;
        assert!(suspension.is_gamepad_released());
    }
}
