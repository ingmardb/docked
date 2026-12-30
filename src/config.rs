//! Persistent launcher configuration types, host/stream settings, and TOML serialization.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::ConfigError;

/// Default number of tile columns shown in the main library grid.
pub const DEFAULT_GRID_COLUMNS: usize = 4;

/// Minimum allowed number of tile columns in the main library grid.
pub const MIN_GRID_COLUMNS: usize = 1;

/// Maximum allowed number of tile columns in the main library grid.
pub const MAX_GRID_COLUMNS: usize = 8;

/// Default Moonlight binary name resolved via `PATH`.
pub const DEFAULT_MOONLIGHT_BIN: &str = "moonlight";

/// Default stream bitrate in kbps (20 Mbps).
pub const DEFAULT_BITRATE_KBPS: u32 = 20_000;

/// Minimum allowed stream bitrate in kbps (5 Mbps).
pub const MIN_BITRATE_KBPS: u32 = 5_000;

/// Maximum allowed stream bitrate in kbps (150 Mbps).
pub const MAX_BITRATE_KBPS: u32 = 150_000;

/// Increment step when adjusting bitrate with a controller (5 Mbps).
pub const BITRATE_STEP_KBPS: u32 = 5_000;

/// User-configurable UI zoom multiplier applied on top of viewport-height 10-foot scaling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UiScale {
    /// 85% scale (denser layout).
    #[serde(rename = "85")]
    Scale85,
    /// 100% scale (default 10-foot sizing).
    #[default]
    #[serde(rename = "100")]
    Scale100,
    /// 115% scale (larger couch text).
    #[serde(rename = "115")]
    Scale115,
    /// 125% scale (extra large).
    #[serde(rename = "125")]
    Scale125,
    /// 140% scale (maximum readability).
    #[serde(rename = "140")]
    Scale140,
}

impl UiScale {
    /// Advances to the next UI scale preset.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Scale85 => Self::Scale100,
            Self::Scale100 => Self::Scale115,
            Self::Scale115 => Self::Scale125,
            Self::Scale125 => Self::Scale140,
            Self::Scale140 => Self::Scale85,
        }
    }

    /// Moves to the previous UI scale preset.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Scale85 => Self::Scale140,
            Self::Scale100 => Self::Scale85,
            Self::Scale115 => Self::Scale100,
            Self::Scale125 => Self::Scale115,
            Self::Scale140 => Self::Scale125,
        }
    }

    /// Multiplicative factor applied on top of viewport-height scaling.
    #[must_use]
    pub const fn multiplier(self) -> f32 {
        match self {
            Self::Scale85 => 0.85,
            Self::Scale100 => 1.0,
            Self::Scale115 => 1.15,
            Self::Scale125 => 1.25,
            Self::Scale140 => 1.40,
        }
    }

    /// Human-readable percentage label shown in Settings.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Scale85 => "85%",
            Self::Scale100 => "100%",
            Self::Scale115 => "115%",
            Self::Scale125 => "125%",
            Self::Scale140 => "140%",
        }
    }
}

/// Supported Moonlight stream resolutions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Resolution {
    /// 1280x720 (720p).
    #[serde(rename = "720p")]
    P720,
    /// 1920x1080 (1080p).
    #[default]
    #[serde(rename = "1080p")]
    P1080,
    /// 2560x1440 (1440p).
    #[serde(rename = "1440p")]
    P1440,
    /// 3840x2160 (4K).
    #[serde(rename = "4k")]
    P4k,
    /// Match the active client display resolution.
    #[serde(rename = "match_display")]
    MatchDisplay,
    /// User-defined custom `WxH` resolution.
    #[serde(rename = "custom")]
    Custom,
}

impl Resolution {
    /// Advances to the next resolution preset.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::P720 => Self::P1080,
            Self::P1080 => Self::P1440,
            Self::P1440 => Self::P4k,
            Self::P4k => Self::MatchDisplay,
            Self::MatchDisplay => Self::Custom,
            Self::Custom => Self::P720,
        }
    }

    /// Moves to the previous resolution preset.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::P720 => Self::Custom,
            Self::P1080 => Self::P720,
            Self::P1440 => Self::P1080,
            Self::P4k => Self::P1440,
            Self::MatchDisplay => Self::P4k,
            Self::Custom => Self::MatchDisplay,
        }
    }

    /// Human-readable label shown in the UI.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::P720 => "720p",
            Self::P1080 => "1080p",
            Self::P1440 => "1440p",
            Self::P4k => "4K",
            Self::MatchDisplay => "Match Display",
            Self::Custom => "Custom",
        }
    }

    /// Fixed pixel dimensions for preset resolutions (`None` for `MatchDisplay` / `Custom`).
    #[must_use]
    pub const fn fixed_dimensions(self) -> Option<(u32, u32)> {
        match self {
            Self::P720 => Some((1280, 720)),
            Self::P1080 => Some((1920, 1080)),
            Self::P1440 => Some((2560, 1440)),
            Self::P4k => Some((3840, 2160)),
            Self::MatchDisplay | Self::Custom => None,
        }
    }

    /// Value passed to `moonlight stream --resolution <WxH>` for fixed presets.
    #[must_use]
    pub const fn moonlight_arg(self) -> &'static str {
        match self {
            Self::P720 => "1280x720",
            Self::P1080 | Self::MatchDisplay | Self::Custom => "1920x1080",
            Self::P1440 => "2560x1440",
            Self::P4k => "3840x2160",
        }
    }
}

/// Supported Moonlight stream frame rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FrameRate {
    /// 30 frames per second.
    #[serde(rename = "30")]
    Fps30,
    /// 60 frames per second.
    #[default]
    #[serde(rename = "60")]
    Fps60,
    /// 90 frames per second.
    #[serde(rename = "90")]
    Fps90,
    /// 120 frames per second.
    #[serde(rename = "120")]
    Fps120,
    /// 144 frames per second.
    #[serde(rename = "144")]
    Fps144,
    /// Match the active client display refresh rate.
    #[serde(rename = "match_display")]
    MatchDisplay,
}

impl FrameRate {
    /// Advances to the next frame rate preset.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Fps30 => Self::Fps60,
            Self::Fps60 => Self::Fps90,
            Self::Fps90 => Self::Fps120,
            Self::Fps120 => Self::Fps144,
            Self::Fps144 => Self::MatchDisplay,
            Self::MatchDisplay => Self::Fps30,
        }
    }

    /// Moves to the previous frame rate preset.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Fps30 => Self::MatchDisplay,
            Self::Fps60 => Self::Fps30,
            Self::Fps90 => Self::Fps60,
            Self::Fps120 => Self::Fps90,
            Self::Fps144 => Self::Fps120,
            Self::MatchDisplay => Self::Fps144,
        }
    }

    /// Numeric FPS value passed to `moonlight stream --fps` (defaults to `60` for `MatchDisplay`).
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        match self {
            Self::Fps30 => 30,
            Self::Fps60 | Self::MatchDisplay => 60,
            Self::Fps90 => 90,
            Self::Fps120 => 120,
            Self::Fps144 => 144,
        }
    }

    /// Human-readable label shown in the UI.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fps30 => "30 FPS",
            Self::Fps60 => "60 FPS",
            Self::Fps90 => "90 FPS",
            Self::Fps120 => "120 FPS",
            Self::Fps144 => "144 FPS",
            Self::MatchDisplay => "Match Display",
        }
    }
}

/// Supported Moonlight video codecs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VideoCodec {
    /// Let Moonlight choose automatically.
    #[default]
    #[serde(rename = "auto")]
    Auto,
    /// `H.264` (AVC).
    #[serde(rename = "h264")]
    H264,
    /// `HEVC` (H.265).
    #[serde(rename = "hevc")]
    Hevc,
    /// `AV1`.
    #[serde(rename = "av1")]
    Av1,
}

impl VideoCodec {
    /// Advances to the next video codec option.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Auto => Self::H264,
            Self::H264 => Self::Hevc,
            Self::Hevc => Self::Av1,
            Self::Av1 => Self::Auto,
        }
    }

    /// Moves to the previous video codec option.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Auto => Self::Av1,
            Self::H264 => Self::Auto,
            Self::Hevc => Self::H264,
            Self::Av1 => Self::Hevc,
        }
    }

    /// Human-readable label shown in the UI.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
        }
    }

    /// Value passed to `moonlight stream --video-codec`.
    #[must_use]
    pub const fn moonlight_arg(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
        }
    }

    /// Integer enum value stored under `videocfg` in `Moonlight.conf` (`VCC_*`).
    #[must_use]
    pub const fn moonlight_conf_int(self) -> i32 {
        match self {
            Self::Auto => 0,
            Self::H264 => 1,
            Self::Hevc => 2,
            // Value 3 is `VCC_FORCE_HEVC_HDR_DEPRECATED` in Moonlight Qt.
            Self::Av1 => 4,
        }
    }
}

/// Supported Moonlight video decoder selection modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoDecoder {
    /// Let Moonlight select hardware or software automatically.
    #[default]
    Auto,
    /// Force hardware video decoding.
    Hardware,
    /// Force software video decoding.
    Software,
}

impl VideoDecoder {
    /// Advances to the next decoder selection.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Auto => Self::Hardware,
            Self::Hardware => Self::Software,
            Self::Software => Self::Auto,
        }
    }

    /// Moves to the previous decoder selection.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Auto => Self::Software,
            Self::Hardware => Self::Auto,
            Self::Software => Self::Hardware,
        }
    }

    /// Human-readable label shown in the UI.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Hardware => "Hardware",
            Self::Software => "Software",
        }
    }

    /// Value passed to `moonlight stream --video-decoder`.
    #[must_use]
    pub const fn moonlight_arg(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Hardware => "hardware",
            Self::Software => "software",
        }
    }

    /// Integer enum value stored under `videodec` in `Moonlight.conf` (`VDS_*`).
    #[must_use]
    pub const fn moonlight_conf_int(self) -> i32 {
        match self {
            Self::Auto => 0,
            Self::Hardware => 1,
            Self::Software => 2,
        }
    }
}

/// Supported Moonlight stream window/display modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DisplayMode {
    /// Exclusive fullscreen.
    Fullscreen,
    /// Borderless fullscreen desktop (recommended on Wayland).
    #[default]
    Borderless,
    /// Windowed mode.
    Windowed,
}

impl DisplayMode {
    /// Advances to the next display mode.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Fullscreen => Self::Borderless,
            Self::Borderless => Self::Windowed,
            Self::Windowed => Self::Fullscreen,
        }
    }

    /// Moves to the previous display mode.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Fullscreen => Self::Windowed,
            Self::Borderless => Self::Fullscreen,
            Self::Windowed => Self::Borderless,
        }
    }

    /// Human-readable label shown in the UI.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fullscreen => "Fullscreen",
            Self::Borderless => "Borderless",
            Self::Windowed => "Windowed",
        }
    }

    /// Value passed to `moonlight stream --display-mode`.
    #[must_use]
    pub const fn moonlight_arg(self) -> &'static str {
        match self {
            Self::Fullscreen => "fullscreen",
            Self::Borderless => "borderless",
            Self::Windowed => "windowed",
        }
    }

    /// Integer enum value stored under `windowmode` in `Moonlight.conf` (`WM_*`).
    #[must_use]
    pub const fn moonlight_conf_int(self) -> i32 {
        match self {
            Self::Fullscreen => 0,
            Self::Borderless => 1,
            Self::Windowed => 2,
        }
    }
}

/// Supported Moonlight system keyboard shortcut capture modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptureSysKeysMode {
    /// Do not capture system shortcuts.
    #[default]
    Never,
    /// Capture system shortcuts only in fullscreen mode.
    Fullscreen,
    /// Always capture system shortcuts while streaming.
    Always,
}

impl CaptureSysKeysMode {
    /// Advances to the next capture mode.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Never => Self::Fullscreen,
            Self::Fullscreen => Self::Always,
            Self::Always => Self::Never,
        }
    }

    /// Moves to the previous capture mode.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Never => Self::Always,
            Self::Fullscreen => Self::Never,
            Self::Always => Self::Fullscreen,
        }
    }

    /// Human-readable label shown in the UI.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Never => "Never",
            Self::Fullscreen => "Fullscreen Only",
            Self::Always => "Always",
        }
    }

    /// Value passed to `moonlight stream --capture-system-keys`.
    #[must_use]
    pub const fn moonlight_arg(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Fullscreen => "fullscreen",
            Self::Always => "always",
        }
    }

    /// Integer enum value stored under `capturesyskeys` in `Moonlight.conf` (`CSK_*`).
    #[must_use]
    pub const fn moonlight_conf_int(self) -> i32 {
        match self {
            Self::Never => 0,
            Self::Fullscreen => 1,
            Self::Always => 2,
        }
    }
}

/// Supported Moonlight audio channel layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AudioConfig {
    /// 2.0 Stereo.
    #[default]
    #[serde(rename = "stereo")]
    Stereo,
    /// 5.1 Surround.
    #[serde(rename = "5.1")]
    Surround51,
    /// 7.1 Surround.
    #[serde(rename = "7.1")]
    Surround71,
}

impl AudioConfig {
    /// Advances to the next audio layout option.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Stereo => Self::Surround51,
            Self::Surround51 => Self::Surround71,
            Self::Surround71 => Self::Stereo,
        }
    }

    /// Moves to the previous audio layout option.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Stereo => Self::Surround71,
            Self::Surround51 => Self::Stereo,
            Self::Surround71 => Self::Surround51,
        }
    }

    /// Human-readable label shown in the UI.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stereo => "Stereo",
            Self::Surround51 => "5.1 Surround",
            Self::Surround71 => "7.1 Surround",
        }
    }

    /// Value passed to `moonlight stream --audio-config`.
    #[must_use]
    pub const fn moonlight_arg(self) -> &'static str {
        match self {
            Self::Stereo => "stereo",
            Self::Surround51 => "5.1-surround",
            Self::Surround71 => "7.1-surround",
        }
    }

    /// Integer enum value stored under `audiocfg` in `Moonlight.conf` (`AC_*`).
    #[must_use]
    pub const fn moonlight_conf_int(self) -> i32 {
        match self {
            Self::Stereo => 0,
            Self::Surround51 => 1,
            Self::Surround71 => 2,
        }
    }
}

/// Computes Moonlight Qt's recommended video bitrate in kbps for the given resolution, FPS,
/// and YUV 4:4:4 mode (matching `StreamingPreferences::getDefaultBitrate`).
#[must_use]
pub fn recommended_bitrate_kbps(width: u32, height: u32, fps: u32, yuv444: bool) -> u32 {
    const RES_TABLE: [(u64, f32); 6] = [
        (640 * 360, 1.0),
        (854 * 480, 2.0),
        (1280 * 720, 5.0),
        (1920 * 1080, 10.0),
        (2560 * 1440, 20.0),
        (3840 * 2160, 40.0),
    ];

    #[expect(
        clippy::cast_precision_loss,
        reason = "fps is a small positive integer"
    )]
    let fps_f = fps.max(1) as f32;
    let frame_rate_factor = if fps <= 60 {
        fps_f / 30.0
    } else {
        ((fps_f / 60.0).sqrt() * 60.0) / 30.0
    };

    let pixels = u64::from(width.max(1)).saturating_mul(u64::from(height.max(1)));
    let mut resolution_factor = RES_TABLE[RES_TABLE.len() - 1].1;
    for (idx, &(table_px, factor)) in RES_TABLE.iter().enumerate() {
        if pixels == table_px {
            resolution_factor = factor;
            break;
        }
        if pixels < table_px {
            if idx == 0 {
                resolution_factor = factor;
            } else {
                let (prev_px, prev_factor) = RES_TABLE[idx - 1];
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "pixel counts up to 8K fit cleanly in f32 interpolation"
                )]
                let frac = (pixels - prev_px) as f32 / (table_px - prev_px) as f32;
                resolution_factor = frac * (factor - prev_factor) + prev_factor;
            }
            break;
        }
    }

    if yuv444 {
        resolution_factor *= 2.0;
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "positive bitrate product rounded to kbps and clamped"
    )]
    let kbps = (resolution_factor * frame_rate_factor).round() as u32 * 1000;
    kbps.clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS)
}

/// Global or resolved Moonlight streaming parameters mapped 1-to-1 to `Moonlight.conf` and
/// `moonlight stream` CLI flags.
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors Moonlight Qt StreamingPreferences boolean toggles 1-to-1"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamSettings {
    /// Output stream resolution preset.
    pub resolution: Resolution,
    /// Custom stream width in pixels (used when `resolution == Resolution::Custom`).
    pub custom_width: u32,
    /// Custom stream height in pixels (used when `resolution == Resolution::Custom`).
    pub custom_height: u32,
    /// Target stream frame rate preset.
    pub fps: FrameRate,
    /// Automatically calculate recommended bitrate from resolution, FPS, and YUV 4:4:4.
    pub auto_bitrate: bool,
    /// Target video bitrate in kbps (used when `auto_bitrate == false`).
    pub bitrate_kbps: u32,
    /// Preferred video codec.
    pub video_codec: VideoCodec,
    /// Preferred video decoder (`Auto`, `Hardware`, `Software`).
    pub video_decoder: VideoDecoder,
    /// Stream window/display mode (`Fullscreen`, `Borderless`, `Windowed`).
    pub display_mode: DisplayMode,
    /// Enable HDR video streaming.
    pub enable_hdr: bool,
    /// Enable YUV 4:4:4 chroma sampling (if supported by host and decoder).
    pub enable_yuv444: bool,
    /// Enable V-Sync on the client display.
    pub enable_vsync: bool,
    /// Enable frame pacing for smoother frame delivery.
    pub frame_pacing: bool,
    /// Allow host PC to optimize game settings for streaming.
    pub game_optimizations: bool,
    /// Show Moonlight's real-time performance & latency overlay.
    pub show_performance_overlay: bool,
    /// Audio channel layout.
    pub audio_config: AudioConfig,
    /// Mute host PC speakers while streaming (`true` => `--no-audio-on-host` / `hostaudio=false`).
    pub mute_host_speakers: bool,
    /// Mute stream audio when Moonlight loses window focus.
    pub mute_on_focus_loss: bool,
    /// Quit the running app on the host PC after ending the stream.
    pub quit_app_after: bool,
    /// Enable multiple controller support.
    pub multi_controller: bool,
    /// Swap A/B and X/Y gamepad face buttons (Nintendo-style).
    pub swap_face_buttons: bool,
    /// Capture system keyboard shortcuts (`Alt+Tab`, `Meta`, etc.).
    pub capture_sys_keys: CaptureSysKeysMode,
    /// Optimize mouse for remote desktop (absolute mouse coordinates).
    pub absolute_mouse_mode: bool,
    /// Swap left and right mouse buttons.
    pub swap_mouse_buttons: bool,
    /// Invert mouse scroll wheel direction.
    pub reverse_scroll_direction: bool,
    /// Use touchscreen as a relative trackpad instead of absolute touch.
    pub touchscreen_trackpad: bool,
    /// Process gamepad input even when Moonlight is not focused.
    pub background_gamepad: bool,
    /// Prevent display sleep while streaming.
    pub keep_awake: bool,
}

impl Default for StreamSettings {
    fn default() -> Self {
        Self {
            resolution: Resolution::default(),
            custom_width: 1920,
            custom_height: 1080,
            fps: FrameRate::default(),
            auto_bitrate: false,
            bitrate_kbps: DEFAULT_BITRATE_KBPS,
            video_codec: VideoCodec::default(),
            video_decoder: VideoDecoder::default(),
            display_mode: DisplayMode::default(),
            enable_hdr: false,
            enable_yuv444: false,
            enable_vsync: true,
            frame_pacing: false,
            game_optimizations: true,
            show_performance_overlay: false,
            audio_config: AudioConfig::default(),
            mute_host_speakers: true,
            mute_on_focus_loss: false,
            quit_app_after: false,
            multi_controller: true,
            swap_face_buttons: false,
            capture_sys_keys: CaptureSysKeysMode::default(),
            absolute_mouse_mode: false,
            swap_mouse_buttons: false,
            reverse_scroll_direction: false,
            touchscreen_trackpad: false,
            background_gamepad: false,
            keep_awake: true,
        }
    }
}

impl StreamSettings {
    /// Resolves `(width, height, fps)` using `display_mode` when `MatchDisplay` is selected.
    #[must_use]
    pub fn resolve_video_mode(&self, display_mode: Option<(u32, u32, u32)>) -> (u32, u32, u32) {
        let (width, height) = match self.resolution {
            Resolution::MatchDisplay => display_mode.map_or((1920, 1080), |(w, h, _)| (w, h)),
            Resolution::Custom => (
                self.custom_width.clamp(320, 7680),
                self.custom_height.clamp(240, 4320),
            ),
            preset => preset.fixed_dimensions().unwrap_or((1920, 1080)),
        };
        let fps = match self.fps {
            FrameRate::MatchDisplay => display_mode.map_or(60, |(_, _, hz)| hz.clamp(10, 480)),
            preset => preset.as_u32(),
        };
        (width, height, fps)
    }

    /// Returns [`Self::bitrate_kbps`] clamped to [`MIN_BITRATE_KBPS`]..=[`MAX_BITRATE_KBPS`],
    /// or the recommended bitrate when [`Self::auto_bitrate`] is enabled.
    #[must_use]
    pub fn effective_bitrate_kbps(&self) -> u32 {
        let (w, h, fps) = self.resolve_video_mode(None);
        self.effective_bitrate_kbps_for(w, h, fps)
    }

    /// Returns the effective bitrate in kbps for a specific resolved `(width, height, fps)`.
    #[must_use]
    pub fn effective_bitrate_kbps_for(&self, width: u32, height: u32, fps: u32) -> u32 {
        if self.auto_bitrate {
            recommended_bitrate_kbps(width, height, fps, self.enable_yuv444)
        } else {
            self.bitrate_kbps.clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS)
        }
    }

    /// Increases manual bitrate by [`BITRATE_STEP_KBPS`], disabling auto-bitrate.
    pub fn increase_bitrate(&mut self) {
        let base = self.effective_bitrate_kbps();
        self.auto_bitrate = false;
        self.bitrate_kbps = base.saturating_add(BITRATE_STEP_KBPS).min(MAX_BITRATE_KBPS);
    }

    /// Decreases manual bitrate by [`BITRATE_STEP_KBPS`], disabling auto-bitrate.
    pub fn decrease_bitrate(&mut self) {
        let base = self.effective_bitrate_kbps();
        self.auto_bitrate = false;
        self.bitrate_kbps = base.saturating_sub(BITRATE_STEP_KBPS).max(MIN_BITRATE_KBPS);
    }

    /// Resolves effective stream settings by applying optional per-host overrides.
    #[must_use]
    pub fn with_override(&self, overrides: &StreamSettingsOverride) -> Self {
        Self {
            resolution: overrides.resolution.unwrap_or(self.resolution),
            fps: overrides.fps.unwrap_or(self.fps),
            bitrate_kbps: overrides.bitrate_kbps.unwrap_or(self.bitrate_kbps),
            video_codec: overrides.video_codec.unwrap_or(self.video_codec),
            audio_config: overrides.audio_config.unwrap_or(self.audio_config),
            ..*self
        }
    }
}

/// Optional per-host overrides for [`StreamSettings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamSettingsOverride {
    /// Optional resolution override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    /// Optional frame rate override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<FrameRate>,
    /// Optional bitrate override in kbps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    /// Optional video codec override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<VideoCodec>,
    /// Optional audio configuration override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_config: Option<AudioConfig>,
}

/// Configuration for a single Moonlight/Sunshine streaming host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostConfig {
    /// Stable unique identifier for this host.
    pub id: String,
    /// Display name shown in the UI.
    pub name: String,
    /// IP address or hostname.
    pub address: String,
    /// Stable GameStream/Sunshine `<uniqueid>` UUID learned from `/serverinfo` (used to
    /// deduplicate mDNS discoveries and auto-update stored IPs across DHCP changes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unique_id: Option<String>,
    /// Optional MAC address for Wake-on-LAN (`AA:BB:CC:DD:EE:FF` or `AA-BB-CC-DD-EE-FF`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_address: Option<String>,
    /// Send a Wake-on-LAN magic packet automatically when the launcher starts.
    #[serde(default)]
    pub auto_wol_on_boot: bool,
    /// Optional shell command executed to shut down this host PC remotely (e.g.
    /// `ssh user@192.168.1.42 "shutdown /s /t 0"` or `ssh user@host "sudo poweroff"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shutdown_command: Option<String>,
    /// Optional per-host stream setting overrides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_override: Option<StreamSettingsOverride>,
}

impl HostConfig {
    /// Creates a new [`HostConfig`] with no MAC address and default stream settings.
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>, address: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            address: address.into(),
            unique_id: None,
            mac_address: None,
            auto_wol_on_boot: false,
            shutdown_command: None,
            stream_override: None,
        }
    }

    /// Resolves the effective [`StreamSettings`] for this host.
    #[must_use]
    pub fn effective_stream_settings(&self, global: &StreamSettings) -> StreamSettings {
        match &self.stream_override {
            Some(overrides) => global.with_override(overrides),
            None => *global,
        }
    }
}

/// Prompt glyph style shown across the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GlyphStyle {
    /// Automatically match the active controller (`PlayStation` vs `Xbox`, or `Keyboard` when none).
    #[default]
    Auto,
    /// Always display `PlayStation` glyphs (`[×]`, `[○]`, `[□]`, `[△]`, `[L1]`, `[R1]`, `[Options]`).
    #[serde(rename = "playstation")]
    PlayStation,
    /// Always display Xbox glyphs (`[A]`, `[B]`, `[X]`, `[Y]`, `[LB]`, `[RB]`, `[Menu]`).
    Xbox,
    /// Always display Keyboard keycap prompts (`[Enter]`, `[Esc]`, `[F1]`, `[F2]`).
    Keyboard,
}

impl GlyphStyle {
    /// Advances to the next glyph style option.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Auto => Self::PlayStation,
            Self::PlayStation => Self::Xbox,
            Self::Xbox => Self::Keyboard,
            Self::Keyboard => Self::Auto,
        }
    }

    /// Moves to the previous glyph style option.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Auto => Self::Keyboard,
            Self::PlayStation => Self::Auto,
            Self::Xbox => Self::PlayStation,
            Self::Keyboard => Self::Xbox,
        }
    }

    /// Human-readable label shown in Settings -> Controllers & Bluetooth.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::PlayStation => "PlayStation",
            Self::Xbox => "Xbox",
            Self::Keyboard => "Keyboard",
        }
    }
}

/// Serializable controller buttons supported for remapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerButton {
    /// Bottom face button (Xbox A / `PlayStation` Cross).
    South,
    /// Right face button (Xbox B / `PlayStation` Circle).
    East,
    /// Left face button (Xbox X / `PlayStation` Square).
    West,
    /// Top face button (Xbox Y / `PlayStation` Triangle).
    North,
    /// Left shoulder bumper (LB / L1).
    LeftBumper,
    /// Right shoulder bumper (RB / R1).
    RightBumper,
    /// Left analog/digital trigger (LT / L2).
    LeftTrigger,
    /// Right analog/digital trigger (RT / R2).
    RightTrigger,
    /// Start / Menu / Options button.
    Start,
    /// Select / View / Share button.
    Select,
    /// Left stick click (L3).
    LeftThumb,
    /// Right stick click (R3).
    RightThumb,
}

impl ControllerButton {
    /// Converts a `gilrs::Button` into a bindable [`ControllerButton`], if supported.
    #[must_use]
    pub const fn from_gilrs(button: gilrs::Button) -> Option<Self> {
        match button {
            gilrs::Button::South => Some(Self::South),
            gilrs::Button::East => Some(Self::East),
            gilrs::Button::West => Some(Self::West),
            gilrs::Button::North => Some(Self::North),
            gilrs::Button::LeftTrigger => Some(Self::LeftBumper),
            gilrs::Button::RightTrigger => Some(Self::RightBumper),
            gilrs::Button::LeftTrigger2 => Some(Self::LeftTrigger),
            gilrs::Button::RightTrigger2 => Some(Self::RightTrigger),
            gilrs::Button::Start => Some(Self::Start),
            gilrs::Button::Select => Some(Self::Select),
            gilrs::Button::LeftThumb => Some(Self::LeftThumb),
            gilrs::Button::RightThumb => Some(Self::RightThumb),
            _ => None,
        }
    }
}

/// Logical launcher actions that can be remapped to any [`ControllerButton`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BindableAction {
    /// Confirm / Select / Launch.
    Confirm,
    /// Back / Cancel / Close overlay.
    Back,
    /// Context action on tiles (Host Settings / Manage Addon).
    ContextMenu,
    /// Toggle the Addons sidebar.
    OpenAddons,
    /// Toggle the Settings sidebar.
    OpenSettings,
    /// Delete character in the On-Screen Keyboard.
    OskBackspace,
    /// Insert space in the On-Screen Keyboard.
    OskSpace,
    /// Cycle character layer in the On-Screen Keyboard.
    OskNextLayer,
    /// Submit text in the On-Screen Keyboard.
    OskSubmit,
}

impl BindableAction {
    /// Ordered list of all logical actions.
    pub const ALL: [Self; 9] = [
        Self::Confirm,
        Self::Back,
        Self::ContextMenu,
        Self::OpenAddons,
        Self::OpenSettings,
        Self::OskBackspace,
        Self::OskSpace,
        Self::OskNextLayer,
        Self::OskSubmit,
    ];

    /// Subset of actions exposed for user remapping (`OpenSettings` and `OpenAddons` stay
    /// strictly bound to `Options`/`Menu` and `Share`/`View` with zero duplicates).
    pub const REMAPPABLE: [Self; 7] = [
        Self::Confirm,
        Self::Back,
        Self::ContextMenu,
        Self::OskBackspace,
        Self::OskSpace,
        Self::OskNextLayer,
        Self::OskSubmit,
    ];

    /// Human-readable label shown in the Controller settings sub-view.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Confirm => "Confirm / Select",
            Self::Back => "Back / Cancel",
            Self::ContextMenu => "Tile Settings / Manage",
            Self::OpenAddons => "Open Addons",
            Self::OpenSettings => "Open Settings",
            Self::OskBackspace => "OSK Backspace",
            Self::OskSpace => "OSK Space",
            Self::OskNextLayer => "OSK Next Layer",
            Self::OskSubmit => "OSK Submit",
        }
    }
}

/// Persistent button bindings for all logical launcher actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControllerBindings {
    /// Button bound to [`BindableAction::Confirm`].
    pub confirm: ControllerButton,
    /// Button bound to [`BindableAction::Back`].
    pub back: ControllerButton,
    /// Button bound to [`BindableAction::ContextMenu`].
    pub context_menu: ControllerButton,
    /// Button bound to [`BindableAction::OpenAddons`].
    pub open_addons: ControllerButton,
    /// Button bound to [`BindableAction::OpenSettings`].
    pub open_settings: ControllerButton,
    /// Button bound to [`BindableAction::OskBackspace`].
    pub osk_backspace: ControllerButton,
    /// Button bound to [`BindableAction::OskSpace`].
    pub osk_space: ControllerButton,
    /// Button bound to [`BindableAction::OskNextLayer`].
    pub osk_next_layer: ControllerButton,
    /// Button bound to [`BindableAction::OskSubmit`].
    pub osk_submit: ControllerButton,
}

impl Default for ControllerBindings {
    fn default() -> Self {
        Self {
            confirm: ControllerButton::South,
            back: ControllerButton::East,
            context_menu: ControllerButton::West,
            open_addons: ControllerButton::Select,
            open_settings: ControllerButton::Start,
            osk_backspace: ControllerButton::West,
            osk_space: ControllerButton::North,
            osk_next_layer: ControllerButton::LeftThumb,
            osk_submit: ControllerButton::RightTrigger,
        }
    }
}

impl ControllerBindings {
    /// Returns the raw configured [`ControllerButton`] for `action`.
    #[must_use]
    pub const fn get(&self, action: BindableAction) -> ControllerButton {
        match action {
            BindableAction::Confirm => self.confirm,
            BindableAction::Back => self.back,
            BindableAction::ContextMenu => self.context_menu,
            BindableAction::OpenAddons => self.open_addons,
            BindableAction::OpenSettings => self.open_settings,
            BindableAction::OskBackspace => self.osk_backspace,
            BindableAction::OskSpace => self.osk_space,
            BindableAction::OskNextLayer => self.osk_next_layer,
            BindableAction::OskSubmit => self.osk_submit,
        }
    }

    /// Sets the configured [`ControllerButton`] for `action`.
    pub const fn set(&mut self, action: BindableAction, button: ControllerButton) {
        match action {
            BindableAction::Confirm => self.confirm = button,
            BindableAction::Back => self.back = button,
            BindableAction::ContextMenu => self.context_menu = button,
            BindableAction::OpenAddons => self.open_addons = button,
            BindableAction::OpenSettings => self.open_settings = button,
            BindableAction::OskBackspace => self.osk_backspace = button,
            BindableAction::OskSpace => self.osk_space = button,
            BindableAction::OskNextLayer => self.osk_next_layer = button,
            BindableAction::OskSubmit => self.osk_submit = button,
        }
    }
}

/// Configurable action performed when pressing the `DualSense` / `DualShock` touchpad click.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackpadClickAction {
    /// Standard left mouse click at the cursor position (default when cursor is visible).
    #[default]
    LeftClick,
    /// Activate / confirm the currently focused UI element.
    Confirm,
    /// Open Tile Settings / context menu (same as right-click / square / X).
    ContextMenu,
    /// Toggle mouse cursor visibility on or off.
    ToggleCursor,
    /// Ignore touchpad button clicks completely.
    Disabled,
}

impl TrackpadClickAction {
    /// Advances to the next trackpad click option.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::LeftClick => Self::Confirm,
            Self::Confirm => Self::ContextMenu,
            Self::ContextMenu => Self::ToggleCursor,
            Self::ToggleCursor => Self::Disabled,
            Self::Disabled => Self::LeftClick,
        }
    }

    /// Moves to the previous trackpad click option.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::LeftClick => Self::Disabled,
            Self::Confirm => Self::LeftClick,
            Self::ContextMenu => Self::Confirm,
            Self::ToggleCursor => Self::ContextMenu,
            Self::Disabled => Self::ToggleCursor,
        }
    }

    /// Human-readable label shown in `Settings -> Controllers & Bluetooth`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::LeftClick => "Left Click (Pointer)",
            Self::Confirm => "Select / Confirm",
            Self::ContextMenu => "Tile Settings",
            Self::ToggleCursor => "Show / Hide Cursor",
            Self::Disabled => "Disabled",
        }
    }
}

/// Serializable keyboard and hardware media/function keys supported for multi-binding hotkeys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyboardKey {
    /// Laptop / multimedia Volume Up (`KEY_VOLUMEUP` = 115).
    VolumeUp,
    /// Laptop / multimedia Volume Down (`KEY_VOLUMEDOWN` = 114).
    VolumeDown,
    /// Laptop / multimedia Mute (`KEY_MUTE` = 113).
    VolumeMute,
    /// Laptop display Brightness Up (`KEY_BRIGHTNESSUP` = 225).
    BrightnessUp,
    /// Laptop display Brightness Down (`KEY_BRIGHTNESSDOWN` = 224).
    BrightnessDown,
    /// Function key F1.
    F1,
    /// Function key F2.
    F2,
    /// Function key F3.
    F3,
    /// Function key F4.
    F4,
    /// Function key F5.
    F5,
    /// Function key F6.
    F6,
    /// Function key F7.
    F7,
    /// Function key F8.
    F8,
    /// Function key F9.
    F9,
    /// Function key F10.
    F10,
    /// Function key F11.
    F11,
    /// Function key F12.
    F12,
    /// Enter / Return.
    Enter,
    /// Escape.
    Escape,
    /// Space bar.
    Space,
    /// Tab.
    Tab,
    /// Backspace.
    Backspace,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// Plus / Equals (`+` / `=`).
    Plus,
    /// Minus (`-`).
    Minus,
    /// Open bracket (`[`).
    OpenBracket,
    /// Close bracket (`]`).
    CloseBracket,
    /// Letter M.
    M,
    /// Letter O.
    O,
    /// Letter P.
    P,
    /// Letter R.
    R,
    /// Letter V.
    V,
    /// Letter B.
    B,
    /// Letter X.
    X,
}

impl KeyboardKey {
    /// All supported `egui::Key`-pollable keys (non-evdev-only keys).
    pub const EGUI_POLLABLE: [Self; 30] = [
        Self::F1,
        Self::F2,
        Self::F3,
        Self::F4,
        Self::F5,
        Self::F6,
        Self::F7,
        Self::F8,
        Self::F9,
        Self::F10,
        Self::F11,
        Self::F12,
        Self::Enter,
        Self::Escape,
        Self::Space,
        Self::Tab,
        Self::Backspace,
        Self::PageUp,
        Self::PageDown,
        Self::Plus,
        Self::Minus,
        Self::OpenBracket,
        Self::CloseBracket,
        Self::M,
        Self::O,
        Self::P,
        Self::R,
        Self::V,
        Self::B,
        Self::X,
    ];

    /// Short display label for UI badges and hotkey lists.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::VolumeUp => "Vol+",
            Self::VolumeDown => "Vol-",
            Self::VolumeMute => "Mute",
            Self::BrightnessUp => "Bright+",
            Self::BrightnessDown => "Bright-",
            Self::F1 => "F1",
            Self::F2 => "F2",
            Self::F3 => "F3",
            Self::F4 => "F4",
            Self::F5 => "F5",
            Self::F6 => "F6",
            Self::F7 => "F7",
            Self::F8 => "F8",
            Self::F9 => "F9",
            Self::F10 => "F10",
            Self::F11 => "F11",
            Self::F12 => "F12",
            Self::Enter => "Enter",
            Self::Escape => "Esc",
            Self::Space => "Space",
            Self::Tab => "Tab",
            Self::Backspace => "Bksp",
            Self::PageUp => "PgUp",
            Self::PageDown => "PgDn",
            Self::Plus => "+",
            Self::Minus => "-",
            Self::OpenBracket => "[",
            Self::CloseBracket => "]",
            Self::M => "M",
            Self::O => "O",
            Self::P => "P",
            Self::R => "R",
            Self::V => "V",
            Self::B => "B",
            Self::X => "X",
        }
    }

    /// Converts a Linux evdev key code (`linux/input-event-codes.h`) into a [`KeyboardKey`].
    #[must_use]
    pub const fn from_linux_evdev(code: u16) -> Option<Self> {
        match code {
            113 => Some(Self::VolumeMute),
            114 => Some(Self::VolumeDown),
            115 => Some(Self::VolumeUp),
            224 => Some(Self::BrightnessDown),
            225 => Some(Self::BrightnessUp),
            59 => Some(Self::F1),
            60 => Some(Self::F2),
            61 => Some(Self::F3),
            62 => Some(Self::F4),
            63 => Some(Self::F5),
            64 => Some(Self::F6),
            65 => Some(Self::F7),
            66 => Some(Self::F8),
            67 => Some(Self::F9),
            68 => Some(Self::F10),
            87 => Some(Self::F11),
            88 => Some(Self::F12),
            _ => None,
        }
    }

    /// Converts this key to its corresponding `eframe::egui::Key` when representable in `egui`.
    #[must_use]
    pub const fn to_egui(self) -> Option<eframe::egui::Key> {
        use eframe::egui::Key;
        match self {
            Self::VolumeUp
            | Self::VolumeDown
            | Self::VolumeMute
            | Self::BrightnessUp
            | Self::BrightnessDown => None,
            Self::F1 => Some(Key::F1),
            Self::F2 => Some(Key::F2),
            Self::F3 => Some(Key::F3),
            Self::F4 => Some(Key::F4),
            Self::F5 => Some(Key::F5),
            Self::F6 => Some(Key::F6),
            Self::F7 => Some(Key::F7),
            Self::F8 => Some(Key::F8),
            Self::F9 => Some(Key::F9),
            Self::F10 => Some(Key::F10),
            Self::F11 => Some(Key::F11),
            Self::F12 => Some(Key::F12),
            Self::Enter => Some(Key::Enter),
            Self::Escape => Some(Key::Escape),
            Self::Space => Some(Key::Space),
            Self::Tab => Some(Key::Tab),
            Self::Backspace => Some(Key::Backspace),
            Self::PageUp => Some(Key::PageUp),
            Self::PageDown => Some(Key::PageDown),
            Self::Plus => Some(Key::Plus),
            Self::Minus => Some(Key::Minus),
            Self::OpenBracket => Some(Key::OpenBracket),
            Self::CloseBracket => Some(Key::CloseBracket),
            Self::M => Some(Key::M),
            Self::O => Some(Key::O),
            Self::P => Some(Key::P),
            Self::R => Some(Key::R),
            Self::V => Some(Key::V),
            Self::B => Some(Key::B),
            Self::X => Some(Key::X),
        }
    }

    /// Converts an `eframe::egui::Key` into a [`KeyboardKey`], if bindable.
    #[must_use]
    pub const fn from_egui(key: eframe::egui::Key) -> Option<Self> {
        use eframe::egui::Key;
        match key {
            Key::F1 => Some(Self::F1),
            Key::F2 => Some(Self::F2),
            Key::F3 => Some(Self::F3),
            Key::F4 => Some(Self::F4),
            Key::F5 => Some(Self::F5),
            Key::F6 => Some(Self::F6),
            Key::F7 => Some(Self::F7),
            Key::F8 => Some(Self::F8),
            Key::F9 => Some(Self::F9),
            Key::F10 => Some(Self::F10),
            Key::F11 => Some(Self::F11),
            Key::F12 => Some(Self::F12),
            Key::Enter => Some(Self::Enter),
            Key::Escape => Some(Self::Escape),
            Key::Space => Some(Self::Space),
            Key::Tab => Some(Self::Tab),
            Key::Backspace => Some(Self::Backspace),
            Key::PageUp => Some(Self::PageUp),
            Key::PageDown => Some(Self::PageDown),
            Key::Plus | Key::Equals => Some(Self::Plus),
            Key::Minus => Some(Self::Minus),
            Key::OpenBracket => Some(Self::OpenBracket),
            Key::CloseBracket => Some(Self::CloseBracket),
            Key::M => Some(Self::M),
            Key::O => Some(Self::O),
            Key::P => Some(Self::P),
            Key::R => Some(Self::R),
            Key::V => Some(Self::V),
            Key::B => Some(Self::B),
            Key::X => Some(Self::X),
            _ => None,
        }
    }
}

/// A single trigger binding (gamepad button, gamepad chord/combo, or keyboard/hardware key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HotkeyBinding {
    /// Single controller button press.
    Gamepad {
        /// Controller button.
        button: ControllerButton,
    },
    /// Hold `modifier` and press `button` on a controller.
    GamepadCombo {
        /// Held modifier button (e.g. `L3`, `Select`, `L1`).
        modifier: ControllerButton,
        /// Trigger button pressed while holding `modifier`.
        button: ControllerButton,
    },
    /// Keyboard or laptop hardware function key (`Vol+`, `Bright+`, `F9`, etc.).
    Keyboard {
        /// Key identifier.
        key: KeyboardKey,
    },
}

/// High-level grouping for the Settings -> Hotkeys screen so bindings stay clean and uncluttered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyGroup {
    /// Navigation, tile settings, and On-Screen Keyboard actions.
    Navigation,
    /// Laptop / console volume and screen brightness controls.
    SystemMedia,
}

impl HotkeyGroup {
    /// Uppercase section header title for this hotkey group.
    #[must_use]
    pub const fn header(self) -> &'static str {
        match self {
            Self::Navigation => "NAVIGATION & LAUNCHER",
            Self::SystemMedia => "VOLUME & BRIGHTNESS",
        }
    }
}

/// Unified action identifier supporting multiple gamepad and keyboard hotkeys per function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyAction {
    /// Remappable navigation / OSK action.
    Nav(BindableAction),
    /// Increase system volume by 5%.
    VolumeUp,
    /// Decrease system volume by 5%.
    VolumeDown,
    /// Toggle system audio mute.
    ToggleMute,
    /// Increase laptop screen brightness by 10%.
    BrightnessUp,
    /// Decrease laptop screen brightness by 10%.
    BrightnessDown,
}

impl HotkeyAction {
    /// Ordered list of all configurable hotkey actions grouped cleanly by category.
    pub const ALL: [Self; 12] = [
        Self::Nav(BindableAction::Confirm),
        Self::Nav(BindableAction::Back),
        Self::Nav(BindableAction::ContextMenu),
        Self::Nav(BindableAction::OskBackspace),
        Self::Nav(BindableAction::OskSpace),
        Self::Nav(BindableAction::OskNextLayer),
        Self::Nav(BindableAction::OskSubmit),
        Self::VolumeUp,
        Self::VolumeDown,
        Self::ToggleMute,
        Self::BrightnessUp,
        Self::BrightnessDown,
    ];

    /// All system media / brightness actions.
    pub const SYSTEM_MEDIA: [Self; 5] = [
        Self::VolumeUp,
        Self::VolumeDown,
        Self::ToggleMute,
        Self::BrightnessUp,
        Self::BrightnessDown,
    ];

    /// Group this action belongs to in the Hotkeys UI.
    #[must_use]
    pub const fn group(self) -> HotkeyGroup {
        match self {
            Self::Nav(_) => HotkeyGroup::Navigation,
            Self::VolumeUp
            | Self::VolumeDown
            | Self::ToggleMute
            | Self::BrightnessUp
            | Self::BrightnessDown => HotkeyGroup::SystemMedia,
        }
    }

    /// Human-readable label shown in the Hotkeys UI.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Nav(action) => action.label(),
            Self::VolumeUp => "Volume Up (+5%)",
            Self::VolumeDown => "Volume Down (-5%)",
            Self::ToggleMute => "Toggle Audio Mute",
            Self::BrightnessUp => "Brightness Up (+10%)",
            Self::BrightnessDown => "Brightness Down (-10%)",
        }
    }
}

/// Multi-binding hotkey configuration allowing both gamepad (single/combo) and keyboard/hardware
/// keys to be bound simultaneously to any function (`[controller.hotkeys]` in `config.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeysConfig {
    /// Bindings for Volume Up (default: hardware `Vol+`).
    pub volume_up: Vec<HotkeyBinding>,
    /// Bindings for Volume Down (default: hardware `Vol-`).
    pub volume_down: Vec<HotkeyBinding>,
    /// Bindings for Toggle Mute (default: hardware `Mute`).
    pub toggle_mute: Vec<HotkeyBinding>,
    /// Bindings for Brightness Up (default: hardware `Bright+`).
    pub brightness_up: Vec<HotkeyBinding>,
    /// Bindings for Brightness Down (default: hardware `Bright-`).
    pub brightness_down: Vec<HotkeyBinding>,
    /// Extra bindings for Confirm (in addition to primary `bindings.confirm` + `Enter`).
    pub extra_confirm: Vec<HotkeyBinding>,
    /// Extra bindings for Back (in addition to primary `bindings.back` + `Esc`).
    pub extra_back: Vec<HotkeyBinding>,
    /// Extra bindings for Tile Settings / Context Menu.
    pub extra_context_menu: Vec<HotkeyBinding>,
    /// Extra bindings for OSK Backspace.
    pub extra_osk_backspace: Vec<HotkeyBinding>,
    /// Extra bindings for OSK Space.
    pub extra_osk_space: Vec<HotkeyBinding>,
    /// Extra bindings for OSK Next Layer.
    pub extra_osk_next_layer: Vec<HotkeyBinding>,
    /// Extra bindings for OSK Submit.
    pub extra_osk_submit: Vec<HotkeyBinding>,
}

impl Default for HotkeysConfig {
    fn default() -> Self {
        Self {
            volume_up: vec![HotkeyBinding::Keyboard {
                key: KeyboardKey::VolumeUp,
            }],
            volume_down: vec![HotkeyBinding::Keyboard {
                key: KeyboardKey::VolumeDown,
            }],
            toggle_mute: vec![HotkeyBinding::Keyboard {
                key: KeyboardKey::VolumeMute,
            }],
            brightness_up: vec![HotkeyBinding::Keyboard {
                key: KeyboardKey::BrightnessUp,
            }],
            brightness_down: vec![HotkeyBinding::Keyboard {
                key: KeyboardKey::BrightnessDown,
            }],
            extra_confirm: Vec::new(),
            extra_back: Vec::new(),
            extra_context_menu: Vec::new(),
            extra_osk_backspace: Vec::new(),
            extra_osk_space: Vec::new(),
            extra_osk_next_layer: Vec::new(),
            extra_osk_submit: Vec::new(),
        }
    }
}

impl HotkeysConfig {
    /// Returns the stored binding list for `action`.
    #[must_use]
    pub fn list(&self, action: HotkeyAction) -> &[HotkeyBinding] {
        match action {
            HotkeyAction::VolumeUp => &self.volume_up,
            HotkeyAction::VolumeDown => &self.volume_down,
            HotkeyAction::ToggleMute => &self.toggle_mute,
            HotkeyAction::BrightnessUp => &self.brightness_up,
            HotkeyAction::BrightnessDown => &self.brightness_down,
            HotkeyAction::Nav(BindableAction::Confirm) => &self.extra_confirm,
            HotkeyAction::Nav(BindableAction::Back) => &self.extra_back,
            HotkeyAction::Nav(BindableAction::ContextMenu) => &self.extra_context_menu,
            HotkeyAction::Nav(BindableAction::OskBackspace) => &self.extra_osk_backspace,
            HotkeyAction::Nav(BindableAction::OskSpace) => &self.extra_osk_space,
            HotkeyAction::Nav(BindableAction::OskNextLayer) => &self.extra_osk_next_layer,
            HotkeyAction::Nav(BindableAction::OskSubmit) => &self.extra_osk_submit,
            HotkeyAction::Nav(BindableAction::OpenAddons | BindableAction::OpenSettings) => &[],
        }
    }

    fn list_mut(&mut self, action: HotkeyAction) -> Option<&mut Vec<HotkeyBinding>> {
        match action {
            HotkeyAction::VolumeUp => Some(&mut self.volume_up),
            HotkeyAction::VolumeDown => Some(&mut self.volume_down),
            HotkeyAction::ToggleMute => Some(&mut self.toggle_mute),
            HotkeyAction::BrightnessUp => Some(&mut self.brightness_up),
            HotkeyAction::BrightnessDown => Some(&mut self.brightness_down),
            HotkeyAction::Nav(BindableAction::Confirm) => Some(&mut self.extra_confirm),
            HotkeyAction::Nav(BindableAction::Back) => Some(&mut self.extra_back),
            HotkeyAction::Nav(BindableAction::ContextMenu) => Some(&mut self.extra_context_menu),
            HotkeyAction::Nav(BindableAction::OskBackspace) => Some(&mut self.extra_osk_backspace),
            HotkeyAction::Nav(BindableAction::OskSpace) => Some(&mut self.extra_osk_space),
            HotkeyAction::Nav(BindableAction::OskNextLayer) => Some(&mut self.extra_osk_next_layer),
            HotkeyAction::Nav(BindableAction::OskSubmit) => Some(&mut self.extra_osk_submit),
            HotkeyAction::Nav(BindableAction::OpenAddons | BindableAction::OpenSettings) => None,
        }
    }

    /// Adds `binding` to `action` without duplicates. Returns `true` if newly inserted.
    pub fn add_binding(&mut self, action: HotkeyAction, binding: HotkeyBinding) -> bool {
        let Some(list) = self.list_mut(action) else {
            return false;
        };
        if list.contains(&binding) {
            return false;
        }
        list.push(binding);
        true
    }

    /// Removes `binding` from `action`. Returns `true` if removed.
    pub fn remove_binding(&mut self, action: HotkeyAction, binding: HotkeyBinding) -> bool {
        let Some(list) = self.list_mut(action) else {
            return false;
        };
        let before = list.len();
        list.retain(|&b| b != binding);
        list.len() != before
    }

    /// Restores the default hotkey list for a single `action`.
    pub fn reset_action(&mut self, action: HotkeyAction) {
        let defaults = Self::default();
        let default_list = defaults.list(action).to_vec();
        if let Some(list) = self.list_mut(action) {
            *list = default_list;
        }
    }

    /// Finds the first [`HotkeyAction`] matching a keyboard key press.
    #[must_use]
    pub fn match_keyboard(&self, key: KeyboardKey) -> Option<HotkeyAction> {
        let target = HotkeyBinding::Keyboard { key };
        HotkeyAction::ALL
            .into_iter()
            .find(|&action| self.list(action).contains(&target))
    }

    /// Finds the first [`HotkeyAction`] matching a gamepad button press given the currently held
    /// button bitmask, prioritizing chord combos (`GamepadCombo`) over single-button bindings.
    #[must_use]
    pub fn match_gamepad(&self, button: ControllerButton, held_mask: u16) -> Option<HotkeyAction> {
        // Check 2-button combos first so e.g. `L3 + R1` wins over a single-button binding.
        for action in HotkeyAction::ALL {
            for binding in self.list(action) {
                if let HotkeyBinding::GamepadCombo {
                    modifier,
                    button: trigger,
                } = *binding
                    && trigger == button
                    && modifier != button
                    && (held_mask & crate::input::ControllerLiveState::button_bit(modifier)) != 0
                {
                    return Some(action);
                }
            }
        }
        // Then check single-button extra bindings.
        let single = HotkeyBinding::Gamepad { button };
        HotkeyAction::ALL
            .into_iter()
            .find(|&action| self.list(action).contains(&single))
    }
}

/// Preset RGB colors for `DualSense` and `DualShock` lightbars.
pub const CONTROLLER_COLOR_PRESETS: [(&str, [u8; 3]); 10] = [
    ("Blue", [0, 80, 255]),
    ("Red", [255, 25, 25]),
    ("Green", [0, 220, 60]),
    ("Pink", [255, 40, 180]),
    ("Cyan", [0, 220, 255]),
    ("Orange", [255, 110, 0]),
    ("Purple", [150, 40, 255]),
    ("Yellow", [255, 210, 0]),
    ("White", [235, 235, 245]),
    ("Off", [0, 0, 0]),
];

/// Automatic lightbar color assigned by player slot when no custom color is saved for a controller
/// (Player 1 = Blue, Player 2 = Red, Player 3 = Green, Player 4 = Pink, then cycles presets).
#[must_use]
pub const fn player_slot_color(slot_index: usize) -> [u8; 3] {
    match slot_index % 4 {
        0 => [0, 80, 255],   // Blue (Player 1)
        1 => [255, 25, 25],  // Red (Player 2)
        2 => [0, 220, 60],   // Green (Player 3)
        _ => [255, 40, 180], // Pink (Player 4)
    }
}

/// Human-readable label for a controller lightbar RGB color (preset name or `#RRGGBB`).
#[must_use]
pub fn format_controller_color(rgb: [u8; 3]) -> String {
    if let Some((name, _)) = CONTROLLER_COLOR_PRESETS
        .iter()
        .find(|&&(_, preset)| preset == rgb)
    {
        return (*name).to_owned();
    }
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

/// Cycles a controller's optional custom lightbar color through `Auto` (`None`) and all
/// [`CONTROLLER_COLOR_PRESETS`].
#[must_use]
pub fn step_controller_color(current: Option<[u8; 3]>, forward: bool) -> Option<[u8; 3]> {
    let total = CONTROLLER_COLOR_PRESETS.len() + 1; // index 0 = Auto (None)
    let cur_idx = match current {
        None => 0,
        Some(rgb) => CONTROLLER_COLOR_PRESETS
            .iter()
            .position(|&(_, preset)| preset == rgb)
            .map_or(0, |pos| pos + 1),
    };
    let next_idx = if forward {
        (cur_idx + 1) % total
    } else {
        (cur_idx + total - 1) % total
    };
    if next_idx == 0 {
        None
    } else {
        Some(CONTROLLER_COLOR_PRESETS[next_idx - 1].1)
    }
}

/// Controls whether a secondary controller (Player 2, Player 3, ...) may navigate the Docked UI.
/// Player 1 (or the sole connected controller) can always control the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ControllerUiControlMode {
    /// Only allowed when acting as Player 1 / sole connected controller (default).
    #[default]
    Off,
    /// Temporarily allowed for the current session only (not persisted; resets on disconnect/restart).
    ForThisSession,
    /// Always allowed to control the interface (saved to `config.toml` by controller MAC/ID).
    Always,
}

impl ControllerUiControlMode {
    /// Advances to the next UI control permission mode.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Off => Self::ForThisSession,
            Self::ForThisSession => Self::Always,
            Self::Always => Self::Off,
        }
    }

    /// Moves to the previous UI control permission mode.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Off => Self::Always,
            Self::ForThisSession => Self::Off,
            Self::Always => Self::ForThisSession,
        }
    }

    /// Concise label shown in `Settings -> Controllers & Bluetooth -> Controller Detail`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::ForThisSession => "For This Session",
            Self::Always => "Always",
        }
    }
}

/// Per-controller persistent profile keyed by normalized uppercase MAC address (or device ID).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ControllerProfile {
    /// Optional user-assigned friendly name (shown across Settings, Bluetooth, and Tester).
    pub custom_name: Option<String>,
    /// Optional user-chosen lightbar RGB color (`[r, g, b]`). When `None`, the automatic
    /// player-slot color is used.
    pub custom_color_rgb: Option<[u8; 3]>,
    /// Optional per-controller Confirm/Back swap override. When `None`, inherits the global
    /// `ControllerConfig::swap_confirm_cancel` setting.
    pub swap_confirm_cancel: Option<bool>,
    /// When `true`, allows this controller to navigate the Docked interface even when connected
    /// as Player 2 / Player 3+ (saved across sessions by MAC/ID).
    #[serde(default)]
    pub ui_control_always: bool,
    /// Optional per-controller primary button bindings. When `None`, inherits global bindings.
    pub bindings: Option<ControllerBindings>,
    /// Optional per-controller multi-binding hotkeys. When `None`, inherits global hotkeys.
    pub hotkeys: Option<HotkeysConfig>,
}

impl ControllerProfile {
    /// Returns `true` when this profile has any custom button or hotkey mapping overrides.
    #[must_use]
    pub const fn has_custom_mappings(&self) -> bool {
        self.swap_confirm_cancel.is_some() || self.bindings.is_some() || self.hotkeys.is_some()
    }

    /// Returns `true` when no custom name, color, UI-control flag, or mapping overrides are stored.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.custom_name.is_none()
            && self.custom_color_rgb.is_none()
            && !self.ui_control_always
            && !self.has_custom_mappings()
    }
}

/// Controls how `PlayStation` (`DualSense` / `DualShock` 4) RGB lightbars behave in Docked
/// and during Moonlight streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerLightbarMode {
    /// Keep Docked's configured lightbar color steady during Moonlight streams by disabling
    /// SDL2's direct `PlayStation` `hidraw` driver (`SDL_JOYSTICK_HIDAPI_PS4=0`,
    /// `SDL_JOYSTICK_HIDAPI_PS5=0`). Eliminates kernel `hid-playstation` vs. SDL2 `hidraw`
    /// lightbar flickering and Bluetooth `SetControllerLED` frametime spikes while retaining
    /// standard buttons, sticks, triggers, and kernel `evdev` rumble.
    #[default]
    KeepDockedColor,
    /// Apply Docked's lightbar color in the launcher menu, yield control cleanly to Moonlight's
    /// SDL2 HIDAPI backend while streaming (keeping game-driven lightbar, gyro, and touchpad),
    /// and restore Docked's lightbar color after exiting the stream.
    GameControlled,
    /// Never write to `/sys/class/leds` from Docked; leave `PlayStation` lightbars completely
    /// under OS / Moonlight / game control.
    Off,
}

impl ControllerLightbarMode {
    /// Cycles forward through lightbar control modes.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::KeepDockedColor => Self::GameControlled,
            Self::GameControlled => Self::Off,
            Self::Off => Self::KeepDockedColor,
        }
    }

    /// Cycles backward through lightbar control modes.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::KeepDockedColor => Self::Off,
            Self::GameControlled => Self::KeepDockedColor,
            Self::Off => Self::GameControlled,
        }
    }

    /// Concise value label shown in `Settings -> Controllers & Bluetooth`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::KeepDockedColor => "Docked Color (Anti-Flicker)",
            Self::GameControlled => "Game in Stream (HIDAPI)",
            Self::Off => "Off (Game Only)",
        }
    }

    /// Helper description explaining the trade-off of the selected lightbar mode.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::KeepDockedColor => {
                "Keeps Docked's color & stops flicker/stutter in Moonlight (evdev; disables game LED & gyro)"
            }
            Self::GameControlled => {
                "Docked sets color in menu, yields to Moonlight HIDAPI in games (keeps game LED & gyro)"
            }
            Self::Off => {
                "Docked never touches controller LEDs — Moonlight & games control lightbars directly"
            }
        }
    }

    /// Returns whether Docked should write RGB colors to Linux `/sys/class/leds` in the menu.
    #[must_use]
    pub const fn manages_sysfs_leds(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// Returns environment variable overrides applied to the `moonlight stream` child process.
    #[must_use]
    pub const fn moonlight_env_overrides(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::KeepDockedColor => &[
                ("SDL_JOYSTICK_HIDAPI_PS4", "0"),
                ("SDL_JOYSTICK_HIDAPI_PS5", "0"),
            ],
            Self::GameControlled | Self::Off => &[],
        }
    }
}

/// Controller glyph preference, cursor/trackpad behavior, per-controller profiles, and
/// multi-binding hotkeys (`[controller]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControllerConfig {
    /// Prompt glyph style (`Auto`, `PlayStation`, `Xbox`, or `Keyboard`).
    pub glyph_style: GlyphStyle,
    /// When `true`, swaps the effective Confirm and Back buttons.
    pub swap_confirm_cancel: bool,
    /// Automatically hide the mouse cursor when gamepad input is detected and restore it on
    /// mouse or gamepad trackpad movement.
    #[serde(default = "default_true")]
    pub auto_hide_cursor: bool,
    /// Enable TV remote control over HDMI-CEC when a CEC adapter is available (default: `true`).
    #[serde(default = "default_true")]
    pub hdmi_cec_enabled: bool,
    /// Action performed when pressing the `DualSense` / `DualShock` touchpad click.
    pub trackpad_click_action: TrackpadClickAction,
    /// Controls `PlayStation` lightbar ownership in Docked and during Moonlight streams.
    #[serde(default)]
    pub lightbar_mode: ControllerLightbarMode,
    /// Primary controller button mappings for logical launcher actions.
    pub bindings: ControllerBindings,
    /// Multi-binding hotkeys (supports multiple gamepad, combo, and keyboard bindings per action).
    pub hotkeys: HotkeysConfig,
    /// Saved per-controller names, lightbar colors, and button mappings keyed by normalized
    /// uppercase MAC address or controller ID.
    #[serde(default)]
    pub profiles: BTreeMap<String, ControllerProfile>,
}

impl Default for ControllerConfig {
    fn default() -> Self {
        Self {
            glyph_style: GlyphStyle::default(),
            swap_confirm_cancel: false,
            auto_hide_cursor: true,
            hdmi_cec_enabled: true,
            trackpad_click_action: TrackpadClickAction::default(),
            lightbar_mode: ControllerLightbarMode::default(),
            bindings: ControllerBindings::default(),
            hotkeys: HotkeysConfig::default(),
            profiles: BTreeMap::new(),
        }
    }
}

impl ControllerConfig {
    /// Returns the saved [`ControllerProfile`] for `mac` (case-insensitive), if any.
    #[must_use]
    pub fn profile(&self, mac: &str) -> Option<&ControllerProfile> {
        self.profiles.get(&mac.trim().to_ascii_uppercase())
    }

    /// Returns whether `mac` has saved per-controller button or hotkey overrides.
    #[must_use]
    pub fn has_custom_mappings(&self, mac: &str) -> bool {
        self.profile(mac)
            .is_some_and(ControllerProfile::has_custom_mappings)
    }

    /// Returns the user's custom name for `mac`, or `fallback` if none is saved.
    #[must_use]
    pub fn display_name<'a>(&'a self, mac: Option<&str>, fallback: &'a str) -> &'a str {
        mac.and_then(|m| self.profile(m))
            .and_then(|p| p.custom_name.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback)
    }

    /// Returns the effective lightbar RGB color for a controller at `slot_index`: its remembered
    /// custom color if set for `mac`, otherwise the automatic player-slot color.
    #[must_use]
    pub fn effective_lightbar_color(&self, mac: Option<&str>, slot_index: usize) -> [u8; 3] {
        mac.and_then(|m| self.profile(m))
            .and_then(|p| p.custom_color_rgb)
            .unwrap_or_else(|| player_slot_color(slot_index))
    }

    /// Saves or clears a custom name for `mac`, pruning empty profiles automatically.
    pub fn set_controller_name(&mut self, mac: &str, name: Option<String>) {
        let key = mac.trim().to_ascii_uppercase();
        if key.is_empty() {
            return;
        }
        let cleaned = name.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let entry = self.profiles.entry(key.clone()).or_default();
        entry.custom_name = cleaned;
        if entry.is_empty() {
            self.profiles.remove(&key);
        }
    }

    /// Saves or clears a remembered lightbar color for `mac`, pruning empty profiles automatically.
    pub fn set_controller_color(&mut self, mac: &str, color: Option<[u8; 3]>) {
        let key = mac.trim().to_ascii_uppercase();
        if key.is_empty() {
            return;
        }
        let entry = self.profiles.entry(key.clone()).or_default();
        entry.custom_color_rgb = color;
        if entry.is_empty() {
            self.profiles.remove(&key);
        }
    }

    /// Returns whether `mac` is permanently allowed to control the UI as Player 2+.
    #[must_use]
    pub fn ui_control_always(&self, mac: &str) -> bool {
        self.profile(mac).is_some_and(|p| p.ui_control_always)
    }

    /// Sets or clears persistent UI control permission (`Always`) for `mac`, returning `true`
    /// when the stored configuration changed.
    pub fn set_ui_control_always(&mut self, mac: &str, always: bool) -> bool {
        let key = mac.trim().to_ascii_uppercase();
        if key.is_empty() {
            return false;
        }
        let prev = self.ui_control_always(&key);
        if prev == always {
            return false;
        }
        if always {
            let entry = self.profiles.entry(key).or_default();
            entry.ui_control_always = true;
        } else if let Some(entry) = self.profiles.get_mut(&key) {
            entry.ui_control_always = false;
            if entry.is_empty() {
                self.profiles.remove(&key);
            }
        }
        true
    }

    /// Clears the custom name, remembered color, and custom mappings for `mac`.
    pub fn reset_controller_profile(&mut self, mac: &str) {
        self.profiles.remove(&mac.trim().to_ascii_uppercase());
    }

    /// Clears only per-controller button/hotkey mapping overrides for `mac` so it inherits
    /// Global Default again, preserving any remembered name and lightbar color.
    pub fn reset_controller_mappings(&mut self, mac: &str) {
        let key = mac.trim().to_ascii_uppercase();
        if let Some(entry) = self.profiles.get_mut(&key) {
            entry.swap_confirm_cancel = None;
            entry.bindings = None;
            entry.hotkeys = None;
            if entry.is_empty() {
                self.profiles.remove(&key);
            }
        }
    }

    /// Returns the effective Confirm/Back swap state for `profile_key` (falling back to global).
    #[must_use]
    pub fn effective_swap_confirm_cancel(&self, profile_key: Option<&str>) -> bool {
        profile_key
            .and_then(|k| self.profile(k))
            .and_then(|p| p.swap_confirm_cancel)
            .unwrap_or(self.swap_confirm_cancel)
    }

    /// Returns the effective [`ControllerBindings`] for `profile_key` (falling back to global).
    #[must_use]
    pub fn effective_bindings(&self, profile_key: Option<&str>) -> &ControllerBindings {
        profile_key
            .and_then(|k| self.profile(k))
            .and_then(|p| p.bindings.as_ref())
            .unwrap_or(&self.bindings)
    }

    /// Returns the effective [`HotkeysConfig`] for `profile_key` (falling back to global).
    #[must_use]
    pub fn effective_hotkeys(&self, profile_key: Option<&str>) -> &HotkeysConfig {
        profile_key
            .and_then(|k| self.profile(k))
            .and_then(|p| p.hotkeys.as_ref())
            .unwrap_or(&self.hotkeys)
    }

    /// Returns the effective [`ControllerButton`] for `action` on `profile_key`, enforcing strict
    /// non-duplicated bindings for Settings (`Start`) and Addons (`Select`) and honoring swap.
    #[must_use]
    pub fn effective_button_for(
        &self,
        profile_key: Option<&str>,
        action: BindableAction,
    ) -> ControllerButton {
        match action {
            BindableAction::OpenSettings => return ControllerButton::Start,
            BindableAction::OpenAddons => return ControllerButton::Select,
            _ => {}
        }
        let bindings = self.effective_bindings(profile_key);
        if self.effective_swap_confirm_cancel(profile_key) {
            match action {
                BindableAction::Confirm => return bindings.back,
                BindableAction::Back => return bindings.confirm,
                _ => {}
            }
        }
        bindings.get(action)
    }

    /// Returns the effective global [`ControllerButton`] for `action`, enforcing strict
    /// non-duplicated bindings for Settings (`Start`) and Addons (`Select`) and honoring
    /// [`Self::swap_confirm_cancel`].
    #[must_use]
    pub fn effective_button(&self, action: BindableAction) -> ControllerButton {
        self.effective_button_for(None, action)
    }

    /// Sets the Confirm/Back swap flag for `profile_key` (`None` = global).
    pub fn set_swap_confirm_cancel_for(&mut self, profile_key: Option<&str>, swap: bool) {
        if let Some(raw_key) = profile_key {
            let key = raw_key.trim().to_ascii_uppercase();
            if key.is_empty() {
                return;
            }
            let entry = self.profiles.entry(key).or_default();
            entry.swap_confirm_cancel = Some(swap);
        } else {
            self.swap_confirm_cancel = swap;
        }
    }

    /// Sets the effective [`ControllerButton`] for `action` on `profile_key`, using copy-on-write
    /// from global bindings when creating a per-controller override.
    pub fn set_effective_button_for(
        &mut self,
        profile_key: Option<&str>,
        action: BindableAction,
        button: ControllerButton,
    ) {
        let swap = self.effective_swap_confirm_cancel(profile_key);
        let bindings = if let Some(raw_key) = profile_key {
            let key = raw_key.trim().to_ascii_uppercase();
            if key.is_empty() {
                return;
            }
            let fallback = self.bindings.clone();
            self.profiles
                .entry(key)
                .or_default()
                .bindings
                .get_or_insert(fallback)
        } else {
            &mut self.bindings
        };

        if swap {
            match action {
                BindableAction::Confirm => {
                    bindings.back = button;
                    return;
                }
                BindableAction::Back => {
                    bindings.confirm = button;
                    return;
                }
                _ => {}
            }
        }
        bindings.set(action, button);
    }

    /// Sets the effective global [`ControllerButton`] for `action`, honoring
    /// [`Self::swap_confirm_cancel`].
    pub fn set_effective_button(&mut self, action: BindableAction, button: ControllerButton) {
        self.set_effective_button_for(None, action, button);
    }

    /// Rebinds `action` to `button` on `profile_key`, swapping any conflicting action in the same
    /// input context so `Confirm`/`Back` navigation can never be soft-locked.
    pub fn rebind_with_swap_for(
        &mut self,
        profile_key: Option<&str>,
        action: BindableAction,
        button: ControllerButton,
    ) -> Option<BindableAction> {
        let previous = self.effective_button_for(profile_key, action);
        if previous == button {
            return None;
        }

        let mut displaced = None;
        for candidate in BindableAction::ALL {
            if candidate != action
                && actions_share_context(action, candidate)
                && self.effective_button_for(profile_key, candidate) == button
            {
                self.set_effective_button_for(profile_key, candidate, previous);
                if displaced.is_none() {
                    displaced = Some(candidate);
                }
            }
        }

        self.set_effective_button_for(profile_key, action, button);
        displaced
    }

    /// Rebinds `action` to `button` globally, swapping any conflicting action in the same input
    /// context so `Confirm`/`Back` navigation can never be soft-locked.
    pub fn rebind_with_swap(
        &mut self,
        action: BindableAction,
        button: ControllerButton,
    ) -> Option<BindableAction> {
        self.rebind_with_swap_for(None, action, button)
    }

    /// Adds a hotkey binding to `action` on `profile_key` (copy-on-write from global hotkeys).
    pub fn add_hotkey_for(
        &mut self,
        profile_key: Option<&str>,
        action: HotkeyAction,
        binding: HotkeyBinding,
    ) -> bool {
        let hotkeys = if let Some(raw_key) = profile_key {
            let key = raw_key.trim().to_ascii_uppercase();
            if key.is_empty() {
                return false;
            }
            let fallback = self.hotkeys.clone();
            self.profiles
                .entry(key)
                .or_default()
                .hotkeys
                .get_or_insert(fallback)
        } else {
            &mut self.hotkeys
        };
        hotkeys.add_binding(action, binding)
    }

    /// Removes a hotkey binding from `action` on `profile_key` (copy-on-write from global hotkeys).
    pub fn remove_hotkey_for(
        &mut self,
        profile_key: Option<&str>,
        action: HotkeyAction,
        binding: HotkeyBinding,
    ) -> bool {
        let hotkeys = if let Some(raw_key) = profile_key {
            let key = raw_key.trim().to_ascii_uppercase();
            if key.is_empty() {
                return false;
            }
            let fallback = self.hotkeys.clone();
            self.profiles
                .entry(key)
                .or_default()
                .hotkeys
                .get_or_insert(fallback)
        } else {
            &mut self.hotkeys
        };
        hotkeys.remove_binding(action, binding)
    }

    /// Resets a single `action` (both its extra hotkeys and optional primary button) on
    /// `profile_key` back to standard defaults.
    pub fn reset_hotkey_action_for(&mut self, profile_key: Option<&str>, action: HotkeyAction) {
        if let Some(raw_key) = profile_key {
            let key = raw_key.trim().to_ascii_uppercase();
            if let Some(entry) = self.profiles.get_mut(&key) {
                if let Some(hotkeys) = entry.hotkeys.as_mut() {
                    hotkeys.reset_action(action);
                }
                if let HotkeyAction::Nav(nav) = action
                    && entry.bindings.is_some()
                {
                    let def = ControllerBindings::default().get(nav);
                    self.set_effective_button_for(Some(&key), nav, def);
                }
            }
        } else {
            self.hotkeys.reset_action(action);
            if let HotkeyAction::Nav(nav) = action {
                let def = ControllerBindings::default().get(nav);
                self.set_effective_button(nav, def);
            }
        }
    }

    /// Resets global glyph style, confirm/cancel swap, and all global bindings/hotkeys to
    /// defaults (preserving saved per-controller names, colors, and profiles).
    pub fn reset_to_defaults(&mut self) {
        let saved_profiles = std::mem::take(&mut self.profiles);
        *self = Self {
            profiles: saved_profiles,
            ..Self::default()
        };
    }
}

const fn actions_share_context(a: BindableAction, b: BindableAction) -> bool {
    const fn is_global(action: BindableAction) -> bool {
        matches!(
            action,
            BindableAction::Confirm
                | BindableAction::Back
                | BindableAction::ContextMenu
                | BindableAction::OpenAddons
                | BindableAction::OpenSettings
        )
    }

    const fn is_osk(action: BindableAction) -> bool {
        matches!(
            action,
            BindableAction::Confirm
                | BindableAction::Back
                | BindableAction::OskBackspace
                | BindableAction::OskSpace
                | BindableAction::OskNextLayer
                | BindableAction::OskSubmit
        )
    }

    (is_global(a) && is_global(b)) || (is_osk(a) && is_osk(b))
}

/// Idle timeout before automatically suspending the console.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoSleepTimeout {
    /// Never sleep automatically (default for TV/kiosk use).
    #[default]
    Never,
    /// Suspend after 15 minutes of inactivity.
    Min15,
    /// Suspend after 30 minutes of inactivity.
    Min30,
    /// Suspend after 1 hour of inactivity.
    Hour1,
    /// Suspend after 2 hours of inactivity.
    Hour2,
}

impl AutoSleepTimeout {
    /// Advances to the next auto-sleep preset.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Never => Self::Min15,
            Self::Min15 => Self::Min30,
            Self::Min30 => Self::Hour1,
            Self::Hour1 => Self::Hour2,
            Self::Hour2 => Self::Never,
        }
    }

    /// Moves to the previous auto-sleep preset.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Never => Self::Hour2,
            Self::Min15 => Self::Never,
            Self::Min30 => Self::Min15,
            Self::Hour1 => Self::Min30,
            Self::Hour2 => Self::Hour1,
        }
    }

    /// Human-readable label shown in `System -> Power & Sleep`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Never => "Never",
            Self::Min15 => "15 min",
            Self::Min30 => "30 min",
            Self::Hour1 => "1 hour",
            Self::Hour2 => "2 hours",
        }
    }

    /// Idle duration threshold, or `None` when disabled.
    #[must_use]
    pub const fn as_duration(self) -> Option<Duration> {
        match self {
            Self::Never => None,
            Self::Min15 => Some(Duration::from_mins(15)),
            Self::Min30 => Some(Duration::from_mins(30)),
            Self::Hour1 => Some(Duration::from_hours(1)),
            Self::Hour2 => Some(Duration::from_hours(2)),
        }
    }
}

/// Idle timeout before turning off or blanking the display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenOffTimeout {
    /// Never turn off the screen automatically (default).
    #[default]
    Never,
    /// Turn off screen after 5 minutes of inactivity.
    Min5,
    /// Turn off screen after 15 minutes of inactivity.
    Min15,
    /// Turn off screen after 30 minutes of inactivity.
    Min30,
    /// Turn off screen after 1 hour of inactivity.
    Hour1,
}

impl ScreenOffTimeout {
    /// Advances to the next screen-off preset.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Never => Self::Min5,
            Self::Min5 => Self::Min15,
            Self::Min15 => Self::Min30,
            Self::Min30 => Self::Hour1,
            Self::Hour1 => Self::Never,
        }
    }

    /// Moves to the previous screen-off preset.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Never => Self::Hour1,
            Self::Min5 => Self::Never,
            Self::Min15 => Self::Min5,
            Self::Min30 => Self::Min15,
            Self::Hour1 => Self::Min30,
        }
    }

    /// Human-readable label shown in `System -> Power & Sleep`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Never => "Never",
            Self::Min5 => "5 min",
            Self::Min15 => "15 min",
            Self::Min30 => "30 min",
            Self::Hour1 => "1 hour",
        }
    }

    /// Idle duration threshold, or `None` when disabled.
    #[must_use]
    pub const fn as_duration(self) -> Option<Duration> {
        match self {
            Self::Never => None,
            Self::Min5 => Some(Duration::from_mins(5)),
            Self::Min15 => Some(Duration::from_mins(15)),
            Self::Min30 => Some(Duration::from_mins(30)),
            Self::Hour1 => Some(Duration::from_hours(1)),
        }
    }
}

/// Action performed when a laptop lid is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LidCloseAction {
    /// Stay awake when the lid closes (default for docked/TV console use).
    #[default]
    DoNothing,
    /// Suspend the laptop when the lid closes.
    Suspend,
}

impl LidCloseAction {
    /// Toggles between [`Self::DoNothing`] and [`Self::Suspend`].
    #[must_use]
    pub const fn toggle(self) -> Self {
        match self {
            Self::DoNothing => Self::Suspend,
            Self::Suspend => Self::DoNothing,
        }
    }

    /// Human-readable label shown in `System -> Power & Sleep`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DoNothing => "Do Nothing",
            Self::Suspend => "Suspend",
        }
    }
}

/// Configurable console power and sleep policy (`[power]` in `config.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PowerConfig {
    /// Idle timeout before automatic suspend (default: `Never`).
    pub auto_sleep: AutoSleepTimeout,
    /// Idle timeout before screen blanking (default: `Never`).
    pub screen_off: ScreenOffTimeout,
    /// Behavior when a laptop lid closes (default: `DoNothing`).
    pub lid_close: LidCloseAction,
}

/// Strategy governing when background Bluetooth discovery runs to auto-pair new controllers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoPairDiscoveryMode {
    /// Run a bounded 3-minute discovery window on startup and whenever an external display
    /// transitions `disconnected -> connected` while no gamepad is connected.
    #[default]
    OnDisplayWake,
    /// Run a supervised duty-cycled scan (10 s on / 15 s pause) while no gamepad is connected.
    Periodic,
    /// Never scan in the background; only scan manually inside `Controllers & Bluetooth`.
    ManualOnly,
}

impl AutoPairDiscoveryMode {
    /// Advances to the next discovery mode.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::OnDisplayWake => Self::Periodic,
            Self::Periodic => Self::ManualOnly,
            Self::ManualOnly => Self::OnDisplayWake,
        }
    }

    /// Moves to the previous discovery mode.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::OnDisplayWake => Self::ManualOnly,
            Self::Periodic => Self::OnDisplayWake,
            Self::ManualOnly => Self::Periodic,
        }
    }

    /// Human-readable label shown in `Settings -> Controllers & Bluetooth`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::OnDisplayWake => "On Display Wake",
            Self::Periodic => "Periodic (Always Ready)",
            Self::ManualOnly => "Manual Only",
        }
    }

    /// Concise helper description shown below the selector in Settings.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::OnDisplayWake => {
                "3-min discovery window on startup or external display wake when no pad is connected"
            }
            Self::Periodic => {
                "Supervised duty-cycled scan (10s on / 15s pause) while no gamepad is connected"
            }
            Self::ManualOnly => {
                "Never scan in background; already-paired controllers still reconnect passively"
            }
        }
    }
}

/// Background Bluetooth controller reconnect & auto-pairing settings (`[bluetooth]` in `config.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BluetoothConfig {
    /// Automatically reconnect known paired controllers when no gamepad is connected.
    #[serde(default = "default_true")]
    pub auto_connect_controllers: bool,
    /// Legacy boolean kept in sync with [`Self::auto_pair_discovery_mode`] (`!= ManualOnly`).
    #[serde(default = "default_true")]
    pub auto_pair_controllers: bool,
    /// Background auto-pair discovery trigger strategy (default: `OnDisplayWake`).
    #[serde(default)]
    pub auto_pair_discovery_mode: AutoPairDiscoveryMode,
    /// Previously paired/connected controller MAC addresses remembered across restarts.
    #[serde(default)]
    pub known_controllers: Vec<String>,
}

impl Default for BluetoothConfig {
    fn default() -> Self {
        Self {
            auto_connect_controllers: true,
            auto_pair_controllers: true,
            auto_pair_discovery_mode: AutoPairDiscoveryMode::default(),
            known_controllers: Vec::new(),
        }
    }
}

/// Preferred language for the console, system locale, and Moonlight Qt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppLanguage {
    /// Follow the system locale automatically.
    #[default]
    Auto,
    /// English (United States).
    EnglishUs,
    /// English (United Kingdom).
    EnglishGb,
    /// Nederlands (Dutch).
    Dutch,
    /// Deutsch (German).
    German,
    /// Français (French).
    French,
    /// Español (Spanish).
    Spanish,
    /// Italiano (Italian).
    Italian,
    /// Português (Brasil).
    PortugueseBr,
    /// Polski (Polish).
    Polish,
    /// Svenska (Swedish).
    Swedish,
    /// Norsk (Norwegian).
    Norwegian,
    /// 日本語 (Japanese).
    Japanese,
    /// 한국어 (Korean).
    Korean,
    /// 中文 (简体).
    ChineseSimplified,
}

impl AppLanguage {
    /// Advances to the next language option.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Auto => Self::EnglishUs,
            Self::EnglishUs => Self::EnglishGb,
            Self::EnglishGb => Self::Dutch,
            Self::Dutch => Self::German,
            Self::German => Self::French,
            Self::French => Self::Spanish,
            Self::Spanish => Self::Italian,
            Self::Italian => Self::PortugueseBr,
            Self::PortugueseBr => Self::Polish,
            Self::Polish => Self::Swedish,
            Self::Swedish => Self::Norwegian,
            Self::Norwegian => Self::Japanese,
            Self::Japanese => Self::Korean,
            Self::Korean => Self::ChineseSimplified,
            Self::ChineseSimplified => Self::Auto,
        }
    }

    /// Moves to the previous language option.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Auto => Self::ChineseSimplified,
            Self::EnglishUs => Self::Auto,
            Self::EnglishGb => Self::EnglishUs,
            Self::Dutch => Self::EnglishGb,
            Self::German => Self::Dutch,
            Self::French => Self::German,
            Self::Spanish => Self::French,
            Self::Italian => Self::Spanish,
            Self::PortugueseBr => Self::Italian,
            Self::Polish => Self::PortugueseBr,
            Self::Swedish => Self::Polish,
            Self::Norwegian => Self::Swedish,
            Self::Japanese => Self::Norwegian,
            Self::Korean => Self::Japanese,
            Self::ChineseSimplified => Self::Korean,
        }
    }

    /// Human-readable display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (System)",
            Self::EnglishUs => "English (US)",
            Self::EnglishGb => "English (UK)",
            Self::Dutch => "Nederlands",
            Self::German => "Deutsch",
            Self::French => "Français",
            Self::Spanish => "Español",
            Self::Italian => "Italiano",
            Self::PortugueseBr => "Português (BR)",
            Self::Polish => "Polski",
            Self::Swedish => "Svenska",
            Self::Norwegian => "Norsk",
            Self::Japanese => "日本語",
            Self::Korean => "한국어",
            Self::ChineseSimplified => "中文 (简体)",
        }
    }

    /// POSIX UTF-8 locale code passed to `localectl set-locale`, or `None` for `Auto`.
    #[must_use]
    pub const fn locale_code(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::EnglishUs => Some("en_US.UTF-8"),
            Self::EnglishGb => Some("en_GB.UTF-8"),
            Self::Dutch => Some("nl_NL.UTF-8"),
            Self::German => Some("de_DE.UTF-8"),
            Self::French => Some("fr_FR.UTF-8"),
            Self::Spanish => Some("es_ES.UTF-8"),
            Self::Italian => Some("it_IT.UTF-8"),
            Self::PortugueseBr => Some("pt_BR.UTF-8"),
            Self::Polish => Some("pl_PL.UTF-8"),
            Self::Swedish => Some("sv_SE.UTF-8"),
            Self::Norwegian => Some("nb_NO.UTF-8"),
            Self::Japanese => Some("ja_JP.UTF-8"),
            Self::Korean => Some("ko_KR.UTF-8"),
            Self::ChineseSimplified => Some("zh_CN.UTF-8"),
        }
    }

    /// Integer enum value stored under `language` in `Moonlight.conf` (`StreamingPreferences::Language`).
    #[must_use]
    pub const fn moonlight_conf_int(self) -> i32 {
        match self {
            Self::Auto => 0,
            Self::EnglishUs | Self::EnglishGb => 1,
            Self::French => 2,
            Self::ChineseSimplified => 3,
            Self::German => 4,
            Self::Norwegian => 5,
            Self::Spanish => 7,
            Self::Japanese => 8,
            Self::Korean => 11,
            Self::Dutch => 13,
            Self::Swedish => 14,
            Self::PortugueseBr => 19,
            Self::Italian => 21,
            Self::Polish => 23,
        }
    }
}

/// Country / region selection controlling timezone and Linux Wi-Fi regulatory domain (`iw reg set`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountryRegion {
    /// Follow the current system timezone and regulatory domain.
    #[default]
    Auto,
    /// United States (`US`).
    UnitedStates,
    /// United Kingdom (`GB`).
    UnitedKingdom,
    /// Netherlands (`NL`).
    Netherlands,
    /// Belgium (`BE`).
    Belgium,
    /// Germany (`DE`).
    Germany,
    /// France (`FR`).
    France,
    /// Spain (`ES`).
    Spain,
    /// Italy (`IT`).
    Italy,
    /// Portugal (`PT`).
    Portugal,
    /// Poland (`PL`).
    Poland,
    /// Sweden (`SE`).
    Sweden,
    /// Norway (`NO`).
    Norway,
    /// Denmark (`DK`).
    Denmark,
    /// Switzerland (`CH`).
    Switzerland,
    /// Austria (`AT`).
    Austria,
    /// Ireland (`IE`).
    Ireland,
    /// Canada (`CA`).
    Canada,
    /// Australia (`AU`).
    Australia,
    /// Japan (`JP`).
    Japan,
    /// South Korea (`KR`).
    SouthKorea,
    /// Brazil (`BR`).
    Brazil,
}

impl CountryRegion {
    /// Advances to the next country/region option.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Auto => Self::UnitedStates,
            Self::UnitedStates => Self::UnitedKingdom,
            Self::UnitedKingdom => Self::Netherlands,
            Self::Netherlands => Self::Belgium,
            Self::Belgium => Self::Germany,
            Self::Germany => Self::France,
            Self::France => Self::Spain,
            Self::Spain => Self::Italy,
            Self::Italy => Self::Portugal,
            Self::Portugal => Self::Poland,
            Self::Poland => Self::Sweden,
            Self::Sweden => Self::Norway,
            Self::Norway => Self::Denmark,
            Self::Denmark => Self::Switzerland,
            Self::Switzerland => Self::Austria,
            Self::Austria => Self::Ireland,
            Self::Ireland => Self::Canada,
            Self::Canada => Self::Australia,
            Self::Australia => Self::Japan,
            Self::Japan => Self::SouthKorea,
            Self::SouthKorea => Self::Brazil,
            Self::Brazil => Self::Auto,
        }
    }

    /// Moves to the previous country/region option.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Auto => Self::Brazil,
            Self::UnitedStates => Self::Auto,
            Self::UnitedKingdom => Self::UnitedStates,
            Self::Netherlands => Self::UnitedKingdom,
            Self::Belgium => Self::Netherlands,
            Self::Germany => Self::Belgium,
            Self::France => Self::Germany,
            Self::Spain => Self::France,
            Self::Italy => Self::Spain,
            Self::Portugal => Self::Italy,
            Self::Poland => Self::Portugal,
            Self::Sweden => Self::Poland,
            Self::Norway => Self::Sweden,
            Self::Denmark => Self::Norway,
            Self::Switzerland => Self::Denmark,
            Self::Austria => Self::Switzerland,
            Self::Ireland => Self::Austria,
            Self::Canada => Self::Ireland,
            Self::Australia => Self::Canada,
            Self::Japan => Self::Australia,
            Self::SouthKorea => Self::Japan,
            Self::Brazil => Self::SouthKorea,
        }
    }

    /// Human-readable display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (System)",
            Self::UnitedStates => "United States (US)",
            Self::UnitedKingdom => "United Kingdom (GB)",
            Self::Netherlands => "Netherlands (NL)",
            Self::Belgium => "Belgium (BE)",
            Self::Germany => "Germany (DE)",
            Self::France => "France (FR)",
            Self::Spain => "Spain (ES)",
            Self::Italy => "Italy (IT)",
            Self::Portugal => "Portugal (PT)",
            Self::Poland => "Poland (PL)",
            Self::Sweden => "Sweden (SE)",
            Self::Norway => "Norway (NO)",
            Self::Denmark => "Denmark (DK)",
            Self::Switzerland => "Switzerland (CH)",
            Self::Austria => "Austria (AT)",
            Self::Ireland => "Ireland (IE)",
            Self::Canada => "Canada (CA)",
            Self::Australia => "Australia (AU)",
            Self::Japan => "Japan (JP)",
            Self::SouthKorea => "South Korea (KR)",
            Self::Brazil => "Brazil (BR)",
        }
    }

    /// ISO 3166-1 alpha-2 country code for Wi-Fi regulatory domain (`iw reg set`), or `None`.
    #[must_use]
    pub const fn country_code(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::UnitedStates => Some("US"),
            Self::UnitedKingdom => Some("GB"),
            Self::Netherlands => Some("NL"),
            Self::Belgium => Some("BE"),
            Self::Germany => Some("DE"),
            Self::France => Some("FR"),
            Self::Spain => Some("ES"),
            Self::Italy => Some("IT"),
            Self::Portugal => Some("PT"),
            Self::Poland => Some("PL"),
            Self::Sweden => Some("SE"),
            Self::Norway => Some("NO"),
            Self::Denmark => Some("DK"),
            Self::Switzerland => Some("CH"),
            Self::Austria => Some("AT"),
            Self::Ireland => Some("IE"),
            Self::Canada => Some("CA"),
            Self::Australia => Some("AU"),
            Self::Japan => Some("JP"),
            Self::SouthKorea => Some("KR"),
            Self::Brazil => Some("BR"),
        }
    }

    /// Default IANA timezone passed to `timedatectl set-timezone`, or `None` for `Auto`.
    #[must_use]
    pub const fn timezone(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::UnitedStates => Some("America/New_York"),
            Self::UnitedKingdom => Some("Europe/London"),
            Self::Netherlands => Some("Europe/Amsterdam"),
            Self::Belgium => Some("Europe/Brussels"),
            Self::Germany => Some("Europe/Berlin"),
            Self::France => Some("Europe/Paris"),
            Self::Spain => Some("Europe/Madrid"),
            Self::Italy => Some("Europe/Rome"),
            Self::Portugal => Some("Europe/Lisbon"),
            Self::Poland => Some("Europe/Warsaw"),
            Self::Sweden => Some("Europe/Stockholm"),
            Self::Norway => Some("Europe/Oslo"),
            Self::Denmark => Some("Europe/Copenhagen"),
            Self::Switzerland => Some("Europe/Zurich"),
            Self::Austria => Some("Europe/Vienna"),
            Self::Ireland => Some("Europe/Dublin"),
            Self::Canada => Some("America/Toronto"),
            Self::Australia => Some("Australia/Sydney"),
            Self::Japan => Some("Asia/Tokyo"),
            Self::SouthKorea => Some("Asia/Seoul"),
            Self::Brazil => Some("America/Sao_Paulo"),
        }
    }
}

/// Language and country/region configuration (`[locale]` in `config.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LocaleConfig {
    /// Preferred UI, system, and Moonlight language.
    pub language: AppLanguage,
    /// Preferred country/region for timezone and Wi-Fi regulatory domain.
    pub country: CountryRegion,
}

/// Preferred Wayland display output and mode persisted across restarts and updates.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplayConfig {
    /// Selected `wlr-randr` output name (e.g. `"HDMI-A-1"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Selected `wlr-randr --mode` argument (e.g. `"3840x2160@60.000000Hz"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// Unified Stream Health configuration (`[stream_health]` in `config.toml`) controlling
/// Layer 1 pre-stream flight checks and Layer 2 post-stream Moonlight telemetry analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "models the 4 independent user-facing Stream Health toggles under [stream_health]"
)]
pub struct StreamHealthConfig {
    /// Enables quick pre-launch mismatch checks (client Hz vs. stream FPS, cached hardware
    /// decode capability, and compositor display-link checks). Never runs during streaming and
    /// never runs network probes automatically during launch.
    #[serde(default = "default_true")]
    pub pre_stream_checks: bool,
    /// Shows a warning prompt before launching when a critical mismatch is detected
    /// (dependent on `pre_stream_checks`).
    #[serde(default = "default_true")]
    pub pre_stream_warning_prompts: bool,
    /// Captures Moonlight stdout/stderr via a direct OS file descriptor to a single overwritten
    /// `tmpfs` log file (zero wakeups during streaming) and analyzes stats after exit.
    #[serde(default = "default_true")]
    pub post_stream_analysis: bool,
    /// Shows a brief non-intrusive toast after exiting a stream if severe frame drops or pacing
    /// issues were detected (dependent on `post_stream_analysis`).
    #[serde(default = "default_true")]
    pub post_stream_alerts: bool,
}

impl Default for StreamHealthConfig {
    fn default() -> Self {
        Self {
            pre_stream_checks: true,
            pre_stream_warning_prompts: true,
            post_stream_analysis: true,
            post_stream_alerts: true,
        }
    }
}

impl StreamHealthConfig {
    /// Returns whether pre-launch warning modals are effectively enabled.
    #[must_use]
    pub const fn warnings_enabled(self) -> bool {
        self.pre_stream_checks && self.pre_stream_warning_prompts
    }

    /// Returns whether post-stream issue toasts are effectively enabled.
    #[must_use]
    pub const fn alerts_enabled(self) -> bool {
        self.post_stream_analysis && self.post_stream_alerts
    }
}

/// User-configurable launcher settings.
///
/// # Examples
///
/// ```
/// use docked::config::AppConfig;
///
/// let cfg = AppConfig::load_from_str("performance_mode = true\n").unwrap();
/// assert!(cfg.performance_mode);
/// assert_eq!(cfg.effective_grid_columns(), 4);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// When enabled, disables UI animations/transitions and minimizes idle redraws.
    pub performance_mode: bool,

    /// When enabled, displays a compact corner overlay with FPS, frame time, state, and RSS.
    #[serde(default)]
    pub show_perf_stats: bool,

    /// When enabled, checks GitHub Releases asynchronously on startup for newer versions.
    #[serde(default = "default_true")]
    pub check_updates_on_startup: bool,

    /// Multiplicative 10-foot UI scale preset applied on top of viewport-height scaling.
    pub ui_scale: UiScale,

    /// Preferred number of columns in the main library tile grid.
    pub grid_columns: usize,

    /// Path or binary name for the `moonlight-qt` CLI executable.
    pub moonlight_bin: String,

    /// Global default Moonlight stream settings.
    pub stream: StreamSettings,

    /// Controller glyph preferences and button bindings.
    pub controller: ControllerConfig,

    /// Power & sleep policy (defaults to never sleeping automatically).
    pub power: PowerConfig,

    /// Background Bluetooth controller auto-connect and auto-pair settings.
    pub bluetooth: BluetoothConfig,

    /// Language and country/region settings.
    pub locale: LocaleConfig,

    /// Preferred Wayland display output and resolution/refresh mode.
    #[serde(default)]
    pub display: DisplayConfig,

    /// Pre-stream flight checks and post-stream Moonlight telemetry analysis (`[stream_health]`).
    #[serde(default)]
    pub stream_health: StreamHealthConfig,

    /// Configured Moonlight/Sunshine streaming hosts.
    pub hosts: Vec<HostConfig>,
}

const fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            performance_mode: false,
            show_perf_stats: false,
            check_updates_on_startup: true,
            ui_scale: UiScale::default(),
            grid_columns: DEFAULT_GRID_COLUMNS,
            moonlight_bin: DEFAULT_MOONLIGHT_BIN.to_owned(),
            stream: StreamSettings::default(),
            controller: ControllerConfig::default(),
            power: PowerConfig::default(),
            bluetooth: BluetoothConfig::default(),
            locale: LocaleConfig::default(),
            display: DisplayConfig::default(),
            stream_health: StreamHealthConfig::default(),
            hosts: Vec::new(),
        }
    }
}

impl AppConfig {
    /// Resolves the default configuration file path (`<config_dir>/docked/config.toml`).
    ///
    /// Respects `XDG_CONFIG_HOME` when set and non-empty, otherwise falls back to
    /// `dirs::config_dir()`.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::ConfigDirUnavailable`] if no user configuration directory can be
    /// determined.
    pub fn default_config_path() -> Result<PathBuf, ConfigError> {
        let base_dir = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|val| !val.is_empty())
            .map(PathBuf::from)
            .or_else(dirs::config_dir)
            .ok_or(ConfigError::ConfigDirUnavailable)?;

        Ok(base_dir.join("docked").join("config.toml"))
    }

    /// Performs a one-time migration from the legacy `<config_dir>/game-launcher/config.toml`
    /// path into `target_path` (`<config_dir>/docked/config.toml`) when the new file does not
    /// exist yet (or is 0 bytes from an interrupted copy), preserving existing hosts and settings.
    pub fn migrate_legacy_config_if_needed(target_path: &Path) {
        let target_is_empty = fs::metadata(target_path).is_ok_and(|meta| meta.len() == 0);
        if target_path.exists() && !target_is_empty {
            return;
        }
        let Some(config_root) = target_path.parent().and_then(Path::parent) else {
            return;
        };
        let legacy_path = config_root.join("game-launcher").join("config.toml");
        let Ok(legacy_bytes) = fs::read(&legacy_path) else {
            return;
        };
        if legacy_bytes.is_empty() {
            return;
        }
        if let Err(err) = atomic_write_bytes(target_path, &legacy_bytes) {
            tracing::warn!(
                "Could not migrate legacy config {} -> {}: {err}",
                legacy_path.display(),
                target_path.display()
            );
            return;
        }
        tracing::info!(
            "Migrated legacy config from {} to {}",
            legacy_path.display(),
            target_path.display()
        );
    }

    /// Loads an [`AppConfig`] from disk, returning [`AppConfig::default`] if the file does not
    /// exist yet.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Io`] on read failures other than `NotFound`, or [`ConfigError::Parse`]
    /// if the file contains invalid TOML.
    pub fn load_from_path(path: &Path) -> Result<Self, ConfigError> {
        match fs::read_to_string(path) {
            Ok(content) => Self::load_from_str(&content),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(ConfigError::from(err)),
        }
    }

    /// Loads an [`AppConfig`] from disk with resilient recovery so a partial write or single
    /// invalid field after an update never silently wipes all settings:
    /// 1. Tries parsing `path` normally.
    /// 2. On parse error, backs up the unreadable file to `<path>.broken` (if non-empty).
    /// 3. Falls back to `<path>.bak` if present and valid.
    /// 4. Otherwise performs section-by-section partial TOML recovery (preserving every valid
    ///    section and every valid `[[hosts]]` entry).
    #[must_use]
    pub fn load_from_path_with_recovery(path: &Path) -> Self {
        let raw = match fs::read_to_string(path) {
            Ok(content) => content,
            Err(err) if err.kind() == ErrorKind::NotFound => return Self::default(),
            Err(err) => {
                tracing::warn!(
                    "Failed to read config from {}, trying backup: {err}",
                    path.display()
                );
                return load_backup_config(path).unwrap_or_default();
            }
        };

        if raw.trim().is_empty() {
            if let Some(backup) = load_backup_config(path) {
                tracing::warn!("Config {} was empty; recovered from backup", path.display());
                return backup;
            }
            return Self::default();
        }

        match Self::load_from_str(&raw) {
            Ok(cfg) => cfg,
            Err(err) => {
                tracing::warn!(
                    "Failed to parse config {}: {err} — attempting recovery",
                    path.display()
                );
                let broken_path = sibling_suffixed_path(path, ".broken");
                if let Err(backup_err) = atomic_write_bytes(&broken_path, raw.as_bytes()) {
                    tracing::warn!(
                        "Could not save broken config copy {}: {backup_err}",
                        broken_path.display()
                    );
                }

                if let Some(backup) = load_backup_config(path) {
                    tracing::warn!("Recovered config from backup for {}", path.display());
                    return backup;
                }

                let recovered = recover_partial_from_str(&raw);
                tracing::warn!(
                    "Recovered partial config from {} (hosts={})",
                    path.display(),
                    recovered.hosts.len()
                );
                recovered
            }
        }
    }

    /// Saves this [`AppConfig`] to disk atomically as TOML (`temp file -> sync_all -> rename`)
    /// and updates a sibling `.bak` snapshot so updates or crashes can never truncate settings.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Serialize`] or [`ConfigError::Io`] if writing fails.
    pub fn save_to_path(&self, path: &Path) -> Result<(), ConfigError> {
        let serialized = self.to_toml_string()?;
        atomic_write_bytes(path, serialized.as_bytes())?;
        let bak_path = sibling_suffixed_path(path, ".bak");
        if let Err(err) = atomic_write_bytes(&bak_path, serialized.as_bytes()) {
            tracing::debug!(
                "Could not update config backup {}: {err}",
                bak_path.display()
            );
        }
        Ok(())
    }

    /// Parses an [`AppConfig`] from a TOML string.
    ///
    /// Missing fields fall back to [`AppConfig::default`].
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Parse`] if `input` is not valid TOML or contains invalid field types.
    pub fn load_from_str(input: &str) -> Result<Self, ConfigError> {
        let mut cfg: Self = toml::from_str(input).map_err(ConfigError::from)?;
        if !input.contains("auto_pair_discovery_mode") && !cfg.bluetooth.auto_pair_controllers {
            cfg.bluetooth.auto_pair_discovery_mode = AutoPairDiscoveryMode::ManualOnly;
        }
        Ok(cfg)
    }

    /// Serializes this configuration into a pretty-printed TOML string.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Serialize`] if serialization fails.
    pub fn to_toml_string(&self) -> Result<String, ConfigError> {
        toml::to_string_pretty(self).map_err(ConfigError::from)
    }

    /// Returns [`Self::grid_columns`] clamped to the valid range [`MIN_GRID_COLUMNS`]..=[`MAX_GRID_COLUMNS`].
    #[must_use]
    pub fn effective_grid_columns(&self) -> usize {
        self.grid_columns.clamp(MIN_GRID_COLUMNS, MAX_GRID_COLUMNS)
    }

    /// Returns the configured Moonlight binary path, falling back to [`DEFAULT_MOONLIGHT_BIN`]
    /// if empty.
    #[must_use]
    pub fn effective_moonlight_bin(&self) -> &str {
        let trimmed = self.moonlight_bin.trim();
        if trimmed.is_empty() {
            DEFAULT_MOONLIGHT_BIN
        } else {
            trimmed
        }
    }
}

fn sibling_suffixed_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().map_or_else(
        || "config.toml".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    name.push_str(suffix);
    path.with_file_name(name)
}

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.toml");
    let tmp_path = path.with_file_name(format!("{file_name}.tmp.{}.{seq}", std::process::id()));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

fn load_backup_config(path: &Path) -> Option<AppConfig> {
    let bak_path = sibling_suffixed_path(path, ".bak");
    let content = fs::read_to_string(bak_path).ok()?;
    if content.trim().is_empty() {
        return None;
    }
    AppConfig::load_from_str(&content).ok()
}

fn deserialize_field<T: for<'de> Deserialize<'de>>(table: &toml::Table, key: &str) -> Option<T> {
    table.get(key).cloned()?.try_into().ok()
}

fn recover_partial_from_str(raw: &str) -> AppConfig {
    let Ok(table) = toml::from_str::<toml::Table>(raw) else {
        return AppConfig::default();
    };

    let mut cfg = AppConfig::default();
    if let Some(v) = deserialize_field(&table, "performance_mode") {
        cfg.performance_mode = v;
    }
    if let Some(v) = deserialize_field(&table, "show_perf_stats") {
        cfg.show_perf_stats = v;
    }
    if let Some(v) = deserialize_field(&table, "check_updates_on_startup") {
        cfg.check_updates_on_startup = v;
    }
    if let Some(v) = deserialize_field(&table, "ui_scale") {
        cfg.ui_scale = v;
    }
    if let Some(v) = deserialize_field(&table, "grid_columns") {
        cfg.grid_columns = v;
    }
    if let Some(v) = deserialize_field(&table, "moonlight_bin") {
        cfg.moonlight_bin = v;
    }
    if let Some(v) = deserialize_field(&table, "stream") {
        cfg.stream = v;
    }
    if let Some(v) = deserialize_field(&table, "controller") {
        cfg.controller = v;
    }
    if let Some(v) = deserialize_field(&table, "power") {
        cfg.power = v;
    }
    if let Some(v) = deserialize_field(&table, "bluetooth") {
        cfg.bluetooth = v;
    }
    if let Some(v) = deserialize_field(&table, "locale") {
        cfg.locale = v;
    }
    if let Some(v) = deserialize_field(&table, "display") {
        cfg.display = v;
    }
    if let Some(toml::Value::Array(items)) = table.get("hosts") {
        cfg.hosts = items
            .iter()
            .filter_map(|item| item.clone().try_into::<HostConfig>().ok())
            .collect();
    }

    if !raw.contains("auto_pair_discovery_mode") && !cfg.bluetooth.auto_pair_controllers {
        cfg.bluetooth.auto_pair_discovery_mode = AutoPairDiscoveryMode::ManualOnly;
    }
    cfg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_from_str_parses_full_config() {
        let raw = r#"
performance_mode = true
grid_columns = 3
moonlight_bin = "/usr/bin/moonlight-qt"

[stream]
resolution = "1440p"
fps = "120"
bitrate_kbps = 35000
video_codec = "hevc"
audio_config = "5.1"

[[hosts]]
id = "host-1"
name = "Gaming PC"
address = "192.168.1.42"
mac_address = "AA:BB:CC:DD:EE:FF"
auto_wol_on_boot = true
"#;
        let cfg = AppConfig::load_from_str(raw).unwrap();
        assert!(cfg.performance_mode);
        assert_eq!(cfg.grid_columns, 3);
        assert_eq!(cfg.moonlight_bin, "/usr/bin/moonlight-qt");
        assert_eq!(cfg.stream.resolution, Resolution::P1440);
        assert_eq!(cfg.stream.fps, FrameRate::Fps120);
        assert_eq!(cfg.stream.bitrate_kbps, 35_000);
        assert_eq!(cfg.stream.video_codec, VideoCodec::Hevc);
        assert_eq!(cfg.stream.audio_config, AudioConfig::Surround51);
        assert_eq!(cfg.hosts.len(), 1);
        assert_eq!(
            cfg.hosts[0].mac_address.as_deref(),
            Some("AA:BB:CC:DD:EE:FF")
        );
        assert!(cfg.hosts[0].auto_wol_on_boot);
    }

    #[test]
    fn load_from_str_uses_defaults_for_missing_fields() {
        let cfg = AppConfig::load_from_str("").unwrap();
        assert_eq!(cfg, AppConfig::default());
    }

    #[test]
    fn load_from_str_returns_parse_error_on_invalid_toml() {
        let err = AppConfig::load_from_str("performance_mode = [invalid").unwrap_err();
        assert!(matches!(err, ConfigError::Parse(_)));
    }

    #[test]
    fn effective_grid_columns_clamps_out_of_range_values() {
        let zero = AppConfig {
            grid_columns: 0,
            ..AppConfig::default()
        };
        let huge = AppConfig {
            grid_columns: 99,
            ..AppConfig::default()
        };
        assert_eq!(zero.effective_grid_columns(), MIN_GRID_COLUMNS);
        assert_eq!(huge.effective_grid_columns(), MAX_GRID_COLUMNS);
    }

    #[test]
    fn host_stream_override_applies_selectively() {
        let global = StreamSettings::default();
        let mut host = HostConfig::new("h1", "PC", "192.168.1.10");
        host.stream_override = Some(StreamSettingsOverride {
            resolution: Some(Resolution::P4k),
            bitrate_kbps: Some(60_000),
            ..StreamSettingsOverride::default()
        });

        let resolved = host.effective_stream_settings(&global);
        assert_eq!(resolved.resolution, Resolution::P4k);
        assert_eq!(resolved.bitrate_kbps, 60_000);
        assert_eq!(resolved.fps, FrameRate::Fps60);
    }

    #[test]
    fn bitrate_stepping_clamps_to_bounds() {
        let mut settings = StreamSettings {
            bitrate_kbps: MIN_BITRATE_KBPS,
            ..StreamSettings::default()
        };
        settings.decrease_bitrate();
        assert_eq!(settings.bitrate_kbps, MIN_BITRATE_KBPS);

        settings.bitrate_kbps = MAX_BITRATE_KBPS;
        settings.increase_bitrate();
        assert_eq!(settings.bitrate_kbps, MAX_BITRATE_KBPS);
    }

    #[test]
    fn save_and_load_from_path_round_trips() {
        let unique = format!(
            "docked-test-{}.toml",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(unique);

        // Missing file returns default without error.
        let missing = AppConfig::load_from_path(&path).unwrap();
        assert_eq!(missing, AppConfig::default());

        let original = AppConfig {
            performance_mode: true,
            grid_columns: 5,
            hosts: vec![HostConfig::new("h1", "Living Room", "192.168.1.50")],
            ..AppConfig::default()
        };
        original.save_to_path(&path).unwrap();
        let loaded = AppConfig::load_from_path(&path).unwrap();
        let _ = fs::remove_file(&path);

        assert_eq!(loaded, original);
    }

    #[test]
    fn controller_config_round_trips_and_swaps_confirm_cancel() {
        let raw = r#"
[controller]
glyph_style = "playstation"
swap_confirm_cancel = true

[controller.bindings]
open_settings = "right_trigger"
"#;
        let mut cfg = AppConfig::load_from_str(raw).unwrap();
        assert_eq!(cfg.controller.glyph_style, GlyphStyle::PlayStation);
        assert!(cfg.controller.swap_confirm_cancel);
        assert_eq!(
            cfg.controller.effective_button(BindableAction::Confirm),
            ControllerButton::East
        );
        assert_eq!(
            cfg.controller.effective_button(BindableAction::Back),
            ControllerButton::South
        );
        assert_eq!(
            cfg.controller
                .effective_button(BindableAction::OpenSettings),
            ControllerButton::Start
        );
        assert_eq!(
            cfg.controller.effective_button(BindableAction::OpenAddons),
            ControllerButton::Select
        );

        cfg.controller.reset_to_defaults();
        assert_eq!(cfg.controller, ControllerConfig::default());
    }

    #[test]
    fn recommended_bitrate_matches_moonlight_qt_formula() {
        assert_eq!(recommended_bitrate_kbps(1920, 1080, 60, false), 20_000);
        assert_eq!(recommended_bitrate_kbps(2560, 1440, 60, false), 40_000);
        assert_eq!(recommended_bitrate_kbps(3840, 2160, 60, false), 80_000);
        assert_eq!(recommended_bitrate_kbps(1920, 1080, 60, true), 40_000);
    }

    #[test]
    fn per_controller_mapping_overrides_round_trip_and_restore_cleanly() {
        let mac_a = "AA:BB:CC:DD:EE:01";
        let mac_b = "AA:BB:CC:DD:EE:02";

        let mut cfg = AppConfig::default();
        cfg.controller
            .set_controller_name(mac_a, Some("Living Room PS5".to_owned()));
        cfg.controller
            .set_controller_color(mac_a, Some([0, 220, 60]));

        // Before customization, both controllers inherit Global Default.
        assert!(!cfg.controller.has_custom_mappings(mac_a));
        assert_eq!(
            cfg.controller
                .effective_button_for(Some(mac_a), BindableAction::Confirm),
            ControllerButton::South
        );

        // Customize Confirm and add a hotkey on Pad A only (copy-on-write).
        let _ = cfg.controller.rebind_with_swap_for(
            Some(mac_a),
            BindableAction::Confirm,
            ControllerButton::North,
        );
        assert!(cfg.controller.add_hotkey_for(
            Some(mac_a),
            HotkeyAction::VolumeUp,
            HotkeyBinding::Gamepad {
                button: ControllerButton::RightTrigger,
            },
        ));
        assert!(cfg.controller.has_custom_mappings(mac_a));
        assert!(!cfg.controller.has_custom_mappings(mac_b));
        assert_eq!(
            cfg.controller
                .effective_button_for(Some(mac_a), BindableAction::Confirm),
            ControllerButton::North
        );
        // Global and Pad B remain unchanged.
        assert_eq!(
            cfg.controller.effective_button(BindableAction::Confirm),
            ControllerButton::South
        );
        assert_eq!(
            cfg.controller
                .effective_button_for(Some(mac_b), BindableAction::Confirm),
            ControllerButton::South
        );

        // Clearing custom name must NOT prune the profile while custom mappings exist.
        cfg.controller.set_controller_name(mac_a, None);
        assert!(cfg.controller.has_custom_mappings(mac_a));
        cfg.controller
            .set_controller_name(mac_a, Some("Living Room PS5".to_owned()));

        // Round-trip through TOML.
        let toml_str = toml::to_string_pretty(&cfg).unwrap();
        let loaded = AppConfig::load_from_str(&toml_str).unwrap();
        assert_eq!(loaded, cfg);
        assert_eq!(
            loaded
                .controller
                .effective_button_for(Some(mac_a), BindableAction::Confirm),
            ControllerButton::North
        );

        // Resetting only Pad A's mappings restores Global Default while keeping name & color.
        cfg.controller.reset_controller_mappings(mac_a);
        assert!(!cfg.controller.has_custom_mappings(mac_a));
        assert_eq!(
            cfg.controller
                .effective_button_for(Some(mac_a), BindableAction::Confirm),
            ControllerButton::South
        );
        assert_eq!(
            cfg.controller.display_name(Some(mac_a), "fallback"),
            "Living Room PS5"
        );
        assert_eq!(
            cfg.controller
                .profile(mac_a)
                .and_then(|p| p.custom_color_rgb),
            Some([0, 220, 60])
        );
    }

    #[test]
    fn migrate_legacy_config_copies_once_without_overwriting_existing() {
        let unique = format!(
            "docked-migrate-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let legacy = root.join("game-launcher").join("config.toml");
        let target = root.join("docked").join("config.toml");

        let legacy_cfg = AppConfig {
            performance_mode: true,
            hosts: vec![HostConfig::new("h1", "Living Room PC", "192.0.2.10")],
            ..AppConfig::default()
        };
        legacy_cfg.save_to_path(&legacy).unwrap();

        AppConfig::migrate_legacy_config_if_needed(&target);
        assert!(target.is_file());
        assert_eq!(AppConfig::load_from_path(&target).unwrap(), legacy_cfg);

        // Subsequent edits to target must never be overwritten by legacy config.
        let updated = AppConfig {
            performance_mode: false,
            ..AppConfig::default()
        };
        updated.save_to_path(&target).unwrap();
        AppConfig::migrate_legacy_config_if_needed(&target);
        assert_eq!(AppConfig::load_from_path(&target).unwrap(), updated);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn auto_pair_discovery_mode_round_trips_and_migrates_legacy_false() {
        assert_eq!(
            AutoPairDiscoveryMode::OnDisplayWake.next(),
            AutoPairDiscoveryMode::Periodic
        );
        assert_eq!(
            AutoPairDiscoveryMode::Periodic.next(),
            AutoPairDiscoveryMode::ManualOnly
        );
        assert_eq!(
            AutoPairDiscoveryMode::ManualOnly.next(),
            AutoPairDiscoveryMode::OnDisplayWake
        );
        assert_eq!(
            AutoPairDiscoveryMode::OnDisplayWake.prev(),
            AutoPairDiscoveryMode::ManualOnly
        );

        let cfg = AppConfig {
            bluetooth: BluetoothConfig {
                auto_pair_discovery_mode: AutoPairDiscoveryMode::Periodic,
                ..BluetoothConfig::default()
            },
            ..AppConfig::default()
        };
        let toml_str = cfg.to_toml_string().unwrap();
        let loaded = AppConfig::load_from_str(&toml_str).unwrap();
        assert_eq!(
            loaded.bluetooth.auto_pair_discovery_mode,
            AutoPairDiscoveryMode::Periodic
        );

        // Legacy config with `auto_pair_controllers = false` migrates cleanly to ManualOnly.
        let legacy = "[bluetooth]\nauto_pair_controllers = false\n";
        let migrated = AppConfig::load_from_str(legacy).unwrap();
        assert_eq!(
            migrated.bluetooth.auto_pair_discovery_mode,
            AutoPairDiscoveryMode::ManualOnly
        );
    }

    #[test]
    fn full_non_default_config_round_trips_atomically_with_backup() {
        let unique = format!(
            "docked-full-rt-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        let path = dir.join("config.toml");

        let mut host = HostConfig::new("h1", "Living Room PC", "192.0.2.10");
        host.unique_id = Some("HOST-UUID-1".to_owned());
        host.mac_address = Some("00:11:22:33:44:55".to_owned());
        host.auto_wol_on_boot = true;
        host.shutdown_command = Some("ssh user@192.0.2.10 \"shutdown /s /t 0\"".to_owned());
        host.stream_override = Some(StreamSettingsOverride {
            resolution: Some(Resolution::P4k),
            fps: Some(FrameRate::Fps120),
            bitrate_kbps: Some(80_000),
            video_codec: Some(VideoCodec::Av1),
            audio_config: Some(AudioConfig::Surround51),
        });

        let mut cfg = AppConfig {
            performance_mode: true,
            show_perf_stats: true,
            check_updates_on_startup: false,
            ui_scale: UiScale::Scale115,
            grid_columns: 3,
            moonlight_bin: "/usr/local/bin/moonlight".to_owned(),
            stream: StreamSettings {
                resolution: Resolution::P1440,
                fps: FrameRate::Fps120,
                bitrate_kbps: 45_000,
                auto_bitrate: false,
                video_codec: VideoCodec::Hevc,
                enable_hdr: true,
                enable_yuv444: true,
                display_mode: DisplayMode::Fullscreen,
                audio_config: AudioConfig::Surround71,
                ..StreamSettings::default()
            },
            power: PowerConfig {
                auto_sleep: AutoSleepTimeout::Min30,
                screen_off: ScreenOffTimeout::Min15,
                lid_close: LidCloseAction::Suspend,
            },
            bluetooth: BluetoothConfig {
                auto_connect_controllers: true,
                auto_pair_controllers: true,
                auto_pair_discovery_mode: AutoPairDiscoveryMode::Periodic,
                known_controllers: vec!["AA:BB:CC:DD:EE:11".to_owned()],
            },
            locale: LocaleConfig {
                language: AppLanguage::Dutch,
                country: CountryRegion::Netherlands,
            },
            display: DisplayConfig {
                output: Some("HDMI-A-1".to_owned()),
                mode: Some("3840x2160@60.000000".to_owned()),
            },
            hosts: vec![host],
            ..AppConfig::default()
        };
        cfg.controller.profiles.insert(
            "AA:BB:CC:DD:EE:11".to_owned(),
            ControllerProfile {
                custom_name: Some("Couch Pad".to_owned()),
                custom_color_rgb: Some([255, 64, 128]),
                swap_confirm_cancel: Some(true),
                ui_control_always: true,
                bindings: Some(ControllerBindings::default()),
                hotkeys: Some(HotkeysConfig::default()),
            },
        );

        cfg.save_to_path(&path).unwrap();
        let loaded = AppConfig::load_from_path(&path).unwrap();
        assert_eq!(loaded, cfg);

        let bak_path = sibling_suffixed_path(&path, ".bak");
        assert!(bak_path.is_file());
        assert_eq!(AppConfig::load_from_path(&bak_path).unwrap(), cfg);

        // No leftover temp files.
        let leftover_tmps: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert_eq!(leftover_tmps.len(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_with_recovery_falls_back_to_backup_and_preserves_broken_file() {
        let unique = format!(
            "docked-bak-rec-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        let path = dir.join("config.toml");

        let cfg = AppConfig {
            performance_mode: true,
            display: DisplayConfig {
                output: Some("HDMI-A-1".to_owned()),
                mode: Some("1920x1080@60.000000".to_owned()),
            },
            hosts: vec![HostConfig::new("h1", "Desktop", "192.0.2.20")],
            ..AppConfig::default()
        };
        cfg.save_to_path(&path).unwrap();

        // Corrupt the primary file (simulating an interrupted write).
        fs::write(&path, "performance_mode = [corrupt").unwrap();

        let recovered = AppConfig::load_from_path_with_recovery(&path);
        assert_eq!(recovered, cfg);
        assert!(sibling_suffixed_path(&path, ".broken").is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_with_recovery_preserves_valid_sections_when_one_field_is_invalid() {
        let unique = format!(
            "docked-partial-rec-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");

        let partial = r#"
performance_mode = true
ui_scale = "nonexistent_future_scale"

[stream]
resolution = "1440p"
fps = "120"

[display]
output = "HDMI-A-1"
mode = "3840x2160@60.000000"

[[hosts]]
id = "h1"
name = "Gaming PC"
address = "192.0.2.30"
"#;
        fs::write(&path, partial).unwrap();

        let recovered = AppConfig::load_from_path_with_recovery(&path);
        assert!(recovered.performance_mode);
        assert_eq!(recovered.ui_scale, UiScale::default());
        assert_eq!(recovered.stream.resolution, Resolution::P1440);
        assert_eq!(recovered.stream.fps, FrameRate::Fps120);
        assert_eq!(recovered.display.output.as_deref(), Some("HDMI-A-1"));
        assert_eq!(
            recovered.display.mode.as_deref(),
            Some("3840x2160@60.000000")
        );
        assert_eq!(recovered.hosts.len(), 1);
        assert_eq!(recovered.hosts[0].address, "192.0.2.30");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrate_legacy_config_recovers_from_empty_target_file() {
        let unique = format!(
            "docked-empty-mig-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let legacy = root.join("game-launcher").join("config.toml");
        let target = root.join("docked").join("config.toml");

        let legacy_cfg = AppConfig {
            performance_mode: true,
            hosts: vec![HostConfig::new("h1", "Legacy PC", "192.0.2.40")],
            ..AppConfig::default()
        };
        legacy_cfg.save_to_path(&legacy).unwrap();
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"").unwrap();

        AppConfig::migrate_legacy_config_if_needed(&target);
        assert_eq!(AppConfig::load_from_path(&target).unwrap(), legacy_cfg);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn controller_lightbar_mode_defaults_round_trips_and_sets_sdl_env_overrides() {
        assert_eq!(
            ControllerLightbarMode::default(),
            ControllerLightbarMode::KeepDockedColor
        );
        assert_eq!(
            ControllerLightbarMode::KeepDockedColor.moonlight_env_overrides(),
            &[
                ("SDL_JOYSTICK_HIDAPI_PS4", "0"),
                ("SDL_JOYSTICK_HIDAPI_PS5", "0"),
            ]
        );
        assert_eq!(
            ControllerLightbarMode::GameControlled.moonlight_env_overrides(),
            &[]
        );
        assert_eq!(ControllerLightbarMode::Off.moonlight_env_overrides(), &[]);
        assert!(ControllerLightbarMode::KeepDockedColor.manages_sysfs_leds());
        assert!(ControllerLightbarMode::GameControlled.manages_sysfs_leds());
        assert!(!ControllerLightbarMode::Off.manages_sysfs_leds());

        let mut cfg = AppConfig::default();
        cfg.controller.lightbar_mode = ControllerLightbarMode::GameControlled;
        let toml_str = toml::to_string(&cfg).unwrap();
        let loaded = AppConfig::load_from_str(&toml_str).unwrap();
        assert_eq!(
            loaded.controller.lightbar_mode,
            ControllerLightbarMode::GameControlled
        );
    }

    #[test]
    fn stream_health_config_defaults_and_round_trips_under_section() {
        let def = StreamHealthConfig::default();
        assert!(def.pre_stream_checks);
        assert!(def.pre_stream_warning_prompts);
        assert!(def.post_stream_analysis);
        assert!(def.post_stream_alerts);
        assert!(def.warnings_enabled());
        assert!(def.alerts_enabled());

        let partial = AppConfig::load_from_str(
            "[stream_health]\npre_stream_checks = false\npost_stream_alerts = false\n",
        )
        .unwrap();
        assert!(!partial.stream_health.pre_stream_checks);
        assert!(partial.stream_health.pre_stream_warning_prompts);
        assert!(!partial.stream_health.warnings_enabled());
        assert!(partial.stream_health.post_stream_analysis);
        assert!(!partial.stream_health.post_stream_alerts);
        assert!(!partial.stream_health.alerts_enabled());

        let serialized = toml::to_string(&partial).unwrap();
        assert!(serialized.contains("[stream_health]"));
        let reloaded = AppConfig::load_from_str(&serialized).unwrap();
        assert_eq!(reloaded.stream_health, partial.stream_health);
    }
}
