//! Binary entrypoint for the minimalist Linux game-streaming launcher.

#![forbid(unsafe_code)]

use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result, anyhow};
use eframe::egui;
use tracing::level_filters::LevelFilter;

use docked::config::AppConfig;
use docked::ui::LauncherApp;

/// Single-threaded Tokio runtime hosted on one dedicated background OS thread.
struct BackgroundRuntime {
    handle: tokio::runtime::Handle,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl BackgroundRuntime {
    fn start() -> Result<Self> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<tokio::runtime::Handle>>(1);
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

        let thread = thread::Builder::new()
            .name("tokio-runtime".to_owned())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .context("failed to build single-threaded tokio runtime");

                match runtime {
                    Ok(rt) => {
                        let _ = ready_tx.send(Ok(rt.handle().clone()));
                        rt.block_on(async {
                            let _ = shutdown_rx.await;
                        });
                    }
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                    }
                }
            })
            .context("failed to spawn tokio runtime thread")?;

        let handle = ready_rx
            .recv()
            .context("tokio runtime thread exited before initialization")??;

        Ok(Self {
            handle,
            shutdown_tx: Some(shutdown_tx),
            thread: Some(thread),
        })
    }

    fn handle(&self) -> tokio::runtime::Handle {
        self.handle.clone()
    }
}

impl Drop for BackgroundRuntime {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn main() -> Result<()> {
    init_tracing();

    let runtime = BackgroundRuntime::start()?;
    let runtime_handle = runtime.handle();
    let config_path = AppConfig::default_config_path()
        .inspect_err(|err| tracing::warn!("Could not resolve config directory: {err}"))
        .ok();

    let config = match config_path.as_deref() {
        Some(path) => {
            AppConfig::migrate_legacy_config_if_needed(path);
            AppConfig::load_from_path(path).unwrap_or_else(|err| {
                tracing::warn!(
                    "Failed to load config from {}, using defaults: {err}",
                    path.display()
                );
                AppConfig::default()
            })
        }
        None => AppConfig::default(),
    };

    let native_options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default()
            .with_title("Docked")
            .with_inner_size([1280.0, 720.0])
            .with_min_inner_size([800.0, 480.0]),
        ..eframe::NativeOptions::default()
    };

    eframe::run_native(
        "Docked",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(LauncherApp::new(
                cc,
                config,
                config_path,
                &runtime_handle,
            )))
        }),
    )
    .map_err(|err| anyhow!("eframe exited with error: {err}"))?;

    if docked::ui::take_restart_requested() {
        relaunch_after_update();
    }

    Ok(())
}

fn relaunch_after_update() {
    #[cfg(target_os = "linux")]
    {
        // Under `cage@tty1.service`, exiting with a non-zero restart code skips
        // `ExecStopPost` getty activation and lets `Restart=on-failure` relaunch the new binary.
        if std::env::var_os("INVOCATION_ID").is_some() {
            std::process::exit(docked::system::updater::RESTART_EXIT_CODE);
        }

        let target = std::path::Path::new("/usr/local/bin/docked");
        let exe = if target.is_file() {
            target.to_path_buf()
        } else if let Ok(current) = std::env::current_exe() {
            current
        } else {
            return;
        };
        if let Err(err) = std::process::Command::new(&exe).spawn() {
            tracing::error!("Failed to relaunch {}: {err}", exe.display());
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        if let Ok(current) = std::env::current_exe() {
            let _ = std::process::Command::new(current).spawn();
        }
    }
}

fn init_tracing() {
    let max_level = parse_rust_log_level();
    let _ = tracing_subscriber::fmt()
        .with_max_level(max_level)
        .with_target(false)
        .try_init();
}

fn parse_rust_log_level() -> LevelFilter {
    let Ok(raw) = std::env::var("RUST_LOG") else {
        return LevelFilter::INFO;
    };

    // Accept simple levels ("warn", "debug") or target directives ("docked=debug").
    let candidate = raw
        .split(',')
        .find_map(|part| {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                return None;
            }
            Some(trimmed.rsplit_once('=').map_or(trimmed, |(_, lvl)| lvl))
        })
        .unwrap_or("info");

    match candidate.to_ascii_lowercase().as_str() {
        "off" => LevelFilter::OFF,
        "error" => LevelFilter::ERROR,
        "warn" => LevelFilter::WARN,
        "debug" => LevelFilter::DEBUG,
        "trace" => LevelFilter::TRACE,
        _ => LevelFilter::INFO,
    }
}
