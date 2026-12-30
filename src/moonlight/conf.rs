//! Atomic `Moonlight.conf` synchronization preserving all unknown keys and paired hosts.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::config::{AppLanguage, StreamSettings};

/// Resolves `~/.config/Moonlight Game Streaming Project/Moonlight.conf` on Linux.
#[must_use]
pub fn default_moonlight_conf_path() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let base_dir = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|val| !val.is_empty())
            .map(PathBuf::from)
            .or_else(dirs::config_dir)?;
        Some(
            base_dir
                .join("Moonlight Game Streaming Project")
                .join("Moonlight.conf"),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Builds the exact `[General]` INI key/value pairs matching Moonlight Qt `StreamingPreferences::save`.
#[must_use]
pub fn moonlight_conf_entries(
    settings: &StreamSettings,
    display_mode: Option<(u32, u32, u32)>,
    language: AppLanguage,
) -> Vec<(&'static str, String)> {
    let (width, height, fps) = settings.resolve_video_mode(display_mode);
    let bitrate = settings.effective_bitrate_kbps_for(width, height, fps);

    vec![
        ("width", width.to_string()),
        ("height", height.to_string()),
        ("fps", fps.to_string()),
        ("bitrate", bitrate.to_string()),
        ("autoadjustbitrate", settings.auto_bitrate.to_string()),
        ("vsync", settings.enable_vsync.to_string()),
        ("framepacing", settings.frame_pacing.to_string()),
        ("hdr", settings.enable_hdr.to_string()),
        ("yuv444", settings.enable_yuv444.to_string()),
        ("gameopts", settings.game_optimizations.to_string()),
        (
            "showperfoverlay",
            settings.show_performance_overlay.to_string(),
        ),
        ("hostaudio", (!settings.mute_host_speakers).to_string()),
        ("muteonfocusloss", settings.mute_on_focus_loss.to_string()),
        ("quitAppAfter", settings.quit_app_after.to_string()),
        ("multicontroller", settings.multi_controller.to_string()),
        ("swapfacebuttons", settings.swap_face_buttons.to_string()),
        (
            "capturesyskeys",
            settings.capture_sys_keys.moonlight_conf_int().to_string(),
        ),
        // Moonlight Qt's `SER_ABSMOUSEMODE` key is literally `mouseacceleration`.
        (
            "mouseacceleration",
            settings.absolute_mouse_mode.to_string(),
        ),
        ("swapmousebuttons", settings.swap_mouse_buttons.to_string()),
        (
            "reversescroll",
            settings.reverse_scroll_direction.to_string(),
        ),
        ("abstouchmode", (!settings.touchscreen_trackpad).to_string()),
        ("backgroundgamepad", settings.background_gamepad.to_string()),
        ("keepawake", settings.keep_awake.to_string()),
        (
            "audiocfg",
            settings.audio_config.moonlight_conf_int().to_string(),
        ),
        (
            "videocfg",
            settings.video_codec.moonlight_conf_int().to_string(),
        ),
        (
            "videodec",
            settings.video_decoder.moonlight_conf_int().to_string(),
        ),
        (
            "windowmode",
            settings.display_mode.moonlight_conf_int().to_string(),
        ),
        ("language", language.moonlight_conf_int().to_string()),
    ]
}

/// Merges `entries` into the `[General]` section of `existing` `Moonlight.conf` text,
/// preserving all other sections (`[hosts]`, certificates, comments, and unknown keys).
#[must_use]
pub fn merge_moonlight_conf(existing: &str, entries: &[(&str, String)]) -> String {
    let mut output_lines: Vec<String> = Vec::new();
    let mut written_keys: HashSet<&str> = HashSet::with_capacity(entries.len());
    let mut seen_general = false;
    let mut in_general = false;

    for raw_line in existing.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_general {
                append_missing_entries(&mut output_lines, entries, &mut written_keys);
            }
            in_general = trimmed.eq_ignore_ascii_case("[General]");
            if in_general {
                seen_general = true;
            }
            output_lines.push(raw_line.to_owned());
            continue;
        }

        if in_general
            && !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && !trimmed.starts_with(';')
            && let Some((key, _)) = raw_line.split_once('=')
        {
            let key_trimmed = key.trim();
            if let Some(&(managed_key, ref value)) =
                entries.iter().find(|&&(k, _)| k == key_trimmed)
            {
                output_lines.push(format!("{managed_key}={value}"));
                written_keys.insert(managed_key);
                continue;
            }
        }

        output_lines.push(raw_line.to_owned());
    }

    if in_general {
        append_missing_entries(&mut output_lines, entries, &mut written_keys);
    } else if !seen_general {
        if !output_lines.is_empty() && !output_lines.last().is_some_and(String::is_empty) {
            output_lines.push(String::new());
        }
        output_lines.push("[General]".to_owned());
        append_missing_entries(&mut output_lines, entries, &mut written_keys);
    }

    let mut result = output_lines.join("\n");
    result.push('\n');
    result
}

fn append_missing_entries<'a>(
    output_lines: &mut Vec<String>,
    entries: &[(&'a str, String)],
    written_keys: &mut HashSet<&'a str>,
) {
    for &(key, ref value) in entries {
        if written_keys.insert(key) {
            output_lines.push(format!("{key}={value}"));
        }
    }
}

/// Atomically reads, merges, and writes `Moonlight.conf` without losing unknown keys or hosts.
///
/// # Errors
///
/// Returns an [`std::io::Error`] if directory creation, temp-file write, or atomic rename fails.
pub fn write_moonlight_conf_atomic(
    path: &Path,
    settings: &StreamSettings,
    display_mode: Option<(u32, u32, u32)>,
    language: AppLanguage,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let existing = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };

    let entries = moonlight_conf_entries(settings, display_mode, language);
    let merged = merge_moonlight_conf(&existing, &entries);

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Moonlight.conf");
    let tmp_path = path.with_file_name(format!("{file_name}.tmp.{}", std::process::id()));
    fs::write(&tmp_path, merged)?;
    fs::rename(&tmp_path, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        AudioConfig, CaptureSysKeysMode, DisplayMode, FrameRate, Resolution, VideoCodec,
        VideoDecoder,
    };
    use crate::moonlight::build_stream_args_with_display;

    #[test]
    fn merge_moonlight_conf_preserves_unknown_keys_and_hosts_section() {
        let existing = "\
[General]
certificate=@ByteArray(SECRET_CERT)
width=1280
height=720
customUnknownKey=keep-me

[hosts]
size=1
1\\hostname=GamingPC
";
        let settings = StreamSettings {
            resolution: Resolution::P4k,
            fps: FrameRate::Fps120,
            bitrate_kbps: 80_000,
            video_codec: VideoCodec::Av1,
            video_decoder: VideoDecoder::Hardware,
            display_mode: DisplayMode::Fullscreen,
            enable_hdr: true,
            enable_yuv444: true,
            mute_host_speakers: true,
            absolute_mouse_mode: true,
            touchscreen_trackpad: true,
            capture_sys_keys: CaptureSysKeysMode::Always,
            audio_config: AudioConfig::Surround71,
            ..StreamSettings::default()
        };

        let entries = moonlight_conf_entries(&settings, None, AppLanguage::Dutch);
        let merged = merge_moonlight_conf(existing, &entries);

        assert!(merged.contains("certificate=@ByteArray(SECRET_CERT)"));
        assert!(merged.contains("customUnknownKey=keep-me"));
        assert!(merged.contains("[hosts]\nsize=1\n1\\hostname=GamingPC"));
        assert!(merged.contains("width=3840"));
        assert!(merged.contains("height=2160"));
        assert!(merged.contains("fps=120"));
        assert!(merged.contains("bitrate=80000"));
        assert!(merged.contains("videocfg=4")); // AV1 == 4 in Moonlight Qt
        assert!(merged.contains("videodec=1")); // Hardware == 1
        assert!(merged.contains("windowmode=0")); // Fullscreen == 0
        assert!(merged.contains("language=13")); // Dutch == 13 in Moonlight Qt
        assert!(merged.contains("hdr=true"));
        assert!(merged.contains("yuv444=true"));
        assert!(merged.contains("hostaudio=false")); // mute_host_speakers == true
        assert!(merged.contains("mouseacceleration=true")); // absolute_mouse_mode == true
        assert!(merged.contains("abstouchmode=false")); // touchscreen_trackpad == true
        assert!(merged.contains("capturesyskeys=2")); // Always == 2
        assert!(merged.contains("audiocfg=2")); // 7.1 == 2

        // Verify CLI args agree 1-to-1 with Moonlight.conf (zero conflicting overrides).
        let cli = build_stream_args_with_display("192.168.1.42", "Desktop", &settings, None);
        assert!(cli.contains(&"--hdr".to_owned()));
        assert!(cli.contains(&"--yuv444".to_owned()));
        assert!(cli.contains(&"--no-audio-on-host".to_owned()));
        assert!(cli.contains(&"--absolute-mouse".to_owned()));
        assert!(cli.contains(&"--touchscreen-trackpad".to_owned()));
        assert!(cli.contains(&"AV1".to_owned()));
        assert!(cli.contains(&"hardware".to_owned()));
        assert!(cli.contains(&"fullscreen".to_owned()));
        assert!(cli.contains(&"always".to_owned()));
    }
}
