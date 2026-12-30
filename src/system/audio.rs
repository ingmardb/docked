//! `PipeWire` / `WirePlumber` audio sink switching and volume control via `wpctl`.

use crate::error::SystemError;
use crate::system::{run_linux_command, run_linux_command_timeout};

const TEST_TONE_SAMPLE_RATE: u32 = 48_000;
const TEST_TONE_FREQ_HZ: f32 = 523.25; // C5 — clear, pleasant chime on TV & laptop speakers.
const TEST_TONE_DURATION_SECS: f32 = 0.35;
const TEST_TONE_AMPLITUDE: f32 = 0.32;
const TEST_TONE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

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
}
