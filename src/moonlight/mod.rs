//! Async `moonlight-qt` CLI wrapper, argument builders, output parsers, and background service.

use std::collections::{HashSet, VecDeque};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::oneshot;

const MAX_CAPTURED_STDERR_BYTES: usize = 4096;

use crate::config::{ControllerLightbarMode, DEFAULT_MOONLIGHT_BIN, StreamSettings};
use crate::error::MoonlightError;

pub mod conf;
pub mod discovery;
pub mod health;
pub mod service;
pub mod wol;

/// Resolves the Moonlight CLI executable path.
///
/// If `configured` is a custom path (not empty and not the bare default `"moonlight"`), it is
/// returned as-is. Otherwise, searches `PATH` and platform-standard Moonlight installation
/// directories (such as `Program Files\Moonlight Game Streaming\Moonlight.exe` on Windows or
/// `/usr/bin/moonlight-qt` on Linux), falling back to `"moonlight"`.
#[must_use]
pub fn resolve_moonlight_binary(configured: &str) -> String {
    let trimmed = configured.trim();
    if !trimmed.is_empty() && trimmed != DEFAULT_MOONLIGHT_BIN {
        return trimmed.to_owned();
    }

    if let Some(found) = find_on_path() {
        return found.to_string_lossy().into_owned();
    }

    for candidate in platform_install_candidates() {
        if candidate.is_file() {
            return candidate.to_string_lossy().into_owned();
        }
    }

    DEFAULT_MOONLIGHT_BIN.to_owned()
}

fn find_on_path() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let names = ["moonlight.exe", "Moonlight.exe", "moonlight-qt.exe"];
    #[cfg(not(windows))]
    let names = ["moonlight", "moonlight-qt"];

    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn platform_install_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    #[cfg(windows)]
    {
        for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = std::env::var_os(env_key) {
                candidates.push(
                    PathBuf::from(base)
                        .join("Moonlight Game Streaming")
                        .join("Moonlight.exe"),
                );
            }
        }
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            candidates.push(
                PathBuf::from(local_app_data)
                    .join("Programs")
                    .join("Moonlight Game Streaming")
                    .join("Moonlight.exe"),
            );
        }
    }

    #[cfg(not(windows))]
    {
        candidates.push(PathBuf::from("/usr/bin/moonlight-qt"));
        candidates.push(PathBuf::from("/usr/local/bin/moonlight-qt"));
        candidates.push(PathBuf::from("/usr/bin/moonlight"));
        candidates.push(PathBuf::from("/usr/local/bin/moonlight"));
    }

    candidates
}

/// Builds CLI arguments for `moonlight list <address>`.
#[must_use]
pub fn build_list_args(address: &str) -> Vec<String> {
    vec!["list".to_owned(), address.to_owned()]
}

/// Builds CLI arguments for `moonlight pair <address>`.
#[must_use]
pub fn build_pair_args(address: &str) -> Vec<String> {
    vec!["pair".to_owned(), address.to_owned()]
}

/// Builds CLI arguments for `moonlight quit <address>` (terminates the active remote app/session).
#[must_use]
pub fn build_quit_args(address: &str) -> Vec<String> {
    vec!["quit".to_owned(), address.to_owned()]
}

/// Builds CLI arguments for `moonlight stream <address> <app> [flags]`, passing every
/// configured setting explicitly so CLI flags and `Moonlight.conf` never conflict.
#[must_use]
pub fn build_stream_args(address: &str, app: &str, settings: &StreamSettings) -> Vec<String> {
    build_stream_args_with_display(address, app, settings, None)
}

/// Builds CLI arguments for `moonlight stream <address> <app> [flags]`, resolving `MatchDisplay`
/// resolution/FPS against `display_mode` when provided.
#[must_use]
pub fn build_stream_args_with_display(
    address: &str,
    app: &str,
    settings: &StreamSettings,
    display_mode: Option<(u32, u32, u32)>,
) -> Vec<String> {
    let (width, height, fps) = settings.resolve_video_mode(display_mode);
    let bitrate = settings.effective_bitrate_kbps_for(width, height, fps);

    let mut args = vec![
        "stream".to_owned(),
        address.to_owned(),
        app.to_owned(),
        "--resolution".to_owned(),
        format!("{width}x{height}"),
        "--fps".to_owned(),
        fps.to_string(),
        "--bitrate".to_owned(),
        bitrate.to_string(),
        "--video-codec".to_owned(),
        settings.video_codec.moonlight_arg().to_owned(),
        "--video-decoder".to_owned(),
        settings.video_decoder.moonlight_arg().to_owned(),
        "--display-mode".to_owned(),
        settings.display_mode.moonlight_arg().to_owned(),
        "--audio-config".to_owned(),
        settings.audio_config.moonlight_arg().to_owned(),
        "--capture-system-keys".to_owned(),
        settings.capture_sys_keys.moonlight_arg().to_owned(),
    ];

    push_toggle(&mut args, "hdr", settings.enable_hdr);
    push_toggle(&mut args, "yuv444", settings.enable_yuv444);
    push_toggle(&mut args, "vsync", settings.enable_vsync);
    push_toggle(&mut args, "frame-pacing", settings.frame_pacing);
    push_toggle(&mut args, "game-optimization", settings.game_optimizations);
    push_toggle(
        &mut args,
        "performance-overlay",
        settings.show_performance_overlay,
    );
    push_toggle(&mut args, "audio-on-host", !settings.mute_host_speakers);
    push_toggle(&mut args, "mute-on-focus-loss", settings.mute_on_focus_loss);
    push_toggle(&mut args, "quit-after", settings.quit_app_after);
    push_toggle(&mut args, "multi-controller", settings.multi_controller);
    push_toggle(
        &mut args,
        "swap-gamepad-buttons",
        settings.swap_face_buttons,
    );
    push_toggle(&mut args, "absolute-mouse", settings.absolute_mouse_mode);
    push_toggle(&mut args, "mouse-buttons-swap", settings.swap_mouse_buttons);
    push_toggle(
        &mut args,
        "reverse-scroll-direction",
        settings.reverse_scroll_direction,
    );
    push_toggle(
        &mut args,
        "touchscreen-trackpad",
        settings.touchscreen_trackpad,
    );
    push_toggle(&mut args, "background-gamepad", settings.background_gamepad);
    push_toggle(&mut args, "keep-awake", settings.keep_awake);

    args
}

fn push_toggle(args: &mut Vec<String>, name: &str, enabled: bool) {
    if enabled {
        args.push(format!("--{name}"));
    } else {
        args.push(format!("--no-{name}"));
    }
}

/// Parses application names from `moonlight list` stdout, filtering empty and diagnostic lines.
#[must_use]
pub fn parse_app_list(stdout: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.is_empty() || is_diagnostic_line(line) {
            continue;
        }
        if seen.insert(line) {
            apps.push(line.to_owned());
        }
    }

    apps
}

fn is_diagnostic_line(line: &str) -> bool {
    const PREFIXES: [&str; 8] = [
        "Searching for",
        "Connecting to",
        "Redirecting log output",
        "INFO:",
        "WARN:",
        "ERROR:",
        "qt.",
        "[",
    ];
    PREFIXES.iter().any(|prefix| line.starts_with(prefix))
}

/// Categorized failure from `moonlight list`, distinguishing unpaired hosts from execution errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppsLoadError {
    /// The host is reachable but has not been paired with this Moonlight client yet.
    Unpaired(String),
    /// Moonlight failed to execute (e.g. missing shared libraries, exit 127, or network error).
    Failed(String),
}

/// Strips ANSI CSI/ESC control sequences from CLI output.
#[must_use]
pub fn strip_ansi_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                let _ = chars.next();
                for seq_ch in chars.by_ref() {
                    if ('@'..='~').contains(&seq_ch) {
                        break;
                    }
                }
            } else {
                let _ = chars.next();
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Returns `true` when `moonlight list` failed specifically because the host is not paired,
/// explicitly returning `false` for broken binaries or missing shared libraries (exit 126/127).
#[must_use]
pub fn is_unpaired_error(code: Option<i32>, output: &str) -> bool {
    const EXECUTION_ERROR_MARKERS: [&str; 8] = [
        "cannot open shared object",
        "error while loading shared libraries",
        "no such file or directory",
        "not found",
        "permission denied",
        "exec format error",
        "failed to spawn",
        "segmentation fault",
    ];
    const UNPAIRED_MARKERS: [&str; 10] = [
        "not paired",
        "must be paired",
        "must pair",
        "please pair",
        "pair first",
        "unpaired",
        "not authorized",
        "unauthorized",
        "401",
        "invalid client cert",
    ];

    if matches!(code, Some(126 | 127)) {
        return false;
    }

    let cleaned = strip_ansi_codes(output).to_ascii_lowercase();
    if EXECUTION_ERROR_MARKERS
        .iter()
        .any(|marker| cleaned.contains(marker))
    {
        return false;
    }

    UNPAIRED_MARKERS
        .iter()
        .any(|marker| cleaned.contains(marker))
}

/// Classifies a [`MoonlightError`] from `moonlight list` into [`AppsLoadError`].
#[must_use]
pub fn classify_list_apps_error(err: &MoonlightError) -> AppsLoadError {
    if let MoonlightError::CommandFailed { code, stderr, .. } = err
        && is_unpaired_error(*code, stderr)
    {
        return AppsLoadError::Unpaired(strip_ansi_codes(stderr));
    }
    AppsLoadError::Failed(strip_ansi_codes(&err.to_string()))
}

/// Extracts a 4-digit pairing PIN from a `moonlight pair` output line, stripping ANSI codes and
/// handling Moonlight Qt v6.2+ formatting variations.
#[must_use]
pub fn extract_pairing_pin(line: &str) -> Option<String> {
    let cleaned = strip_ansi_codes(line);
    let lower = cleaned.to_ascii_lowercase();
    let mentions_pin = lower.contains("pin");
    let mentions_enter_on_host = lower.contains("enter")
        && ["target pc", "host", "sunshine", "apollo", "geforce", " pc"]
            .iter()
            .any(|marker| lower.contains(marker));

    if !mentions_pin && !mentions_enter_on_host {
        return None;
    }

    for token in cleaned.split(|ch: char| !ch.is_ascii_alphanumeric()) {
        if token.len() == 4 && token.bytes().all(|b| b.is_ascii_digit()) {
            return Some(token.to_owned());
        }
    }

    None
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Configures a `moonlight` CLI command whose `stdout`/`stderr` must be captured reliably.
///
/// On Windows, `CREATE_NO_WINDOW` gives the child its own hidden console so `Moonlight.exe`'s
/// `AttachConsole(ATTACH_PARENT_PROCESS)` call fails with `ERROR_ACCESS_DENIED` instead of
/// reopening `CONOUT$` and bypassing our redirected `stdout`/`stderr` pipes.
fn build_captured_command(binary: &str, args: &[String]) -> Command {
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// Executes `moonlight list <address>` and returns the parsed application titles.
///
/// # Errors
///
/// Returns [`MoonlightError::BinaryNotFound`] if `binary` is missing, or
/// [`MoonlightError::CommandFailed`] if Moonlight exits with a non-zero status.
pub async fn list_apps(binary: &str, address: &str) -> Result<Vec<String>, MoonlightError> {
    let args = build_list_args(address);
    let output = build_captured_command(binary, &args)
        .output()
        .await
        .map_err(|err| map_spawn_error(binary, "moonlight list", err))?;

    if !output.status.success() {
        let stderr = capture_error_output(&output.stderr, &output.stdout);
        return Err(MoonlightError::CommandFailed {
            command: format!("{binary} list {address}"),
            code: output.status.code(),
            stderr,
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_app_list(&stdout))
}

/// Executes `moonlight quit <address>` to terminate the currently running remote application
/// (such as Steam Big Picture or a game) on the streaming host.
///
/// # Errors
///
/// Returns [`MoonlightError::BinaryNotFound`] if `binary` is missing, or
/// [`MoonlightError::CommandFailed`] if Moonlight exits with a non-zero status.
pub async fn quit_app(binary: &str, address: &str) -> Result<(), MoonlightError> {
    let args = build_quit_args(address);
    let output = build_captured_command(binary, &args)
        .output()
        .await
        .map_err(|err| map_spawn_error(binary, "moonlight quit", err))?;

    if !output.status.success() {
        let stderr = capture_error_output(&output.stderr, &output.stdout);
        return Err(MoonlightError::CommandFailed {
            command: format!("{binary} quit {address}"),
            code: output.status.code(),
            stderr,
        });
    }

    Ok(())
}

/// Executes `moonlight stream <address> <app> [flags]` and waits for the stream to exit.
///
/// Applies any SDL2 environment overrides required by `lightbar_mode` (such as disabling
/// `PlayStation` `hidraw` HIDAPI in `KeepDockedColor` mode to prevent kernel `hid-playstation`
/// vs. SDL2 LED flickering and Bluetooth `SetControllerLED` frametime spikes).
///
/// - When `capture_log_path` is `Some(path)` (Layer 2 telemetry analysis enabled): opens and
///   truncates `path` once and redirects both stdout and stderr directly via OS file descriptors
///   (`Stdio::from(file)`) so Docked executes zero pipe reads and zero wakeups while streaming.
/// - When `capture_log_path` is `None` (Layer 2 telemetry disabled): leaves Moonlight's stdio
///   handling untouched (`stdout(Stdio::null())`, bounded stderr tail) and skips all log files.
///
/// # Errors
///
/// Returns [`MoonlightError::BinaryNotFound`] if `binary` is missing, or
/// [`MoonlightError::CommandFailed`] if Moonlight exits with a non-zero status.
pub async fn stream_app(
    binary: &str,
    address: &str,
    app: &str,
    settings: &StreamSettings,
    display_mode: Option<(u32, u32, u32)>,
    lightbar_mode: ControllerLightbarMode,
    capture_log_path: Option<&std::path::Path>,
) -> Result<(), MoonlightError> {
    let args = build_stream_args_with_display(address, app, settings, display_mode);
    let mut cmd = Command::new(binary);
    cmd.args(&args).stdin(Stdio::null()).kill_on_drop(true);
    for &(key, value) in lightbar_mode.moonlight_env_overrides() {
        cmd.env(key, value);
    }

    // When Layer 2 log capture is enabled, attach stdout/stderr directly via OS file descriptors
    // so zero async pipe readers or timers run during gameplay.
    let mut fd_capture_path: Option<PathBuf> = None;
    if let Some(log_path) = capture_log_path
        && let Some((stdout_fd, stderr_fd)) = open_capture_log_fds(log_path)
    {
        cmd.stdout(Stdio::from(stdout_fd))
            .stderr(Stdio::from(stderr_fd));
        fd_capture_path = Some(log_path.to_path_buf());
    } else {
        cmd.stdout(Stdio::null()).stderr(Stdio::piped());
    }

    let mut child = cmd
        .spawn()
        .map_err(|err| map_spawn_error(binary, "moonlight stream", err))?;

    if let Some(log_path) = fd_capture_path {
        let status = child
            .wait()
            .await
            .map_err(|err| map_spawn_error(binary, "moonlight stream", err))?;

        if !status.success() {
            let tail = read_file_tail_bytes(&log_path, MAX_CAPTURED_STDERR_BYTES);
            let stderr = capture_error_output(&tail, &[]);
            return Err(MoonlightError::CommandFailed {
                command: format!("{binary} stream {address} {app}"),
                code: status.code(),
                stderr,
            });
        }
        return Ok(());
    }

    let stderr_pipe = child.stderr.take();
    let (status, stderr_tail) = tokio::join!(child.wait(), async move {
        match stderr_pipe {
            Some(pipe) => read_bounded_tail(pipe, MAX_CAPTURED_STDERR_BYTES).await,
            None => Vec::new(),
        }
    });
    let status = status.map_err(|err| map_spawn_error(binary, "moonlight stream", err))?;

    if !status.success() {
        let stderr = capture_error_output(&stderr_tail, &[]);
        return Err(MoonlightError::CommandFailed {
            command: format!("{binary} stream {address} {app}"),
            code: status.code(),
            stderr,
        });
    }

    Ok(())
}

fn open_capture_log_fds(path: &std::path::Path) -> Option<(std::fs::File, std::fs::File)> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let stdout_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .inspect_err(|err| {
            tracing::warn!(
                "Could not open Moonlight telemetry log {}: {err}",
                path.display()
            );
        })
        .ok()?;
    let stderr_file = stdout_file.try_clone().ok()?;
    Some((stdout_file, stderr_file))
}

fn read_file_tail_bytes(path: &std::path::Path, max_bytes: usize) -> Vec<u8> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map_or(0, |m| m.len());
    let max_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    if len > max_u64 {
        let _ = file.seek(SeekFrom::Start(len - max_u64));
    }
    let mut buf = Vec::new();
    let _ = file.read_to_end(&mut buf);
    buf
}

async fn read_bounded_tail<R: AsyncRead + Unpin>(mut reader: R, max_bytes: usize) -> Vec<u8> {
    let mut ring = VecDeque::with_capacity(max_bytes);
    let mut chunk = [0_u8; 1024];

    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        let slice = &chunk[..n];
        if slice.len() >= max_bytes {
            ring.clear();
            ring.extend(&slice[slice.len() - max_bytes..]);
        } else {
            let overflow = (ring.len() + slice.len()).saturating_sub(max_bytes);
            if overflow > 0 {
                ring.drain(..overflow);
            }
            ring.extend(slice);
        }
    }

    ring.into()
}

/// Executes `moonlight pair <address>`, streaming stdout/stderr lines to extract the 4-digit PIN.
///
/// Dropping or firing `cancel_rx` terminates the child process immediately and returns
/// [`MoonlightError::Cancelled`].
///
/// # Errors
///
/// Returns [`MoonlightError::BinaryNotFound`], [`MoonlightError::Cancelled`], or
/// [`MoonlightError::CommandFailed`].
pub async fn pair_host<F>(
    binary: &str,
    address: &str,
    mut on_pin: F,
    mut cancel_rx: oneshot::Receiver<()>,
) -> Result<(), MoonlightError>
where
    F: FnMut(String),
{
    let args = build_pair_args(address);
    let mut child = build_captured_command(binary, &args)
        .spawn()
        .map_err(|err| map_spawn_error(binary, "moonlight pair", err))?;

    let mut stdout_lines = child.stdout.take().map(|out| BufReader::new(out).lines());
    let mut stderr_lines = child.stderr.take().map(|err| BufReader::new(err).lines());
    let mut captured_stdout = Vec::new();
    let mut captured_stderr = Vec::new();
    let mut pin_reported = false;

    loop {
        if stdout_lines.is_none() && stderr_lines.is_none() {
            break;
        }

        tokio::select! {
            _ = &mut cancel_rx => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(MoonlightError::Cancelled);
            }
            line_res = next_optional_line(&mut stdout_lines), if stdout_lines.is_some() => {
                match line_res {
                    Ok(Some(line)) => {
                        if !pin_reported && let Some(pin) = extract_pairing_pin(&line) {
                            pin_reported = true;
                            on_pin(pin);
                        }
                        let trimmed = strip_ansi_codes(&line);
                        if !trimmed.trim().is_empty() && captured_stdout.len() < 8 {
                            captured_stdout.push(trimmed.trim().to_owned());
                        }
                    }
                    Ok(None) | Err(_) => {
                        stdout_lines = None;
                    }
                }
            }
            line_res = next_optional_line(&mut stderr_lines), if stderr_lines.is_some() => {
                match line_res {
                    Ok(Some(line)) => {
                        if !pin_reported && let Some(pin) = extract_pairing_pin(&line) {
                            pin_reported = true;
                            on_pin(pin);
                        }
                        let trimmed = strip_ansi_codes(&line);
                        if !trimmed.trim().is_empty() && captured_stderr.len() < 8 {
                            captured_stderr.push(trimmed.trim().to_owned());
                        }
                    }
                    Ok(None) | Err(_) => {
                        stderr_lines = None;
                    }
                }
            }
        }
    }

    let status = tokio::select! {
        _ = &mut cancel_rx => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(MoonlightError::Cancelled);
        }
        status = child.wait() => status?,
    };

    if status.success() {
        Ok(())
    } else {
        let stderr = if !captured_stderr.is_empty() {
            captured_stderr.join(" | ")
        } else if !captured_stdout.is_empty() {
            captured_stdout.join(" | ")
        } else {
            "pairing failed".to_owned()
        };
        Err(MoonlightError::CommandFailed {
            command: format!("{binary} pair {address}"),
            code: status.code(),
            stderr,
        })
    }
}

async fn next_optional_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut Option<tokio::io::Lines<R>>,
) -> std::io::Result<Option<String>> {
    match reader.as_mut() {
        Some(lines) => lines.next_line().await,
        None => Ok(None),
    }
}

fn map_spawn_error(binary: &str, command: &str, err: std::io::Error) -> MoonlightError {
    if err.kind() == ErrorKind::NotFound {
        MoonlightError::BinaryNotFound(binary.to_owned())
    } else {
        MoonlightError::SpawnFailed {
            command: command.to_owned(),
            source: err,
        }
    }
}

fn capture_error_output(stderr: &[u8], stdout: &[u8]) -> String {
    let err_str = String::from_utf8_lossy(stderr).trim().to_owned();
    if !err_str.is_empty() {
        return err_str;
    }
    let out_str = String::from_utf8_lossy(stdout).trim().to_owned();
    if !out_str.is_empty() {
        return out_str;
    }
    "unknown error".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AudioConfig, FrameRate, Resolution, VideoCodec};

    #[test]
    fn build_stream_args_includes_all_configured_flags() {
        let settings = StreamSettings {
            resolution: Resolution::P1440,
            fps: FrameRate::Fps120,
            bitrate_kbps: 40_000,
            video_codec: VideoCodec::Hevc,
            audio_config: AudioConfig::Surround51,
            enable_hdr: true,
            quit_app_after: true,
            ..StreamSettings::default()
        };
        let args = build_stream_args("192.168.1.42", "Desktop", &settings);
        assert!(args.starts_with(&[
            "stream".to_owned(),
            "192.168.1.42".to_owned(),
            "Desktop".to_owned(),
            "--resolution".to_owned(),
            "2560x1440".to_owned(),
            "--fps".to_owned(),
            "120".to_owned(),
            "--bitrate".to_owned(),
            "40000".to_owned(),
            "--video-codec".to_owned(),
            "HEVC".to_owned(),
            "--video-decoder".to_owned(),
            "auto".to_owned(),
            "--display-mode".to_owned(),
            "borderless".to_owned(),
            "--audio-config".to_owned(),
            "5.1-surround".to_owned(),
            "--capture-system-keys".to_owned(),
            "never".to_owned(),
        ]));
        assert!(args.contains(&"--hdr".to_owned()));
        assert!(args.contains(&"--quit-after".to_owned()));
        assert!(args.contains(&"--no-audio-on-host".to_owned()));
    }

    #[test]
    fn parse_app_list_filters_diagnostics_and_deduplicates() {
        let raw = "\
Redirecting log output to C:/Temp/Moonlight.log
Searching for server...
Connecting to 192.168.1.42...
Desktop
Cyberpunk 2077
Desktop

INFO: Done
Elden Ring
";
        assert_eq!(
            parse_app_list(raw),
            vec!["Desktop", "Cyberpunk 2077", "Elden Ring"]
        );
    }

    #[test]
    fn resolve_moonlight_binary_preserves_custom_path() {
        assert_eq!(
            resolve_moonlight_binary("/custom/path/moonlight-qt"),
            "/custom/path/moonlight-qt"
        );
    }

    #[test]
    fn extract_pairing_pin_parses_standard_moonlight_prompt() {
        let line = "Please enter the following PIN on the target PC: 4829";
        assert_eq!(extract_pairing_pin(line), Some("4829".to_owned()));
    }

    #[test]
    fn extract_pairing_pin_ignores_non_pin_lines_and_wrong_digit_lengths() {
        assert_eq!(
            extract_pairing_pin("Connecting to 192.168.1.42:47989"),
            None
        );
        assert_eq!(extract_pairing_pin("PIN is 12345"), None);
    }

    #[test]
    fn extract_pairing_pin_parses_ansi_and_v6_variations() {
        assert_eq!(
            extract_pairing_pin("\x1b[32mPIN:0421\x1b[0m"),
            Some("0421".to_owned())
        );
        assert_eq!(
            extract_pairing_pin("Enter [7390] on your Sunshine host"),
            Some("7390".to_owned())
        );
    }

    #[test]
    fn is_unpaired_error_distinguishes_exit_127_from_unpaired_host() {
        assert!(!is_unpaired_error(
            Some(127),
            "/opt/moonlight/usr/bin/moonlight: error while loading shared libraries: libXfixes.so.3: cannot open shared object file"
        ));
        assert!(!is_unpaired_error(
            Some(1),
            "libfontconfig.so.1: cannot open shared object file: No such file or directory"
        ));
        assert!(is_unpaired_error(Some(1), "Host 192.0.2.10 is not paired"));
        assert!(is_unpaired_error(
            Some(1),
            "\x1b[31mYou must pair with the PC first\x1b[0m"
        ));
    }

    #[tokio::test]
    async fn read_bounded_tail_keeps_only_trailing_bytes() {
        let data = b"0123456789abcdef";
        let tail = read_bounded_tail(&data[..], 6).await;
        assert_eq!(tail, b"abcdef");
    }

    #[test]
    fn build_quit_args_targets_host_address() {
        assert_eq!(
            build_quit_args("192.0.2.10"),
            vec!["quit".to_owned(), "192.0.2.10".to_owned()]
        );
    }
}
