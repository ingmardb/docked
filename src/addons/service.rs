//! Async `tokio` background service for installing, updating, uninstalling, and launching addons.

use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use eframe::egui;

use crate::addons::{
    InstalledAddon, install_from_github, launch_addon, scan_installed_addons, uninstall_addon,
    update_addon,
};
use crate::moonlight::service::StreamSuspension;

/// Events emitted asynchronously from [`AddonService`] back to the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddonEvent {
    /// Initial or refreshed list of installed addons from disk.
    CatalogLoaded(Vec<InstalledAddon>),
    /// Live progress line during addon clone/install/update.
    Progress(String),
    /// GitHub addon installation completed.
    InstallFinished(Result<InstalledAddon, String>),
    /// Addon update completed.
    UpdateFinished {
        /// Updated addon ID.
        addon_id: String,
        /// Display name of the addon.
        name: String,
        /// Updated metadata or error description.
        result: Result<InstalledAddon, String>,
    },
    /// Addon uninstall completed.
    UninstallFinished {
        /// Uninstalled addon ID.
        addon_id: String,
        /// Display name of the addon.
        name: String,
        /// `Ok(())` on success or an error description.
        result: Result<(), String>,
    },
    /// Addon child process exited.
    LaunchFinished {
        /// Display name of the launched addon.
        name: String,
        /// Optional error message if the addon exited with a non-zero status.
        error: Option<String>,
    },
}

/// Coordinates background `tokio` tasks for GitHub addons and reuses [`StreamSuspension`]
/// while an addon process is running.
pub struct AddonService {
    runtime: tokio::runtime::Handle,
    egui_ctx: egui::Context,
    tx: mpsc::Sender<AddonEvent>,
    rx: mpsc::Receiver<AddonEvent>,
    addons_dir: Option<PathBuf>,
    suspension: Arc<StreamSuspension>,
}

impl AddonService {
    /// Starts the addon service and scans `addons_dir` asynchronously off the UI thread.
    #[must_use]
    pub fn start(
        runtime: &tokio::runtime::Handle,
        egui_ctx: egui::Context,
        addons_dir: Option<PathBuf>,
        suspension: Arc<StreamSuspension>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();

        if let Some(dir) = addons_dir.clone() {
            let scan_tx = tx.clone();
            let scan_ctx = egui_ctx.clone();
            let scan_suspension = Arc::clone(&suspension);
            runtime.spawn(async move {
                let scanned = tokio::task::spawn_blocking(move || {
                    scan_installed_addons(&dir).unwrap_or_else(|err| {
                        tracing::warn!("Failed to scan addons directory {}: {err}", dir.display());
                        Vec::new()
                    })
                })
                .await
                .unwrap_or_default();

                send_event(
                    &scan_tx,
                    &scan_ctx,
                    &scan_suspension,
                    AddonEvent::CatalogLoaded(scanned),
                );
            });
        }

        Self {
            runtime: runtime.clone(),
            egui_ctx,
            tx,
            rx,
            addons_dir,
            suspension,
        }
    }

    /// Installs an addon from a GitHub repository URL or `owner/repo` shorthand asynchronously.
    pub fn install_from_github(&self, raw_url: String) {
        let Some(addons_dir) = self.addons_dir.clone() else {
            send_event(
                &self.tx,
                &self.egui_ctx,
                &self.suspension,
                AddonEvent::InstallFinished(Err(
                    "could not determine local addons directory".to_owned()
                )),
            );
            return;
        };

        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);

        self.runtime.spawn(async move {
            let progress_tx = tx.clone();
            let progress_ctx = ctx.clone();
            let progress_suspension = Arc::clone(&suspension);

            let result = install_from_github(&addons_dir, &raw_url, move |msg| {
                send_event(
                    &progress_tx,
                    &progress_ctx,
                    &progress_suspension,
                    AddonEvent::Progress(msg),
                );
            })
            .await
            .map_err(|err| err.to_string());

            send_event(&tx, &ctx, &suspension, AddonEvent::InstallFinished(result));
        });
    }

    /// Updates an installed addon via `git pull --ff-only` asynchronously.
    pub fn update_addon(&self, addon: InstalledAddon) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let addon_id = addon.manifest.id.clone();
        let name = addon.manifest.name.clone();

        self.runtime.spawn(async move {
            let progress_tx = tx.clone();
            let progress_ctx = ctx.clone();
            let progress_suspension = Arc::clone(&suspension);

            let result = update_addon(&addon, move |msg| {
                send_event(
                    &progress_tx,
                    &progress_ctx,
                    &progress_suspension,
                    AddonEvent::Progress(msg),
                );
            })
            .await
            .map_err(|err| err.to_string());

            send_event(
                &tx,
                &ctx,
                &suspension,
                AddonEvent::UpdateFinished {
                    addon_id,
                    name,
                    result,
                },
            );
        });
    }

    /// Runs `uninstall_cmd` (if present) and removes the addon directory asynchronously.
    pub fn uninstall_addon(&self, addon: InstalledAddon) {
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let addon_id = addon.manifest.id.clone();
        let name = addon.manifest.name.clone();

        self.runtime.spawn(async move {
            let result = uninstall_addon(&addon).await.map_err(|err| err.to_string());
            send_event(
                &tx,
                &ctx,
                &suspension,
                AddonEvent::UninstallFinished {
                    addon_id,
                    name,
                    result,
                },
            );
        });
    }

    /// Launches an installed addon while suspending launcher gamepad input, background pollers,
    /// and UI repaints via [`StreamSuspension`].
    pub fn launch_addon(&self, addon: InstalledAddon) {
        if self.suspension.is_active() {
            return;
        }

        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let suspension = Arc::clone(&self.suspension);
        let name = addon.manifest.name.clone();
        let guard = self.suspension.acquire(ctx.clone());

        self.runtime.spawn(async move {
            let suspension_guard = guard;
            let error = launch_addon(&addon).await.err().map(|err| err.to_string());

            // Resume gamepad input, pollers, and UI repaints before notifying completion.
            drop(suspension_guard);

            send_event(
                &tx,
                &ctx,
                &suspension,
                AddonEvent::LaunchFinished { name, error },
            );
        });
    }

    /// Returns a zero-allocation iterator over all currently queued [`AddonEvent`]s.
    #[must_use]
    pub fn drain_events(&self) -> mpsc::TryIter<'_, AddonEvent> {
        self.rx.try_iter()
    }
}

fn send_event(
    tx: &mpsc::Sender<AddonEvent>,
    ctx: &egui::Context,
    suspension: &StreamSuspension,
    event: AddonEvent,
) {
    if tx.send(event).is_ok() && !suspension.is_active() {
        ctx.request_repaint();
    }
}
