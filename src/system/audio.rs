//! `PipeWire` / `WirePlumber` audio sink switching, volume control, read-only diagnostics,
//! and safe non-root audio recovery via `wpctl` and `systemctl --user`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::SystemError;
#[cfg(target_os = "linux")]
use crate::system::run_linux_command_capture;
use crate::system::{
    resolve_effective_xdg_runtime_dir, run_linux_command, run_linux_command_timeout,
};

const TEST_TONE_SAMPLE_RATE: u32 = 48_000;
const TEST_TONE_FREQ_HZ: f32 = 523.25; // C5 — clear, pleasant chime on TV & laptop speakers.
const TEST_TONE_DURATION_SECS: f32 = 0.35;
const TEST_TONE_AMPLITUDE: f32 = 0.32;
const TEST_TONE_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(target_os = "linux")]
const DIAG_CMD_TIMEOUT: Duration = Duration::from_secs(4);
const AUDIO_RESTART_TIMEOUT: Duration = Duration::from_secs(10);
const AUDIO_RESTART_SETTLE_DELAY: Duration = Duration::from_millis(1200);

/// A `PipeWire` audio output sink parsed from `wpctl status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioSink {
    /// Numeric `WirePlumber` node ID.
    pub id: u32,
    /// Human-readable sink description.
    pub name: String,
    /// Whether this sink is currently the default output.
    pub is_default: bool,
}

/// Current default audio sink volume and mute state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioVolume {
    /// Volume percentage (`0..=100`).
    pub percent: u8,
    /// Whether output is currently muted.
    pub muted: bool,
}

/// Combined audio state snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioSnapshot {
    /// Available `PipeWire` output sinks.
    pub sinks: Vec<AudioSink>,
    /// Current default sink volume, if available.
    pub volume: Option<AudioVolume>,
}

/// Parses `PipeWire` output sinks from `wpctl status` stdout.
#[must_use]
pub fn parse_wpctl_sinks(stdout: &str) -> Vec<AudioSink> {
    let mut in_audio = false;
    let mut in_sinks = false;
    let mut sinks = Vec::new();

    for raw_line in stdout.lines() {
        let trimmed = raw_line.trim();
        if trimmed == "Audio" {
            in_audio = true;
            in_sinks = false;
            continue;
        }
        if in_audio
            && !raw_line.starts_with(' ')
            && !raw_line.starts_with('├')
            && !raw_line.starts_with('└')
            && !raw_line.starts_with('│')
            && !trimmed.is_empty()
        {
            in_audio = false;
            in_sinks = false;
            continue;
        }
        if !in_audio {
            continue;
        }

        let stripped = raw_line.trim_start_matches(|ch: char| {
            ch.is_whitespace() || matches!(ch, '│' | '├' | '└' | '─')
        });
        if stripped == "Sinks:" {
            in_sinks = true;
            continue;
        }
        if in_sinks && (stripped.is_empty() || stripped.ends_with(':')) {
            in_sinks = false;
            continue;
        }

        if in_sinks && let Some(sink) = parse_sink_line(stripped) {
            sinks.push(sink);
        }
    }

    sinks
}

fn parse_sink_line(line: &str) -> Option<AudioSink> {
    let (is_default, rest) = match line.strip_prefix('*') {
        Some(after) => (true, after.trim_start()),
        None => (false, line),
    };
    let (id_str, after_id) = rest.split_once('.')?;
    let id = id_str.trim().parse::<u32>().ok()?;
    let name_part = after_id.split("[vol:").next().unwrap_or(after_id).trim();
    if name_part.is_empty() {
        return None;
    }

    Some(AudioSink {
        id,
        name: name_part.to_owned(),
        is_default,
    })
}

/// Parses `wpctl get-volume @DEFAULT_AUDIO_SINK@` output (e.g. `"Volume: 0.65 [MUTED]"`).
#[must_use]
pub fn parse_wpctl_volume(stdout: &str) -> Option<AudioVolume> {
    let line = stdout.lines().next()?.trim();
    let rest = line.strip_prefix("Volume:")?.trim();
    let muted = rest.contains("[MUTED]");
    let num_str = rest.split_whitespace().next()?;
    let fraction = num_str.parse::<f32>().ok()?;
    let clamped = (fraction.clamp(0.0, 1.0) * 100.0).round();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "value is clamped to 0.0..=100.0 before cast"
    )]
    let percent = clamped as u8;

    Some(AudioVolume { percent, muted })
}

/// Queries `PipeWire` audio sinks and default volume via `wpctl`.
///
/// # Errors
///
/// Returns [`SystemError`] if `wpctl` is unavailable or fails.
pub async fn get_snapshot() -> Result<AudioSnapshot, SystemError> {
    let status_out = run_linux_command("wpctl", &["status"]).await?;
    let sinks = parse_wpctl_sinks(&status_out);
    let volume = run_linux_command("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .await
        .ok()
        .and_then(|out| parse_wpctl_volume(&out));
    Ok(AudioSnapshot { sinks, volume })
}

/// Sets the default `PipeWire` audio sink via `wpctl set-default <id>`.
///
/// # Errors
///
/// Returns [`SystemError`] if `wpctl` fails.
pub async fn set_default_sink(id: u32) -> Result<(), SystemError> {
    let id_str = id.to_string();
    let _ = run_linux_command("wpctl", &["set-default", &id_str]).await?;
    Ok(())
}

/// Sets default audio sink volume (`0..=100%`) via `wpctl`.
///
/// # Errors
///
/// Returns [`SystemError`] if `wpctl` fails.
pub async fn set_volume_percent(percent: u8) -> Result<(), SystemError> {
    let arg = format!("{}%", percent.min(100));
    let _ = run_linux_command("wpctl", &["set-volume", "@DEFAULT_AUDIO_SINK@", &arg]).await?;
    Ok(())
}

/// Adjusts default audio sink volume relatively (`delta_pct`, e.g. `+5` or `-5`) via `wpctl`
/// and returns the resulting [`AudioVolume`] snapshot when readable.
///
/// # Errors
///
/// Returns [`SystemError`] if `wpctl` is unavailable or fails.
pub async fn step_volume_percent(delta_pct: i8) -> Result<Option<AudioVolume>, SystemError> {
    let step = delta_pct.unsigned_abs();
    let arg = if delta_pct >= 0 {
        format!("{step}%+")
    } else {
        format!("{step}%-")
    };
    let _ = run_linux_command(
        "wpctl",
        &["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &arg],
    )
    .await?;
    let vol = run_linux_command("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .await
        .ok()
        .and_then(|out| parse_wpctl_volume(&out));
    Ok(vol)
}

/// Toggles mute on the default audio sink via `wpctl` and returns the new [`AudioVolume`] if readable.
///
/// # Errors
///
/// Returns [`SystemError`] if `wpctl` fails.
pub async fn toggle_mute() -> Result<Option<AudioVolume>, SystemError> {
    let _ = run_linux_command("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]).await?;
    let vol = run_linux_command("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .await
        .ok()
        .and_then(|out| parse_wpctl_volume(&out));
    Ok(vol)
}

/// Synthesizes a single mono 16-bit PCM WAV sine-wave tone with smooth fade-in/out ramps to
/// avoid audible clicks when testing speaker output.
#[must_use]
pub fn generate_test_tone_wav(sample_rate: u32, freq_hz: f32, duration_secs: f32) -> Vec<u8> {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "short positive audio test clip fits cleanly in u32 sample count"
    )]
    let num_samples = ((sample_rate as f32) * duration_secs.max(0.05)).round() as u32;
    let data_bytes = num_samples.saturating_mul(2);
    let riff_size = data_bytes.saturating_add(36);
    let byte_rate = sample_rate.saturating_mul(2);

    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1_u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&1_u16.to_le_bytes()); // Mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes()); // Block align
    wav.extend_from_slice(&16_u16.to_le_bytes()); // Bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    let fade_samples = (sample_rate / 40).max(1).min(num_samples / 2); // ~25ms ramp
    #[expect(
        clippy::cast_precision_loss,
        reason = "sample index fits accurately in f32 for short test tone"
    )]
    let fade_len = fade_samples as f32;
    #[expect(
        clippy::cast_precision_loss,
        reason = "sample rate fits accurately in f32"
    )]
    let sr_f = sample_rate as f32;

    for i in 0..num_samples {
        #[expect(
            clippy::cast_precision_loss,
            reason = "sample index fits accurately in f32"
        )]
        let t = i as f32 / sr_f;
        let fade_in = if i < fade_samples {
            #[expect(clippy::cast_precision_loss, reason = "small fade index")]
            {
                i as f32 / fade_len
            }
        } else {
            1.0
        };
        let rem = num_samples.saturating_sub(i + 1);
        let fade_out = if rem < fade_samples {
            #[expect(clippy::cast_precision_loss, reason = "small fade index")]
            {
                rem as f32 / fade_len
            }
        } else {
            1.0
        };
        let env = fade_in.min(fade_out);
        let sample_f = (std::f32::consts::TAU * freq_hz * t).sin() * TEST_TONE_AMPLITUDE * env;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "scaled sample is bounded strictly within -32767..=32767"
        )]
        let pcm = (sample_f * 32_767.0).round() as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }

    wav
}

/// Plays a single short test tone on the active system audio output using `pw-play` (preferred),
/// `paplay`, or `aplay`.
///
/// # Errors
///
/// Returns [`SystemError`] if no audio player CLI is installed or playback fails.
pub async fn play_test_tone() -> Result<(), SystemError> {
    let path = std::env::temp_dir().join(format!("docked-test-tone-{}.wav", std::process::id()));
    let wav = tokio::task::spawn_blocking(|| {
        generate_test_tone_wav(
            TEST_TONE_SAMPLE_RATE,
            TEST_TONE_FREQ_HZ,
            TEST_TONE_DURATION_SECS,
        )
    })
    .await
    .map_err(|err| SystemError::CommandFailed {
        command: "generate_test_tone_wav".to_owned(),
        stderr: err.to_string(),
    })?;

    tokio::fs::write(&path, wav).await?;
    let path_str = path.to_string_lossy().into_owned();

    let mut last_err: Option<SystemError> = None;
    for player in ["pw-play", "paplay", "aplay"] {
        match run_linux_command_timeout(player, &[path_str.as_str()], TEST_TONE_TIMEOUT).await {
            Ok(_) => {
                let _ = tokio::fs::remove_file(&path).await;
                return Ok(());
            }
            Err(err @ SystemError::Unavailable(_)) => {
                last_err = Some(err);
            }
            Err(err) => {
                let _ = tokio::fs::remove_file(&path).await;
                return Err(err);
            }
        }
    }

    let _ = tokio::fs::remove_file(&path).await;
    Err(last_err.unwrap_or_else(|| {
        SystemError::Unavailable(
            "No audio player found (install pw-play, paplay, or aplay)".to_owned(),
        )
    }))
}

/// Severity level for a single check inside [`AudioDiagnosticsReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    /// Check passed with no issues detected.
    Pass,
    /// Informational note (benign condition or optional tool absent).
    Info,
    /// Non-fatal issue that may explain missing or silent audio output.
    Warn,
    /// Blocking issue preventing audio output from working.
    Fail,
}

impl DiagnosticSeverity {
    /// Short uppercase badge label rendered in the Audio Troubleshooting UI.
    #[must_use]
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
        }
    }
}

/// One diagnostic check result displayed inside Audio Troubleshooting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDiagnosticItem {
    /// Short check name (e.g. `"User Audio Services"`).
    pub check: String,
    /// Pass / Info / Warn / Fail outcome.
    pub severity: DiagnosticSeverity,
    /// Concise 1-line summary shown in the UI card.
    pub summary: String,
    /// Optional secondary guidance or details.
    pub detail: Option<String>,
}

/// Complete read-only audio diagnostics report saved to a user-writable log file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDiagnosticsReport {
    /// Ordered list of diagnostic check results.
    pub items: Vec<AudioDiagnosticItem>,
    /// Path where the full raw report was saved, if writing succeeded.
    pub log_path: Option<String>,
    /// Full human-readable log text (for file output and SSH inspection).
    pub raw_log: String,
}

impl AudioDiagnosticsReport {
    /// Returns `(fail_count, warn_count, pass_count)`.
    #[must_use]
    pub fn summary_counts(&self) -> (usize, usize, usize) {
        let mut fail = 0;
        let mut warn = 0;
        let mut pass = 0;
        for item in &self.items {
            match item.severity {
                DiagnosticSeverity::Fail => fail += 1,
                DiagnosticSeverity::Warn => warn += 1,
                DiagnosticSeverity::Pass => pass += 1,
                DiagnosticSeverity::Info => {}
            }
        }
        (fail, warn, pass)
    }
}

/// Parsed fields from a Linux `/proc/asound/card*/eld*` HDMI audio descriptor file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlsaEldInfo {
    /// Whether an HDMI/DP monitor is currently connected (`monitor_present == 1`).
    pub monitor_present: bool,
    /// Whether the monitor's EDID-Like Data audio block is valid (`eld_valid == 1`).
    pub eld_valid: bool,
    /// Number of Short Audio Descriptors advertised by the sink (`sad_count`).
    pub sad_count: u32,
    /// Monitor model name reported in ELD, if non-empty.
    pub monitor_name: Option<String>,
}

/// Summary of saved `WirePlumber` user state files (`default-nodes`, `stream-properties`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WirePlumberStateCheck {
    /// Whether `default-nodes` exists.
    pub has_default_nodes: bool,
    /// Whether `stream-properties` exists.
    pub has_stream_properties: bool,
    /// Whether `auto_null` appears in either saved state file.
    pub has_auto_null: bool,
}

/// Returns `true` when `sink` represents `PipeWire`'s dummy / null sink rather than real hardware.
#[must_use]
pub fn is_dummy_sink(sink: &AudioSink) -> bool {
    let lower = sink.name.to_ascii_lowercase();
    lower.contains("dummy output") || lower.contains("auto_null")
}

/// Returns `true` when `wpctl status` output shows `auto_null` configured as a default audio sink.
#[must_use]
pub fn wpctl_has_auto_null_default(stdout: &str) -> bool {
    stdout.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.contains("auto_null")
            && (lower.contains("audio/sink") || lower.contains("default") || lower.contains("sink"))
    })
}

/// Returns `true` when stderr text only indicates a benign missing `rtkit` daemon on minimal setups.
#[must_use]
pub fn is_benign_rtkit_message(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("rtkit")
}

/// Parses ALSA playback card indices and labels from `aplay -l` stdout.
#[must_use]
pub fn parse_aplay_playback_cards(stdout: &str) -> Vec<(u32, String)> {
    let mut cards: Vec<(u32, String)> = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("card ") else {
            continue;
        };
        let Some((num_str, after_colon)) = rest.split_once(':') else {
            continue;
        };
        let Ok(card_num) = num_str.trim().parse::<u32>() else {
            continue;
        };
        let label = after_colon
            .split(", device ")
            .next()
            .unwrap_or(after_colon)
            .trim()
            .to_owned();
        if !cards.iter().any(|(n, _)| *n == card_num) {
            cards.push((card_num, label));
        }
    }
    cards
}

/// Parses `IEC958 Playback Switch` control states (`(control_name, is_on)`) from `amixer -c <card> contents`.
#[must_use]
pub fn parse_iec958_switches(stdout: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut current_iec: Option<String> = None;

    for raw_line in stdout.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("numid=") {
            current_iec = if trimmed.contains("IEC958 Playback Switch") {
                let name = trimmed
                    .split("name='")
                    .nth(1)
                    .and_then(|s| s.split('\'').next())
                    .unwrap_or("IEC958 Playback Switch");
                let idx_suffix = trimmed
                    .split(",index=")
                    .nth(1)
                    .and_then(|s| s.split(',').next())
                    .map(|idx| format!(" #{idx}"))
                    .unwrap_or_default();
                Some(format!("{name}{idx_suffix}"))
            } else {
                None
            };
        } else if let Some(ref ctl_name) = current_iec
            && let Some(vals) = trimmed.strip_prefix(": values=")
        {
            let is_on = vals
                .split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("on") || tok.trim() == "1");
            out.push((ctl_name.clone(), is_on));
            current_iec = None;
        }
    }

    out
}

/// Parses `/proc/asound/card*/eld*` text into [`AlsaEldInfo`].
#[must_use]
pub fn parse_alsa_eld(raw: &str) -> AlsaEldInfo {
    let mut info = AlsaEldInfo::default();
    for line in raw.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let rest = line[key.len()..].trim();
        match key {
            "monitor_present" => info.monitor_present = rest == "1",
            "eld_valid" => info.eld_valid = rest == "1",
            "sad_count" => info.sad_count = rest.parse::<u32>().unwrap_or(0),
            "monitor_name" if !rest.is_empty() => info.monitor_name = Some(rest.to_owned()),
            _ => {}
        }
    }
    info
}

/// Inspects a `WirePlumber` state directory (`~/.local/state/wireplumber`) for saved files and
/// stale `auto_null` entries.
#[must_use]
pub fn inspect_wireplumber_state_dir(dir: &Path) -> WirePlumberStateCheck {
    let default_nodes = std::fs::read_to_string(dir.join("default-nodes")).ok();
    let stream_props = std::fs::read_to_string(dir.join("stream-properties")).ok();
    let has_auto_null = default_nodes
        .as_deref()
        .is_some_and(|s| s.to_ascii_lowercase().contains("auto_null"))
        || stream_props
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("auto_null"));
    WirePlumberStateCheck {
        has_default_nodes: default_nodes.is_some(),
        has_stream_properties: stream_props.is_some(),
        has_auto_null,
    }
}

/// Evaluates lingering users from `/var/lib/systemd/linger/` and warns when more than one user
/// is lingering (multiple PipeWire/WirePlumber user sessions can compete for audio hardware).
#[must_use]
pub fn analyze_lingering_users(users: &[String]) -> AudioDiagnosticItem {
    if users.len() > 1 {
        AudioDiagnosticItem {
            check: "Lingering User Sessions".to_owned(),
            severity: DiagnosticSeverity::Warn,
            summary: format!("{} lingering users detected ({})", users.len(), users.join(", ")),
            detail: Some(
                "Another lingering user in the 'audio' group running PipeWire/WirePlumber can race for ALSA hardware."
                    .to_owned(),
            ),
        }
    } else if let Some(only) = users.first() {
        AudioDiagnosticItem {
            check: "Lingering User Sessions".to_owned(),
            severity: DiagnosticSeverity::Pass,
            summary: format!("Single lingering user ({only})"),
            detail: None,
        }
    } else {
        AudioDiagnosticItem {
            check: "Lingering User Sessions".to_owned(),
            severity: DiagnosticSeverity::Info,
            summary: "No lingering users configured".to_owned(),
            detail: None,
        }
    }
}

/// Evaluates hardware playback cards (`aplay -l`) against `PipeWire` sinks (`wpctl status`).
#[must_use]
pub fn evaluate_hardware_vs_pipewire(
    hw_cards: &[(u32, String)],
    sinks: &[AudioSink],
    wpctl_stdout: &str,
) -> AudioDiagnosticItem {
    let real_sinks: Vec<&AudioSink> = sinks.iter().filter(|s| !is_dummy_sink(s)).collect();
    let has_dummy = sinks.iter().any(is_dummy_sink);
    let has_auto_null = wpctl_has_auto_null_default(wpctl_stdout);

    if hw_cards.is_empty() && real_sinks.is_empty() {
        AudioDiagnosticItem {
            check: "Hardware vs. PipeWire Sinks".to_owned(),
            severity: DiagnosticSeverity::Fail,
            summary: "No ALSA playback cards and no real PipeWire sinks found".to_owned(),
            detail: Some(
                "Check audio firmware/UCM packages (firmware-sof-signed, firmware-intel-sound, alsa-ucm-conf) and dmesg."
                    .to_owned(),
            ),
        }
    } else if !hw_cards.is_empty() && real_sinks.is_empty() {
        let state_note = if has_dummy || has_auto_null {
            "only Dummy Output / auto_null is exposed"
        } else {
            "wpctl lists 0 output sinks"
        };
        AudioDiagnosticItem {
            check: "Hardware vs. PipeWire Sinks".to_owned(),
            severity: DiagnosticSeverity::Fail,
            summary: format!("{} ALSA card(s) found, but {state_note}", hw_cards.len()),
            detail: Some(
                "Try 'Restart Audio Stack' or 'Reset WirePlumber State' below.".to_owned(),
            ),
        }
    } else if has_auto_null || has_dummy {
        AudioDiagnosticItem {
            check: "Hardware vs. PipeWire Sinks".to_owned(),
            severity: DiagnosticSeverity::Warn,
            summary: format!(
                "{} real sink(s), but Dummy Output / auto_null is also present",
                real_sinks.len()
            ),
            detail: Some(
                "Select a real output device or use 'Reset WirePlumber State' if audio stays silent."
                    .to_owned(),
            ),
        }
    } else {
        let default_name = real_sinks
            .iter()
            .find(|s| s.is_default)
            .map_or("none selected", |s| s.name.as_str());
        AudioDiagnosticItem {
            check: "Hardware vs. PipeWire Sinks".to_owned(),
            severity: DiagnosticSeverity::Pass,
            summary: format!(
                "{} real sink(s) active (default: {default_name})",
                real_sinks.len()
            ),
            detail: (!hw_cards.is_empty())
                .then(|| format!("{} ALSA playback card(s) detected", hw_cards.len())),
        }
    }
}

/// Resolves the writable user path where audio diagnostic logs are saved.
#[must_use]
pub fn default_diagnostics_log_path() -> PathBuf {
    if let Some(state_home) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(state_home)
            .join("docked")
            .join("audio-diagnostics.log");
    }
    if let Some(cache_home) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(cache_home)
            .join("docked")
            .join("audio-diagnostics.log");
    }
    if let Some(cache_dir) = dirs::cache_dir() {
        return cache_dir.join("docked").join("audio-diagnostics.log");
    }
    std::env::temp_dir().join("docked-audio-diagnostics.log")
}

/// Resolves `~/.local/state/wireplumber` (respecting `XDG_STATE_HOME` when set).
#[must_use]
pub fn resolve_wireplumber_state_dir() -> Option<PathBuf> {
    if let Some(state_home) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(state_home).join("wireplumber"));
    }
    dirs::home_dir().map(|home| home.join(".local").join("state").join("wireplumber"))
}

#[cfg(target_os = "linux")]
fn find_in_path(binary: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(binary).is_file())
}

/// Runs read-only, timeout-bounded, non-root Linux audio diagnostics and saves the full report
/// to a user-writable log file.
pub async fn run_audio_diagnostics() -> AudioDiagnosticsReport {
    let mut items: Vec<AudioDiagnosticItem> = Vec::new();
    let mut raw = String::from("=== Docked Audio Diagnostics ===\n");

    // 1. Runtime environment & CLI tools.
    let (runtime_dir, used_fallback) = resolve_effective_xdg_runtime_dir();
    let env_item = match (&runtime_dir, used_fallback) {
        (Some(dir), false) => AudioDiagnosticItem {
            check: "Runtime Environment".to_owned(),
            severity: DiagnosticSeverity::Pass,
            summary: format!("XDG_RUNTIME_DIR={dir}"),
            detail: None,
        },
        (Some(dir), true) => AudioDiagnosticItem {
            check: "Runtime Environment".to_owned(),
            severity: DiagnosticSeverity::Warn,
            summary: format!("XDG_RUNTIME_DIR unset; using fallback {dir}"),
            detail: Some(
                "Docked automatically applies this fallback for audio commands.".to_owned(),
            ),
        },
        (None, _) => AudioDiagnosticItem {
            check: "Runtime Environment".to_owned(),
            severity: if cfg!(target_os = "linux") {
                DiagnosticSeverity::Fail
            } else {
                DiagnosticSeverity::Info
            },
            summary: if cfg!(target_os = "linux") {
                "XDG_RUNTIME_DIR is unset and /run/user/<uid> was not found".to_owned()
            } else {
                "Audio diagnostics run on Linux PipeWire/WirePlumber installations".to_owned()
            },
            detail: None,
        },
    };
    let _ = writeln!(
        raw,
        "[{}] {}: {}",
        env_item.severity.badge_label(),
        env_item.check,
        env_item.summary
    );
    items.push(env_item);

    #[cfg(target_os = "linux")]
    append_linux_audio_diagnostics(&mut items, &mut raw).await;

    let log_path = write_diagnostics_log(&raw).await;
    AudioDiagnosticsReport {
        items,
        log_path,
        raw_log: raw,
    }
}

#[cfg(target_os = "linux")]
#[expect(
    clippy::too_many_lines,
    reason = "sequentially executes the read-only Linux audio diagnostic checks and appends them to the report"
)]
async fn append_linux_audio_diagnostics(items: &mut Vec<AudioDiagnosticItem>, raw: &mut String) {
    let mut saw_rtkit_notice = false;

    let has_wpctl = find_in_path("wpctl");
    let has_pw_play = find_in_path("pw-play");
    let has_paplay = find_in_path("paplay");
    let has_aplay = find_in_path("aplay");
    let has_pactl = find_in_path("pactl");

    let player_list: Vec<&str> = [
        has_pw_play.then_some("pw-play"),
        has_paplay.then_some("paplay"),
        has_aplay.then_some("aplay"),
    ]
    .into_iter()
    .flatten()
    .collect();

    let tools_item = if !has_wpctl {
        AudioDiagnosticItem {
            check: "Audio CLI Tools".to_owned(),
            severity: DiagnosticSeverity::Fail,
            summary: "wpctl not found in PATH (wireplumber package missing)".to_owned(),
            detail: Some(format!(
                "Players found: {}",
                if player_list.is_empty() {
                    "none".to_owned()
                } else {
                    player_list.join(", ")
                }
            )),
        }
    } else if player_list.is_empty() {
        AudioDiagnosticItem {
            check: "Audio CLI Tools".to_owned(),
            severity: DiagnosticSeverity::Warn,
            summary: "wpctl available, but no test player (pw-play/paplay/aplay) found".to_owned(),
            detail: (!has_pactl)
                .then(|| "pactl is not installed (optional; Docked uses wpctl).".to_owned()),
        }
    } else {
        AudioDiagnosticItem {
            check: "Audio CLI Tools".to_owned(),
            severity: DiagnosticSeverity::Pass,
            summary: format!("wpctl + {}", player_list.join(", ")),
            detail: (!has_pactl)
                .then(|| "pactl not installed (optional; Docked does not require it).".to_owned()),
        }
    };
    let _ = writeln!(
        raw,
        "[{}] {}: {}",
        tools_item.severity.badge_label(),
        tools_item.check,
        tools_item.summary
    );
    items.push(tools_item);

    // 2. User systemd services.
    let svc_res = run_linux_command_capture(
        "systemctl",
        &[
            "--user",
            "is-active",
            "pipewire",
            "pipewire-pulse",
            "wireplumber",
        ],
        DIAG_CMD_TIMEOUT,
    )
    .await;
    match svc_res {
        Ok(out) => {
            if is_benign_rtkit_message(&out.stderr) {
                saw_rtkit_notice = true;
            }
            let _ = writeln!(
                raw,
                "\n--- systemctl --user is-active ---\n{}\nstderr: {}",
                out.stdout.trim(),
                out.stderr.trim()
            );
            let names = ["pipewire", "pipewire-pulse", "wireplumber"];
            let states: Vec<String> = out.stdout.lines().map(|l| l.trim().to_owned()).collect();
            let pairs: Vec<String> = names
                .iter()
                .enumerate()
                .map(|(i, n)| format!("{n}={}", states.get(i).map_or("unknown", String::as_str)))
                .collect();
            let all_active = states.len() >= names.len()
                && states.iter().take(names.len()).all(|s| s == "active");
            items.push(AudioDiagnosticItem {
                check: "User Audio Services".to_owned(),
                severity: if all_active {
                    DiagnosticSeverity::Pass
                } else {
                    DiagnosticSeverity::Fail
                },
                summary: pairs.join(" • "),
                detail: (!all_active).then(|| {
                    "Use 'Restart Audio Stack' below to restart PipeWire & WirePlumber.".to_owned()
                }),
            });
        }
        Err(err) => {
            let _ = writeln!(raw, "\n--- systemctl --user is-active error ---\n{err}");
            items.push(AudioDiagnosticItem {
                check: "User Audio Services".to_owned(),
                severity: DiagnosticSeverity::Warn,
                summary: format!("Could not query systemd --user: {err}"),
                detail: None,
            });
        }
    }

    // 3. Hardware cards (`aplay -l`) vs PipeWire sinks (`wpctl status`).
    let aplay_out = run_linux_command_capture("aplay", &["-l"], DIAG_CMD_TIMEOUT).await;
    let hw_cards = match &aplay_out {
        Ok(out) => {
            if is_benign_rtkit_message(&out.stderr) {
                saw_rtkit_notice = true;
            }
            let _ = writeln!(
                raw,
                "\n--- aplay -l ---\n{}\nstderr: {}",
                out.stdout.trim(),
                out.stderr.trim()
            );
            parse_aplay_playback_cards(&out.stdout)
        }
        Err(err) => {
            let _ = writeln!(raw, "\n--- aplay -l error ---\n{err}");
            Vec::new()
        }
    };

    let wpctl_out = run_linux_command_capture("wpctl", &["status"], DIAG_CMD_TIMEOUT).await;
    match &wpctl_out {
        Ok(out) => {
            if is_benign_rtkit_message(&out.stderr) {
                saw_rtkit_notice = true;
            }
            let _ = writeln!(
                raw,
                "\n--- wpctl status ---\n{}\nstderr: {}",
                out.stdout.trim(),
                out.stderr.trim()
            );
            let sinks = parse_wpctl_sinks(&out.stdout);
            items.push(evaluate_hardware_vs_pipewire(
                &hw_cards,
                &sinks,
                &out.stdout,
            ));
        }
        Err(err) => {
            let _ = writeln!(raw, "\n--- wpctl status error ---\n{err}");
            items.push(AudioDiagnosticItem {
                check: "Hardware vs. PipeWire Sinks".to_owned(),
                severity: DiagnosticSeverity::Fail,
                summary: format!("wpctl status failed: {err}"),
                detail: None,
            });
        }
    }

    // 4. Competing lingering user sessions (read-only).
    let linger_users = tokio::task::spawn_blocking(read_linux_lingering_users)
        .await
        .unwrap_or_default();
    let _ = writeln!(
        raw,
        "\n--- /var/lib/systemd/linger ---\n{}",
        linger_users.join(", ")
    );
    items.push(analyze_lingering_users(&linger_users));

    // 5. HDMI/ALSA IEC958 switches (best-effort) + ELD files.
    let mut iec_off = Vec::new();
    let mut iec_total = 0_usize;
    for (card_num, _) in &hw_cards {
        let card_arg = card_num.to_string();
        if let Ok(out) =
            run_linux_command_capture("amixer", &["-c", &card_arg, "contents"], DIAG_CMD_TIMEOUT)
                .await
        {
            let switches = parse_iec958_switches(&out.stdout);
            for (name, is_on) in switches {
                iec_total += 1;
                if !is_on {
                    iec_off.push(format!("card {card_num}: {name}"));
                }
            }
        }
    }
    if iec_total > 0 {
        let _ = writeln!(
            raw,
            "\n--- IEC958 Playback Switches ---\ntotal={iec_total}, off={}",
            iec_off.join("; ")
        );
        items.push(if iec_off.is_empty() {
            AudioDiagnosticItem {
                check: "ALSA IEC958 Switches".to_owned(),
                severity: DiagnosticSeverity::Pass,
                summary: format!("All {iec_total} IEC958 playback switch(es) are ON"),
                detail: None,
            }
        } else {
            AudioDiagnosticItem {
                check: "ALSA IEC958 Switches".to_owned(),
                severity: DiagnosticSeverity::Warn,
                summary: format!("{} of {iec_total} IEC958 switch(es) are OFF", iec_off.len()),
                detail: Some(iec_off.join(", ")),
            }
        });
    }

    let eld_entries = tokio::task::spawn_blocking(read_linux_alsa_elds)
        .await
        .unwrap_or_default();
    if !eld_entries.is_empty() {
        let _ = writeln!(raw, "\n--- /proc/asound/card*/eld* ---");
        for (path, eld) in &eld_entries {
            let _ = writeln!(
                raw,
                "{path}: monitor_present={} eld_valid={} sad_count={} name={}",
                u8::from(eld.monitor_present),
                u8::from(eld.eld_valid),
                eld.sad_count,
                eld.monitor_name.as_deref().unwrap_or("")
            );
        }
        let valid_monitor = eld_entries
            .iter()
            .find(|(_, e)| e.monitor_present && e.eld_valid && e.sad_count > 0);
        let invalid_monitor = eld_entries
            .iter()
            .find(|(_, e)| e.monitor_present && (!e.eld_valid || e.sad_count == 0));

        let eld_item = if let Some((_, eld)) = valid_monitor {
            let name = eld.monitor_name.as_deref().unwrap_or("HDMI/DP receiver");
            AudioDiagnosticItem {
                check: "HDMI Audio ELD".to_owned(),
                severity: DiagnosticSeverity::Pass,
                summary: format!("{name} ready ({} audio descriptor(s))", eld.sad_count),
                detail: None,
            }
        } else if let Some((path, eld)) = invalid_monitor {
            AudioDiagnosticItem {
                check: "HDMI Audio ELD".to_owned(),
                severity: DiagnosticSeverity::Warn,
                summary: format!(
                    "HDMI display detected ({path}) with invalid/empty ELD (valid={}, sad_count={})",
                    eld.eld_valid, eld.sad_count
                ),
                detail: Some(
                    "Re-seating the HDMI cable or switching TV inputs can refresh EDID/ELD."
                        .to_owned(),
                ),
            }
        } else {
            AudioDiagnosticItem {
                check: "HDMI Audio ELD".to_owned(),
                severity: DiagnosticSeverity::Info,
                summary: "No connected HDMI/DP audio receiver reported in ALSA ELD".to_owned(),
                detail: None,
            }
        };
        items.push(eld_item);
    }

    // 6. Saved WirePlumber state directory.
    if let Some(wp_dir) = resolve_wireplumber_state_dir() {
        let wp_dir_clone = wp_dir.clone();
        let wp_state =
            tokio::task::spawn_blocking(move || inspect_wireplumber_state_dir(&wp_dir_clone))
                .await
                .unwrap_or_default();
        let _ = writeln!(
            raw,
            "\n--- WirePlumber State ({}) ---\ndefault-nodes={} stream-properties={} auto_null={}",
            wp_dir.display(),
            wp_state.has_default_nodes,
            wp_state.has_stream_properties,
            wp_state.has_auto_null
        );
        let wp_item = if wp_state.has_auto_null {
            AudioDiagnosticItem {
                check: "Saved WirePlumber State".to_owned(),
                severity: DiagnosticSeverity::Warn,
                summary: "Saved state references 'auto_null' (may force Dummy Output)".to_owned(),
                detail: Some(
                    "Use 'Reset WirePlumber State' below to back up and recreate clean defaults."
                        .to_owned(),
                ),
            }
        } else if wp_state.has_default_nodes || wp_state.has_stream_properties {
            AudioDiagnosticItem {
                check: "Saved WirePlumber State".to_owned(),
                severity: DiagnosticSeverity::Pass,
                summary: "Saved WirePlumber state looks clean (no auto_null)".to_owned(),
                detail: Some(wp_dir.display().to_string()),
            }
        } else {
            AudioDiagnosticItem {
                check: "Saved WirePlumber State".to_owned(),
                severity: DiagnosticSeverity::Info,
                summary: "No saved WirePlumber state overrides yet".to_owned(),
                detail: None,
            }
        };
        items.push(wp_item);
    }

    // 7. Benign rtkit notice.
    if saw_rtkit_notice {
        items.push(AudioDiagnosticItem {
            check: "RTKit Notice".to_owned(),
            severity: DiagnosticSeverity::Info,
            summary: "RTKit warning observed (benign on minimal Linux installs)".to_owned(),
            detail: Some("Missing rtkit does not prevent PipeWire audio playback.".to_owned()),
        });
    }
}

async fn write_diagnostics_log(contents: &str) -> Option<String> {
    let path = default_diagnostics_log_path();
    let data = contents.to_owned();
    let path_clone = path.clone();
    let ok = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        if let Some(parent) = path_clone.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path_clone, data)
    })
    .await
    .is_ok_and(|res| res.is_ok());
    ok.then(|| path.display().to_string())
}

#[cfg(target_os = "linux")]
fn read_linux_lingering_users() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/var/lib/systemd/linger") else {
        return Vec::new();
    };
    let mut users: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    users.sort();
    users
}

#[cfg(target_os = "linux")]
fn read_linux_alsa_elds() -> Vec<(String, AlsaEldInfo)> {
    let mut out = Vec::new();
    let Ok(cards) = std::fs::read_dir("/proc/asound") else {
        return out;
    };
    for card in cards.flatten() {
        let name = card.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || !card.path().is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(card.path()) else {
            continue;
        };
        for file in files.flatten() {
            let fname = file.file_name().to_string_lossy().into_owned();
            if !fname.starts_with("eld") {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(file.path()) {
                out.push((format!("{name}/{fname}"), parse_alsa_eld(&text)));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Safely restarts the current user's `PipeWire` / `WirePlumber` stack without root privileges
/// and waits briefly off the UI thread for sinks to re-register.
///
/// # Errors
///
/// Returns [`SystemError`] if `systemctl --user` is unavailable or fails.
pub async fn restart_audio_stack() -> Result<String, SystemError> {
    let _ = run_linux_command_timeout(
        "systemctl",
        &[
            "--user",
            "restart",
            "pipewire",
            "pipewire-pulse",
            "wireplumber",
        ],
        AUDIO_RESTART_TIMEOUT,
    )
    .await?;
    tokio::time::sleep(AUDIO_RESTART_SETTLE_DELAY).await;
    Ok("Audio stack restarted — refreshing devices".to_owned())
}

/// Safely backs up `~/.local/state/wireplumber` to a timestamped sibling directory (never
/// deleting outright), restarts `PipeWire` and `WirePlumber`, and waits briefly for sinks.
///
/// # Errors
///
/// Returns [`SystemError`] if renaming fails or restarting the user audio stack fails.
pub async fn reset_wireplumber_state() -> Result<String, SystemError> {
    let backup_name = if let Some(state_dir) = resolve_wireplumber_state_dir() {
        let dir_clone = state_dir.clone();
        tokio::task::spawn_blocking(move || -> std::io::Result<Option<String>> {
            if !dir_clone.exists() {
                return Ok(None);
            }
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let backup = dir_clone.with_file_name(format!("wireplumber.bak.{ts}"));
            std::fs::rename(&dir_clone, &backup)?;
            Ok(Some(backup.file_name().map_or_else(
                || "wireplumber.bak".to_owned(),
                |n| n.to_string_lossy().into_owned(),
            )))
        })
        .await
        .map_err(|err| SystemError::CommandFailed {
            command: "backup wireplumber state".to_owned(),
            stderr: err.to_string(),
        })?
        .map_err(SystemError::Io)?
    } else {
        None
    };

    let _ = restart_audio_stack().await?;
    Ok(match backup_name {
        Some(bak) => format!("WirePlumber state backed up to {bak} and audio stack restarted"),
        None => "No saved WirePlumber state found; audio stack restarted".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_wpctl_sinks_extracts_audio_sinks_and_default_marker() {
        let fixture = "\
PipeWire 'pipewire-0' [1.0.3]
Audio
 ├─ Devices:
 │      42. Built-in Audio
 ├─ Sinks:
 │  *   48. HDMI / DisplayPort Stereo [vol: 0.75]
 │      51. Built-in Audio Analog Stereo [vol: 0.50]
 ├─ Sources:
 │  *   52. Built-in Mic [vol: 1.00]
Video
";
        let sinks = parse_wpctl_sinks(fixture);
        assert_eq!(sinks.len(), 2);
        assert_eq!(sinks[0].id, 48);
        assert!(sinks[0].is_default);
        assert_eq!(sinks[0].name, "HDMI / DisplayPort Stereo");
        assert_eq!(sinks[1].id, 51);
        assert!(!sinks[1].is_default);
    }

    #[test]
    fn parse_wpctl_volume_handles_unmuted_and_muted() {
        assert_eq!(
            parse_wpctl_volume("Volume: 0.65\n"),
            Some(AudioVolume {
                percent: 65,
                muted: false,
            })
        );
        assert_eq!(
            parse_wpctl_volume("Volume: 0.40 [MUTED]\n"),
            Some(AudioVolume {
                percent: 40,
                muted: true,
            })
        );
    }

    #[test]
    fn generate_test_tone_wav_produces_valid_pcm_with_fade_envelope() {
        let wav = generate_test_tone_wav(48_000, 440.0, 0.25);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(wav.len(), 44 + 48_000 / 4 * 2);

        // First and last samples fade to zero to avoid audible clicks/pops.
        let first = i16::from_le_bytes([wav[44], wav[45]]);
        let last = i16::from_le_bytes([wav[wav.len() - 2], wav[wav.len() - 1]]);
        assert_eq!(first, 0);
        assert_eq!(last, 0);
    }

    #[test]
    fn parse_iec958_switches_detects_off_and_on_states() {
        let fixture = "\
numid=10,iface=MIXER,name='IEC958 Playback Switch'
  ; type=BOOLEAN,access=rw------,values=1
  : values=off
numid=15,iface=MIXER,name='IEC958 Playback Switch',index=1
  ; type=BOOLEAN,access=rw------,values=1
  : values=on
numid=20,iface=MIXER,name='Master Playback Switch'
  ; type=BOOLEAN,access=rw------,values=1
  : values=off
";
        let switches = parse_iec958_switches(fixture);
        assert_eq!(
            switches,
            vec![
                ("IEC958 Playback Switch".to_owned(), false),
                ("IEC958 Playback Switch #1".to_owned(), true),
            ]
        );
    }

    #[test]
    fn parse_alsa_eld_handles_valid_and_missing_monitors() {
        let valid = "\
monitor_present\t\t1
eld_valid\t\t1
monitor_name\t\tLiving Room TV
sad_count\t\t3
";
        let parsed = parse_alsa_eld(valid);
        assert!(parsed.monitor_present);
        assert!(parsed.eld_valid);
        assert_eq!(parsed.sad_count, 3);
        assert_eq!(parsed.monitor_name.as_deref(), Some("Living Room TV"));

        let missing = "monitor_present\t\t0\neld_valid\t\t0\nsad_count\t\t0\n";
        let parsed_missing = parse_alsa_eld(missing);
        assert!(!parsed_missing.monitor_present);
        assert!(!parsed_missing.eld_valid);
        assert_eq!(parsed_missing.sad_count, 0);
        assert_eq!(parsed_missing.monitor_name, None);
    }

    #[test]
    fn diagnostics_detect_auto_null_empty_sinks_and_wireplumber_state() {
        let wpctl_empty = "\
PipeWire 'pipewire-0' [1.2.7]
Audio
 ├─ Devices:
 ├─ Sinks:
 ├─ Settings
 │      Default Configured Devices:
 │              0. Audio/Sink    auto_null
Video
";
        assert_eq!(parse_wpctl_sinks(wpctl_empty), Vec::<AudioSink>::new());
        assert!(wpctl_has_auto_null_default(wpctl_empty));

        let cards = parse_aplay_playback_cards(
            "card 0: Generic [Generic Audio], device 0: HDMI 0 [HDMI 0]\n",
        );
        assert_eq!(cards.len(), 1);
        let hw_vs_pw = evaluate_hardware_vs_pipewire(&cards, &[], wpctl_empty);
        assert_eq!(hw_vs_pw.severity, DiagnosticSeverity::Fail);

        let unique = format!(
            "docked-wp-state-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("default-nodes"),
            "[default-nodes]\ndefault.configured.audio.sink=auto_null\n",
        )
        .unwrap();
        let state = inspect_wireplumber_state_dir(&dir);
        assert!(state.has_default_nodes);
        assert!(!state.has_stream_properties);
        assert!(state.has_auto_null);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(is_benign_rtkit_message(
            "RTKit error: org.freedesktop.DBus.Error.ServiceUnknown"
        ));
        assert!(!is_benign_rtkit_message("Permission denied"));

        let multi_linger = analyze_lingering_users(&["usera".to_owned(), "userb".to_owned()]);
        assert_eq!(multi_linger.severity, DiagnosticSeverity::Warn);
        let single_linger = analyze_lingering_users(&["usera".to_owned()]);
        assert_eq!(single_linger.severity, DiagnosticSeverity::Pass);
    }
}
