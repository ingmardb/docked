//! Background HDMI-CEC TV remote listener supporting both `cec-client` (`cec-utils`) and
//! `cec-ctl` (`v4l-utils`) on Linux, with runtime enable/disable toggling and zero `unsafe` code.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use eframe::egui;
use tokio::sync::watch;

use crate::config::KeyboardKey;
use crate::input::NavAction;
use crate::moonlight::service::StreamSuspension;

/// Events emitted by [`CecService`] from a connected TV remote over HDMI-CEC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CecEvent {
    /// Navigation command mapped from a TV remote button (D-pad, OK, Back, Menu, Color keys).
    Nav(NavAction),
    /// Numeric digit (`'0'`..=`'9'`) pressed on the TV remote (typed directly into OSK).
    Digit(char),
    /// Volume or mute key forwarded over HDMI-CEC.
    MediaKey(KeyboardKey),
    /// Human-readable adapter/service status shown in `Settings -> Controllers & Bluetooth`.
    StatusChanged(String),
}

/// Manages the asynchronous HDMI-CEC listener task with instant runtime enable/disable control.
pub struct CecService {
    rx: mpsc::Receiver<CecEvent>,
    enabled_tx: watch::Sender<bool>,
    shutdown: Arc<AtomicBool>,
}

impl CecService {
    /// Spawns the background HDMI-CEC listener on `runtime`.
    #[must_use]
    pub fn start(
        runtime: &tokio::runtime::Handle,
        egui_ctx: &egui::Context,
        suspension: Arc<StreamSuspension>,
        initially_enabled: bool,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let (enabled_tx, enabled_rx) = watch::channel(initially_enabled);
        let shutdown = Arc::new(AtomicBool::new(false));

        #[cfg(target_os = "linux")]
        {
            let stop_flag = Arc::clone(&shutdown);
            runtime.spawn(run_linux_cec_manager(
                enabled_rx,
                stop_flag,
                suspension,
                tx,
                egui_ctx.clone(),
            ));
        }

        #[cfg(not(target_os = "linux"))]
        {
            let _ = (runtime, enabled_rx, suspension);
            let status = if initially_enabled {
                "Linux only (unavailable on desktop)"
            } else {
                "Disabled"
            };
            let _ = tx.send(CecEvent::StatusChanged(status.to_owned()));
            egui_ctx.request_repaint();
        }

        Self {
            rx,
            enabled_tx,
            shutdown,
        }
    }

    /// Enables or disables HDMI-CEC listening at runtime (starts/stops the backend immediately).
    pub fn set_enabled(&self, enabled: bool) {
        let _ = self.enabled_tx.send(enabled);
    }

    /// Drains all queued [`CecEvent`]s without blocking.
    #[must_use]
    pub fn drain_events(&self) -> mpsc::TryIter<'_, CecEvent> {
        self.rx.try_iter()
    }

    /// Signals the background CEC task to stop and terminate any child monitor process.
    pub fn stop(&self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = self.enabled_tx.send(false);
    }
}

impl Drop for CecService {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Maps a standard HDMI-CEC 1.4/2.0 `User Control Pressed` UI command opcode (`0x00..=0x76`)
/// into a launcher [`CecEvent`].
#[must_use]
pub const fn map_cec_ui_opcode(opcode: u8) -> Option<CecEvent> {
    match opcode {
        // Select / Enter / Play
        0x00 | 0x2B | 0x44 => Some(CecEvent::Nav(NavAction::Confirm)),
        // Directional pad
        0x01 => Some(CecEvent::Nav(NavAction::Up)),
        0x02 => Some(CecEvent::Nav(NavAction::Down)),
        0x03 => Some(CecEvent::Nav(NavAction::Left)),
        0x04 => Some(CecEvent::Nav(NavAction::Right)),
        // Root Menu / Setup Menu / Yellow key -> Settings
        0x09 | 0x0A | 0x74 => Some(CecEvent::Nav(NavAction::Menu)),
        // Contents Menu / Favorite Menu / Green key -> Addons
        0x0B | 0x0C | 0x73 => Some(CecEvent::Nav(NavAction::ToggleAddons)),
        // Exit / Back / Stop / Red key -> Back
        0x0D | 0x45 | 0x72 => Some(CecEvent::Nav(NavAction::Back)),
        // Number keys 0..9 (great for entering host IPs in OSK)
        0x20..=0x29 => Some(CecEvent::Digit((b'0' + (opcode - 0x20)) as char)),
        // Clear / Display Info / Blue key -> Tile Settings or OSK Backspace
        0x2C | 0x35 | 0x71 => Some(CecEvent::Nav(NavAction::Backspace)),
        // Channel Up / Forward -> Next category
        0x30 | 0x4B => Some(CecEvent::Nav(NavAction::RightShoulder)),
        // Channel Down / Backward -> Previous category
        0x31 | 0x4C => Some(CecEvent::Nav(NavAction::LeftShoulder)),
        // Volume / Mute forwarded over CEC
        0x41 => Some(CecEvent::MediaKey(KeyboardKey::VolumeUp)),
        0x42 => Some(CecEvent::MediaKey(KeyboardKey::VolumeDown)),
        0x43 => Some(CecEvent::MediaKey(KeyboardKey::VolumeMute)),
        _ => None,
    }
}

/// Parses a single stdout line from `cec-client` (either `TRAFFIC: ... >> XX:44:YY` or
/// `DEBUG: ... key pressed: <name> (<hex>)`) into a [`CecEvent`].
#[must_use]
pub fn parse_cec_client_line(line: &str) -> Option<CecEvent> {
    // 1. Raw incoming CEC traffic frame (`-d 8`): `TRAFFIC: [  1234] >> 04:44:01`
    //    `>>` guarantees incoming traffic; opcode `44` is User Control Pressed.
    if let Some((_, after_arrow)) = line.split_once(">>") {
        let frame = after_arrow.split_whitespace().next()?;
        let mut parts = frame.split(':');
        let _header = parts.next()?;
        let opcode = parts.next()?;
        let operand = parts.next()?;
        if opcode.eq_ignore_ascii_case("44")
            && let Ok(ui_cmd) = u8::from_str_radix(operand.trim(), 16)
        {
            return map_cec_ui_opcode(ui_cmd);
        }
        return None;
    }

    // 2. Fallback debug line: `DEBUG: [  1234] key pressed: F1 (blue) (71)`
    let lower = line.to_ascii_lowercase();
    if let Some(pos) = lower.find("key pressed:") {
        let rest = &line[pos + "key pressed:".len()..];
        let open = rest.rfind('(')?;
        let close = rest[open + 1..].find(')')? + open + 1;
        let hex = rest[open + 1..close].trim().trim_start_matches("0x");
        if let Ok(ui_cmd) = u8::from_str_radix(hex, 16) {
            return map_cec_ui_opcode(ui_cmd);
        }
    }

    None
}

/// Parses a stdout line from `v4l-utils` `cec-ctl --monitor` (e.g. `ui-cmd: up (0x01)`) into a
/// [`CecEvent`].
#[must_use]
pub fn parse_cec_ctl_monitor_line(line: &str) -> Option<CecEvent> {
    let lower = line.to_ascii_lowercase();
    let pos = lower.find("ui-cmd:")?;
    let rest = &line[pos + "ui-cmd:".len()..];
    let hex_start = rest.find("0x").or_else(|| rest.find("0X"))? + 2;
    let hex_slice = &rest[hex_start..];
    let hex_end = hex_slice
        .find(|ch: char| !ch.is_ascii_hexdigit())
        .unwrap_or(hex_slice.len());
    if hex_end == 0 {
        return None;
    }
    let ui_cmd = u8::from_str_radix(&hex_slice[..hex_end], 16).ok()?;
    map_cec_ui_opcode(ui_cmd)
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CecBackend {
    CecClient,
    CecCtl,
}

#[cfg(target_os = "linux")]
async fn run_linux_cec_manager(
    mut enabled_rx: watch::Receiver<bool>,
    shutdown: Arc<AtomicBool>,
    suspension: Arc<StreamSuspension>,
    tx: mpsc::Sender<CecEvent>,
    ctx: egui::Context,
) {
    use std::time::Duration;

    const RETRY_BACKOFF: Duration = Duration::from_secs(30);

    while !shutdown.load(Ordering::Acquire) {
        let enabled = *enabled_rx.borrow();
        if !enabled {
            emit_cec_event(&tx, &ctx, CecEvent::StatusChanged("Disabled".to_owned()));
            if enabled_rx.changed().await.is_err() {
                break;
            }
            continue;
        }

        let Some(backend) = detect_linux_cec_backend().await else {
            let status = if has_cec_device_node().await {
                "Install cec-utils or v4l-utils"
            } else {
                "No CEC adapter detected"
            };
            emit_cec_event(&tx, &ctx, CecEvent::StatusChanged(status.to_owned()));
            tokio::select! {
                _ = tokio::time::sleep(RETRY_BACKOFF) => {}
                res = enabled_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                }
            }
            continue;
        };

        let run_result = match backend {
            CecBackend::CecClient => {
                run_cec_client(&mut enabled_rx, &shutdown, &suspension, &tx, &ctx).await
            }
            CecBackend::CecCtl => {
                run_cec_ctl(&mut enabled_rx, &shutdown, &suspension, &tx, &ctx).await
            }
        };

        if shutdown.load(Ordering::Acquire) || !*enabled_rx.borrow() {
            continue;
        }

        if let Err(reason) = run_result {
            tracing::debug!("HDMI-CEC backend exited: {reason}");
            emit_cec_event(&tx, &ctx, CecEvent::StatusChanged(reason));
        }

        tokio::select! {
            _ = tokio::time::sleep(RETRY_BACKOFF) => {}
            res = enabled_rx.changed() => {
                if res.is_err() {
                    break;
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
async fn detect_linux_cec_backend() -> Option<CecBackend> {
    let has_cec_node = has_cec_device_node().await;
    let has_cec_client = command_exists("cec-client");
    let has_cec_ctl = command_exists("cec-ctl");

    if has_cec_client && (has_cec_node || has_usb_cec_tty().await) {
        return Some(CecBackend::CecClient);
    }
    if has_cec_ctl && has_cec_node {
        return Some(CecBackend::CecCtl);
    }
    if has_cec_client {
        return Some(CecBackend::CecClient);
    }
    None
}

#[cfg(target_os = "linux")]
async fn has_cec_device_node() -> bool {
    let Ok(mut entries) = tokio::fs::read_dir("/dev").await else {
        return false;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("cec"))
        {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
async fn has_usb_cec_tty() -> bool {
    let Ok(mut entries) = tokio::fs::read_dir("/dev").await else {
        return false;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("ttyACM"))
        {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn command_exists(program: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(program).is_file())
}

#[cfg(target_os = "linux")]
async fn run_cec_client(
    enabled_rx: &mut watch::Receiver<bool>,
    shutdown: &AtomicBool,
    suspension: &StreamSuspension,
    tx: &mpsc::Sender<CecEvent>,
    ctx: &egui::Context,
) -> Result<(), String> {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::process::Command;

    let mut child = Command::new("cec-client")
        .args(["-d", "8", "-t", "p", "-o", "Docked"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| format!("cec-client unavailable: {err}"))?;

    // Keep stdin open so cec-client does not exit immediately on EOF.
    let _stdin_guard = child.stdin.take();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "cec-client stdout pipe unavailable".to_owned())?;
    let mut lines = BufReader::new(stdout).lines();

    emit_cec_event(
        tx,
        ctx,
        CecEvent::StatusChanged("Active (cec-client)".to_owned()),
    );

    let mut saw_no_adapter = false;
    loop {
        if shutdown.load(Ordering::Acquire) || !*enabled_rx.borrow() {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Ok(());
        }

        tokio::select! {
            changed = enabled_rx.changed() => {
                if changed.is_err() || !*enabled_rx.borrow() {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Ok(());
                }
            }
            line_res = lines.next_line() => {
                match line_res {
                    Ok(Some(line)) => {
                        let lower = line.to_ascii_lowercase();
                        if lower.contains("unable to open")
                            || lower.contains("no adapters found")
                            || lower.contains("autodetect failed")
                        {
                            saw_no_adapter = true;
                        }
                        if let Some(ev) = parse_cec_client_line(&line) {
                            forward_cec_input(ev, suspension, tx, ctx);
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
        }
    }

    let _ = child.wait().await;
    if saw_no_adapter {
        Err("No CEC adapter detected".to_owned())
    } else {
        Err("CEC adapter disconnected".to_owned())
    }
}

#[cfg(target_os = "linux")]
async fn run_cec_ctl(
    enabled_rx: &mut watch::Receiver<bool>,
    shutdown: &AtomicBool,
    suspension: &StreamSuspension,
    tx: &mpsc::Sender<CecEvent>,
    ctx: &egui::Context,
) -> Result<(), String> {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::process::Command;

    // Configure `/dev/cec0` as a Playback Device so the TV routes remote presses to us.
    let setup = Command::new("cec-ctl")
        .args(["--playback", "-o", "Docked"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|err| format!("cec-ctl unavailable: {err}"))?;
    if !setup.success() {
        return Err("No CEC adapter detected".to_owned());
    }

    let mut child = Command::new("cec-ctl")
        .args(["--monitor"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| format!("cec-ctl monitor failed: {err}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "cec-ctl stdout pipe unavailable".to_owned())?;
    let mut lines = BufReader::new(stdout).lines();

    emit_cec_event(
        tx,
        ctx,
        CecEvent::StatusChanged("Active (cec-ctl)".to_owned()),
    );

    loop {
        if shutdown.load(Ordering::Acquire) || !*enabled_rx.borrow() {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Ok(());
        }

        tokio::select! {
            changed = enabled_rx.changed() => {
                if changed.is_err() || !*enabled_rx.borrow() {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Ok(());
                }
            }
            line_res = lines.next_line() => {
                match line_res {
                    Ok(Some(line)) => {
                        if let Some(ev) = parse_cec_ctl_monitor_line(&line) {
                            forward_cec_input(ev, suspension, tx, ctx);
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
        }
    }

    let _ = child.wait().await;
    Err("CEC monitor stopped".to_owned())
}

#[cfg(target_os = "linux")]
fn forward_cec_input(
    ev: CecEvent,
    suspension: &StreamSuspension,
    tx: &mpsc::Sender<CecEvent>,
    ctx: &egui::Context,
) {
    // While streaming, keep the CEC registration alive (so the TV never drops the HDMI source)
    // and only forward volume/mute keys, discarding navigation presses aimed at the hidden UI.
    if suspension.is_active() && !matches!(ev, CecEvent::MediaKey(_)) {
        return;
    }
    emit_cec_event(tx, ctx, ev);
}

#[cfg(target_os = "linux")]
fn emit_cec_event(tx: &mpsc::Sender<CecEvent>, ctx: &egui::Context, event: CecEvent) {
    if tx.send(event).is_ok() {
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cec_client_traffic_lines_maps_navigation_digits_and_media() {
        assert_eq!(
            parse_cec_client_line("TRAFFIC: [  12345] >> 04:44:00"),
            Some(CecEvent::Nav(NavAction::Confirm))
        );
        assert_eq!(
            parse_cec_client_line("TRAFFIC: [  12346] >> 04:44:01"),
            Some(CecEvent::Nav(NavAction::Up))
        );
        assert_eq!(
            parse_cec_client_line("TRAFFIC: [  12347] >> 04:44:0d"),
            Some(CecEvent::Nav(NavAction::Back))
        );
        assert_eq!(
            parse_cec_client_line("TRAFFIC: [  12348] >> 04:44:09"),
            Some(CecEvent::Nav(NavAction::Menu))
        );
        assert_eq!(
            parse_cec_client_line("TRAFFIC: [  12349] >> 04:44:25"),
            Some(CecEvent::Digit('5'))
        );
        assert_eq!(
            parse_cec_client_line("TRAFFIC: [  12350] >> 04:44:41"),
            Some(CecEvent::MediaKey(KeyboardKey::VolumeUp))
        );
        // Outgoing frames (`<<`) and key releases (`45`) must be ignored.
        assert_eq!(
            parse_cec_client_line("TRAFFIC: [  12351] << 40:44:01"),
            None
        );
        assert_eq!(parse_cec_client_line("TRAFFIC: [  12352] >> 04:45"), None);
    }

    #[test]
    fn parse_cec_client_debug_lines_handles_nested_parentheses() {
        assert_eq!(
            parse_cec_client_line("DEBUG: [  2234] key pressed: F1 (blue) (71)"),
            Some(CecEvent::Nav(NavAction::Backspace))
        );
        assert_eq!(
            parse_cec_client_line("DEBUG: [  2235] key pressed: select (0)"),
            Some(CecEvent::Nav(NavAction::Confirm))
        );
        assert_eq!(
            parse_cec_client_line("DEBUG: [  2236] key released: select (0)"),
            None
        );
    }

    #[test]
    fn parse_cec_ctl_monitor_lines_maps_ui_cmd_opcodes() {
        assert_eq!(
            parse_cec_ctl_monitor_line("\tui-cmd: up (0x01)"),
            Some(CecEvent::Nav(NavAction::Up))
        );
        assert_eq!(
            parse_cec_ctl_monitor_line("USER_CONTROL_PRESSED (0x44): ui-cmd: exit (0x0d)"),
            Some(CecEvent::Nav(NavAction::Back))
        );
        assert_eq!(
            parse_cec_ctl_monitor_line("\tui-cmd: f3 (green) (0x73)"),
            Some(CecEvent::Nav(NavAction::ToggleAddons))
        );
        assert_eq!(
            parse_cec_ctl_monitor_line(
                "Received from TV to Playback Device 1: USER_CONTROL_RELEASED"
            ),
            None
        );
    }
}
