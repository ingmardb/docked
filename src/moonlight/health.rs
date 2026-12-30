//! Layer 1 (Pre-Stream Flight Check) and Layer 2 (Post-Stream Moonlight Telemetry Analyzer).
//!
//! Designed for zero overhead during active streaming:
//! - Pre-launch flight checks use cached hardware-decode state and instant local display checks
//!   (never running slow network probes on launch).
//! - Post-stream telemetry captures Moonlight stdout/stderr via a direct OS file descriptor
//!   (`Stdio::from(file)`) into a single overwritten `tmpfs` file (`$XDG_RUNTIME_DIR`) and parses
//!   strictly *after* the Moonlight child process exits.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use tokio::net::TcpStream;

use crate::config::{FrameRate, VideoCodec, VideoDecoder};
use crate::moonlight::wol::MOONLIGHT_HTTP_PORT;
#[cfg(target_os = "linux")]
use crate::system::{resolve_effective_xdg_runtime_dir, run_linux_command_capture};

#[cfg(target_os = "linux")]
const VAINFO_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(target_os = "linux")]
const JOURNAL_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(target_os = "linux")]
const IW_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(target_os = "linux")]
const LAN_PING_TIMEOUT: Duration = Duration::from_secs(6);
const LAN_PROBE_SAMPLES: usize = 25;
const LAN_TCP_SAMPLE_INTERVAL: Duration = Duration::from_millis(80);
const LAN_TCP_CONNECT_TIMEOUT: Duration = Duration::from_millis(800);
const MAX_CAPTURE_LOG_READ_BYTES: usize = 2 * 1024 * 1024;

/// Severity grade assigned to a Stream Health check or post-stream diagnosis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HealthSeverity {
    /// Pipeline check passed cleanly with no pacing or bottleneck issues.
    Healthy,
    /// Informational note (e.g., tiny fractional Hz drift or optional tool missing).
    Info,
    /// Noticeable pacing, jitter, or configuration mismatch that may cause hitching.
    Warning,
    /// Severe bottleneck or framerate mismatch likely causing heavy drops or stutter.
    Critical,
}

impl HealthSeverity {
    /// Short uppercase badge text rendered next to check cards.
    #[must_use]
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Healthy => "OK",
            Self::Info => "INFO",
            Self::Warning => "WARN",
            Self::Critical => "CRITICAL",
        }
    }
}

/// A single diagnostic finding produced by Layer 1 or Layer 2 analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthFinding {
    /// Short category title (e.g., `"Display Hz vs. Stream FPS"`).
    pub category: String,
    /// Severity grade.
    pub severity: HealthSeverity,
    /// Concise human-readable summary.
    pub summary: String,
    /// Optional concrete, actionable fix suggestion.
    pub suggestion: Option<String>,
}

/// Cached Linux VA-API hardware decode profile capabilities parsed from `vainfo`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "tracks tool availability plus 3 independent VA-API codec decode flags (H.264/HEVC/AV1)"
)]
pub struct VaapiCapabilities {
    /// Whether `vainfo` was installed and executed cleanly.
    pub tool_available: bool,
    /// Hardware decode (`VAEntrypointVLD`) available for `H.264`.
    pub h264: bool,
    /// Hardware decode (`VAEntrypointVLD`) available for `HEVC` (`H.265`).
    pub hevc: bool,
    /// Hardware decode (`VAEntrypointVLD`) available for `AV1`.
    pub av1: bool,
    /// Optional VA-API driver version string reported by `vainfo`.
    pub driver_summary: Option<String>,
}

impl VaapiCapabilities {
    /// Returns whether hardware decode is supported for `codec`.
    #[must_use]
    pub const fn supports_codec(&self, codec: VideoCodec) -> bool {
        match codec {
            VideoCodec::Auto => self.h264 || self.hevc || self.av1,
            VideoCodec::H264 => self.h264,
            VideoCodec::Hevc => self.hevc,
            VideoCodec::Av1 => self.av1,
        }
    }

    /// Formats a comma-separated list of supported hardware codecs.
    #[must_use]
    pub fn supported_codecs_label(&self) -> String {
        let mut names = Vec::with_capacity(3);
        if self.h264 {
            names.push("H.264");
        }
        if self.hevc {
            names.push("HEVC");
        }
        if self.av1 {
            names.push("AV1");
        }
        if names.is_empty() {
            "none".to_owned()
        } else {
            names.join(", ")
        }
    }
}

/// Result of an on-demand short LAN jitter probe (~25 samples over ~2-3s) plus Wi-Fi link info.
#[derive(Debug, Clone, PartialEq)]
pub struct LanJitterProbeResult {
    /// Human-readable target label (e.g., `"Gaming PC (192.0.2.10)"`).
    pub target_label: String,
    /// Median RTT in milliseconds.
    pub median_rtt_ms: Option<f32>,
    /// 99th-percentile RTT in milliseconds.
    pub p99_rtt_ms: Option<f32>,
    /// Jitter computed as mean absolute deviation around the median (in ms).
    pub jitter_mad_ms: Option<f32>,
    /// Packet loss percentage (`0.0..=100.0`).
    pub packet_loss_pct: f32,
    /// Number of successful samples collected.
    pub sample_count: usize,
    /// Whether TCP port handshakes were used instead of ICMP ping.
    pub used_tcp_fallback: bool,
    /// Active Wi-Fi power-save state on Linux (`Some(true)` = power save ON), if detected.
    pub wifi_power_save: Option<bool>,
    /// Active Wi-Fi frequency band (e.g., `"5 GHz"`, `"2.4 GHz"`, `"6 GHz"`), if detected.
    pub wifi_band: Option<String>,
    /// Active link type (`"Ethernet"` or `"Wi-Fi"`), if detected.
    pub link_type: Option<String>,
}

/// Complete Layer 1 Pre-Stream Flight Check report.
#[derive(Debug, Clone, PartialEq)]
pub struct PreStreamFlightReport {
    /// Target Moonlight stream FPS evaluated.
    pub target_fps: u32,
    /// Active client display refresh rate in Hz (exact float when known).
    pub display_hz: Option<f32>,
    /// Configured Moonlight video codec evaluated.
    pub codec: VideoCodec,
    /// Ordered diagnostic findings.
    pub findings: Vec<HealthFinding>,
    /// Optional 1-click FPS fix (sets stream FPS to [`FrameRate::MatchDisplay`]).
    pub suggested_match_fps: Option<FrameRate>,
    /// Optional on-demand LAN jitter probe result (only populated on manual health check).
    pub lan_probe: Option<LanJitterProbeResult>,
}

impl PreStreamFlightReport {
    /// Returns `true` if any finding has [`HealthSeverity::Critical`].
    #[must_use]
    pub fn has_critical(&self) -> bool {
        self.findings
            .iter()
            .any(|f| f.severity == HealthSeverity::Critical)
    }

    /// Returns the worst severity across all findings.
    #[must_use]
    pub fn overall_severity(&self) -> HealthSeverity {
        self.findings
            .iter()
            .map(|f| f.severity)
            .max()
            .unwrap_or(HealthSeverity::Healthy)
    }

    /// Returns `(critical_count, warning_count, healthy_count)`.
    #[must_use]
    pub fn summary_counts(&self) -> (usize, usize, usize) {
        let mut critical = 0;
        let mut warn = 0;
        let mut ok = 0;
        for f in &self.findings {
            match f.severity {
                HealthSeverity::Critical => critical += 1,
                HealthSeverity::Warning => warn += 1,
                HealthSeverity::Healthy => ok += 1,
                HealthSeverity::Info => {}
            }
        }
        (critical, warn, ok)
    }
}

/// Parsed Moonlight Qt session telemetry block emitted at stream teardown.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MoonlightSessionStats {
    /// `Incoming frame rate from network:` in FPS.
    pub incoming_fps: Option<f32>,
    /// `Decoding frame rate:` in FPS.
    pub decoding_fps: Option<f32>,
    /// `Rendering frame rate:` in FPS.
    pub rendering_fps: Option<f32>,
    /// `Host processing latency min/max/average:` minimum in ms.
    pub host_latency_min_ms: Option<f32>,
    /// `Host processing latency min/max/average:` maximum in ms.
    pub host_latency_max_ms: Option<f32>,
    /// `Host processing latency min/max/average:` average in ms.
    pub host_latency_avg_ms: Option<f32>,
    /// `Frames dropped by your network connection:` in percent.
    pub network_drops_pct: Option<f32>,
    /// `Frames dropped due to network jitter:` in percent.
    pub jitter_drops_pct: Option<f32>,
    /// `Average network latency:` in ms.
    pub avg_net_latency_ms: Option<f32>,
    /// Network latency variance in ms.
    pub net_variance_ms: Option<f32>,
    /// `Average decoding time:` in ms.
    pub avg_decode_ms: Option<f32>,
    /// `Average frame queue delay:` in ms.
    pub avg_frame_queue_ms: Option<f32>,
    /// `Average rendering time` in ms.
    pub avg_render_ms: Option<f32>,
}

impl MoonlightSessionStats {
    fn populated_field_count(&self) -> usize {
        [
            self.incoming_fps.is_some(),
            self.decoding_fps.is_some(),
            self.rendering_fps.is_some(),
            self.host_latency_avg_ms.is_some(),
            self.network_drops_pct.is_some(),
            self.jitter_drops_pct.is_some(),
            self.avg_net_latency_ms.is_some(),
            self.avg_decode_ms.is_some(),
            self.avg_frame_queue_ms.is_some(),
            self.avg_render_ms.is_some(),
        ]
        .into_iter()
        .filter(|&b| b)
        .count()
    }

    fn is_complete(&self) -> bool {
        self.populated_field_count() >= 3 && self.incoming_fps.unwrap_or(0.0) > 0.0
    }
}

/// Counts of key warning patterns scanned across the full Moonlight session log.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MoonlightLogWarnings {
    /// Occurrences of `Presentation wait timed out`.
    pub presentation_wait_timeouts: usize,
    /// Occurrences of `Unrecoverable frame`.
    pub unrecoverable_frames: usize,
    /// Occurrences of `Network dropped`.
    pub network_dropped_warnings: usize,
    /// Whether the log indicated fallback to software video decoding.
    pub software_decoder_detected: bool,
}

/// Complete Layer 2 Post-Stream Moonlight Telemetry Analysis report.
#[derive(Debug, Clone, PartialEq)]
pub struct PostStreamReport {
    /// Streaming host display name.
    pub host_name: String,
    /// Streamed application name.
    pub app_name: String,
    /// Configured Moonlight target FPS for the session.
    pub target_fps: u32,
    /// Active client display refresh rate in Hz, if known.
    pub display_hz: Option<f32>,
    /// Configured Moonlight codec for the session.
    pub codec: VideoCodec,
    /// Parsed stats block (or `None` if Moonlight exited before emitting stats).
    pub stats: Option<MoonlightSessionStats>,
    /// Session-wide warning counters.
    pub warnings: MoonlightLogWarnings,
    /// Deterministic diagnosis findings with concrete fix suggestions.
    pub findings: Vec<HealthFinding>,
    /// Overall health severity for the session.
    pub overall: HealthSeverity,
    /// Path to the raw Moonlight log analyzed (if any).
    pub source_log_path: Option<String>,
    /// Path where the human-readable report was persisted (`stream-health-report.log`).
    pub report_path: Option<String>,
}

impl PostStreamReport {
    /// Returns a concise non-intrusive toast string when severe drops or pacing mismatches
    /// occurred, or `None` when the session was healthy/informational.
    #[must_use]
    pub fn alert_toast_message(&self) -> Option<String> {
        if self.overall < HealthSeverity::Warning {
            return None;
        }
        let primary = self
            .findings
            .iter()
            .max_by_key(|f| f.severity)
            .map_or("Stream issue detected", |f| f.category.as_str());
        let prefix = if self.overall == HealthSeverity::Critical {
            "Stream Health Critical"
        } else {
            "Stream Health Warning"
        };
        Some(format!(
            "{prefix}: {primary} — open Streaming -> View Last Stream Report"
        ))
    }
}

// ---------------------------------------------------------------------------
// Layer 1: Display Hz vs. Target FPS, VA-API, Compositor, and On-Demand LAN
// ---------------------------------------------------------------------------

/// Evaluates client display refresh rate (`display_hz`) against configured Moonlight `target_fps`,
/// returning a [`HealthFinding`] and an optional 1-click [`FrameRate`] fix.
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "explicitly classifies target>Hz, non-integer ratio, fractional Hz drift, and exact lock cases"
)]
pub fn evaluate_refresh_rate_match(
    display_hz: f32,
    target_fps: u32,
) -> (HealthFinding, Option<FrameRate>) {
    #[expect(
        clippy::cast_precision_loss,
        reason = "target FPS (10..=480) fits exactly in f32"
    )]
    let target_f = target_fps as f32;

    if display_hz <= 0.0 || target_fps == 0 {
        return (
            HealthFinding {
                category: "Display Hz vs. Stream FPS".to_owned(),
                severity: HealthSeverity::Info,
                summary: format!(
                    "Target {target_fps} FPS (client display refresh rate could not be read)"
                ),
                suggestion: None,
            },
            None,
        );
    }

    // Case 1: Target FPS exceeds Display Hz (e.g. 60 FPS on a 30 Hz 4K EDID default).
    if target_f > display_hz + 0.5 {
        return (
            HealthFinding {
                category: "Display Hz vs. Stream FPS".to_owned(),
                severity: HealthSeverity::Critical,
                summary: format!(
                    "Stream targets {target_fps} FPS, but display is running at {display_hz:.2} Hz — excess frames will be dropped"
                ),
                suggestion: Some(
                    "Set Stream FPS to Match Display or raise the output refresh rate in Display & Audio."
                        .to_owned(),
                ),
            },
            Some(FrameRate::MatchDisplay),
        );
    }

    // Case 2: Display Hz is higher than Target FPS — check integer divisibility (e.g. 60 on 144 Hz / 75 Hz).
    if display_hz > target_f + 1.0 {
        let ratio = display_hz / target_f;
        let nearest_int = ratio.round().max(1.0);
        let frac_err = (ratio - nearest_int).abs();
        if frac_err > 0.03 {
            return (
                HealthFinding {
                    category: "Display Hz vs. Stream FPS".to_owned(),
                    severity: HealthSeverity::Warning,
                    summary: format!(
                        "{target_fps} FPS on {display_hz:.2} Hz is a non-integer ratio ({ratio:.2}x) — causes uneven pacing judder"
                    ),
                    suggestion: Some(
                        "Set Stream FPS to Match Display or pick an even divisor of your display refresh rate."
                            .to_owned(),
                    ),
                },
                Some(FrameRate::MatchDisplay),
            );
        }

        // Integer multiple (e.g. 60 FPS on 120 Hz or 119.88 Hz): check fractional drift per cadence step.
        let effective_hz = display_hz / nearest_int;
        let delta = (effective_hz - target_f).abs();
        if delta > 0.02 && delta < 1.0 {
            let cadence_secs = 1.0 / delta;
            return (
                HealthFinding {
                    category: "Display Hz vs. Stream FPS".to_owned(),
                    severity: HealthSeverity::Info,
                    summary: format!(
                        "{target_fps} FPS on {display_hz:.2} Hz ({nearest_int:.0}:1) has {delta:.2} Hz fractional drift (~1 hitch every {cadence_secs:.1}s)"
                    ),
                    suggestion: Some(
                        "Enable Moonlight Frame Pacing or pick an exact integer refresh mode if available."
                            .to_owned(),
                    ),
                },
                None,
            );
        }

        return (
            HealthFinding {
                category: "Display Hz vs. Stream FPS".to_owned(),
                severity: HealthSeverity::Healthy,
                summary: format!(
                    "{target_fps} FPS divides {display_hz:.2} Hz cleanly ({nearest_int:.0}:1 lock)"
                ),
                suggestion: None,
            },
            None,
        );
    }

    // Case 3: Near 1:1 — distinguish fractional drift (e.g. 59.94 Hz vs 60 FPS) from exact lock (59.998 Hz vs 60 FPS).
    let delta = (display_hz - target_f).abs();
    if delta > 0.02 && delta < 1.0 {
        let cadence_secs = 1.0 / delta;
        return (
            HealthFinding {
                category: "Display Hz vs. Stream FPS".to_owned(),
                severity: HealthSeverity::Info,
                summary: format!(
                    "Display is {display_hz:.2} Hz vs. {target_fps} FPS ({delta:.2} Hz fractional drift — ~1 pacing hitch every {cadence_secs:.1}s)"
                ),
                suggestion: Some(
                    "Enable Moonlight Frame Pacing or switch to an exact 60.00 Hz display mode if supported."
                        .to_owned(),
                ),
            },
            None,
        );
    }

    (
        HealthFinding {
            category: "Display Hz vs. Stream FPS".to_owned(),
            severity: HealthSeverity::Healthy,
            summary: format!(
                "{target_fps} FPS matches {display_hz:.3} Hz display cleanly (1:1 lock)"
            ),
            suggestion: None,
        },
        None,
    )
}

/// Parses `vainfo` stdout/stderr to detect VA-API hardware video decode (`VAEntrypointVLD`)
/// support for `H.264`, `HEVC`, and `AV1`.
#[must_use]
pub fn parse_vainfo_output(output: &str) -> VaapiCapabilities {
    let mut caps = VaapiCapabilities {
        tool_available: true,
        ..VaapiCapabilities::default()
    };

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if caps.driver_summary.is_none()
            && let Some(idx) = line.find("Driver version:")
        {
            let rest = line[idx + "Driver version:".len()..].trim();
            if !rest.is_empty() {
                caps.driver_summary = Some(rest.to_owned());
            }
        }
        if !line.contains("VAEntrypointVLD") {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if upper.contains("VAPROFILEH264") {
            caps.h264 = true;
        }
        if upper.contains("VAPROFILEHEVC") {
            caps.hevc = true;
        }
        if upper.contains("VAPROFILEAV1") {
            caps.av1 = true;
        }
    }

    caps
}

/// Evaluates whether the client supports hardware decoding for `codec` / `decoder`.
#[must_use]
pub fn evaluate_hardware_decode(
    caps: Option<&VaapiCapabilities>,
    codec: VideoCodec,
    decoder: VideoDecoder,
) -> HealthFinding {
    if decoder == VideoDecoder::Software {
        return HealthFinding {
            category: "Hardware Decode".to_owned(),
            severity: HealthSeverity::Warning,
            summary: "Moonlight video decoder is forced to Software".to_owned(),
            suggestion: Some(
                "Switch Video Decoder to Auto or Hardware in Streaming settings for lower decode latency."
                    .to_owned(),
            ),
        };
    }

    let Some(caps) = caps.filter(|c| c.tool_available) else {
        return HealthFinding {
            category: "Hardware Decode".to_owned(),
            severity: HealthSeverity::Info,
            summary: if cfg!(target_os = "linux") {
                "vainfo unavailable — VA-API hardware decode check skipped".to_owned()
            } else {
                "VA-API hardware decode probe runs on Linux clients".to_owned()
            },
            suggestion: None,
        };
    };

    if caps.supports_codec(codec) {
        let detail = caps
            .driver_summary
            .as_deref()
            .map_or_else(String::new, |d| format!(" ({d})"));
        return HealthFinding {
            category: "Hardware Decode".to_owned(),
            severity: HealthSeverity::Healthy,
            summary: format!(
                "{} hardware decode available — VA-API profiles: {}{detail}",
                codec.label(),
                caps.supported_codecs_label()
            ),
            suggestion: None,
        };
    }

    let available = caps.supported_codecs_label();
    if codec == VideoCodec::Auto {
        HealthFinding {
            category: "Hardware Decode".to_owned(),
            severity: HealthSeverity::Warning,
            summary: "No VA-API H.264/HEVC/AV1 decode profiles detected — Moonlight may fall back to software decode".to_owned(),
            suggestion: Some(
                "Verify mesa-va-drivers / intel-media-va-driver installation or lower stream resolution."
                    .to_owned(),
            ),
        }
    } else {
        HealthFinding {
            category: "Hardware Decode".to_owned(),
            severity: HealthSeverity::Critical,
            summary: format!(
                "Selected codec {} has no VA-API hardware decode support on this client (supported: {available})",
                codec.label()
            ),
            suggestion: Some(format!(
                "Switch Video Codec to Auto or a supported hardware codec ({available})."
            )),
        }
    }
}

/// Scans `drm_dir` (normally `/sys/class/drm`) and returns connector names whose `enabled` file
/// reads `"enabled"`.
#[must_use]
pub fn count_enabled_drm_outputs_in_dir(drm_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(drm_dir) else {
        return Vec::new();
    };
    let mut enabled = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || !name.contains('-') {
            continue;
        }
        let Ok(state) = std::fs::read_to_string(entry.path().join("enabled")) else {
            continue;
        };
        if state.trim().eq_ignore_ascii_case("enabled") {
            let short = name.split_once('-').map_or(name.as_str(), |(_, rest)| rest);
            enabled.push(short.to_owned());
        }
    }
    enabled.sort();
    enabled
}

/// Returns `true` when log text contains wlroots/DRM `Atomic commit failed: Device or resource busy`.
#[must_use]
pub fn log_contains_atomic_commit_busy(log_text: &str) -> bool {
    let lower = log_text.to_ascii_lowercase();
    lower.contains("atomic commit failed") && lower.contains("device or resource busy")
}

/// Produces compositor & display-link findings from enabled DRM outputs and atomic-commit check.
#[must_use]
pub fn evaluate_compositor_health(
    enabled_outputs: &[String],
    atomic_commit_busy: bool,
) -> Vec<HealthFinding> {
    let mut findings = Vec::new();

    if enabled_outputs.len() > 1 {
        findings.push(HealthFinding {
            category: "Compositor & Outputs".to_owned(),
            severity: HealthSeverity::Warning,
            summary: format!(
                "{} display outputs active simultaneously ({}) — dual-pipe refresh clocks can cause stutter",
                enabled_outputs.len(),
                enabled_outputs.join(", ")
            ),
            suggestion: Some(
                "Disable unused internal/secondary displays so only the TV/target output is driven."
                    .to_owned(),
            ),
        });
    } else if enabled_outputs.len() == 1 {
        findings.push(HealthFinding {
            category: "Compositor & Outputs".to_owned(),
            severity: HealthSeverity::Healthy,
            summary: format!("Single active display output ({})", enabled_outputs[0]),
            suggestion: None,
        });
    }

    if atomic_commit_busy {
        findings.push(HealthFinding {
            category: "DRM Atomic Commit".to_owned(),
            severity: HealthSeverity::Warning,
            summary: "Detected 'Atomic commit failed: Device or resource busy' in compositor logs"
                .to_owned(),
            suggestion: Some(
                "Test setting WLR_DRM_NO_ATOMIC=1 in cage@.service to avoid Wayland frame-pacing stalls."
                    .to_owned(),
            ),
        });
    }

    findings
}

/// Parses `iw dev <iface> get power_save` output (`Some(true)` = ON, `Some(false)` = OFF).
#[must_use]
pub fn parse_iw_power_save(output: &str) -> Option<bool> {
    for line in output.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some((_, val)) = lower.split_once("power save:") {
            let trimmed = val.trim();
            if trimmed == "on" {
                return Some(true);
            }
            if trimmed == "off" {
                return Some(false);
            }
        }
    }
    None
}

/// Parses `iw dev <iface> link` frequency into a band label (`"2.4 GHz"`, `"5 GHz"`, `"6 GHz"`).
#[must_use]
pub fn parse_iw_link_band(output: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("freq:") {
            let mhz: f32 = rest.split_whitespace().next()?.parse().ok()?;
            if mhz >= 5925.0 {
                return Some("6 GHz".to_owned());
            }
            if mhz >= 4900.0 {
                return Some("5 GHz".to_owned());
            }
            if mhz >= 2400.0 {
                return Some("2.4 GHz".to_owned());
            }
        }
    }
    None
}

/// Computes `(median_ms, p99_ms, mad_jitter_ms)` from a slice of RTT samples in milliseconds.
#[must_use]
pub fn compute_rtt_distribution(samples: &[f32]) -> Option<(f32, f32, f32)> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted: Vec<f32> = samples
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(f32::total_cmp);

    let len = sorted.len();
    let median = if len.is_multiple_of(2) {
        f32::midpoint(sorted[len / 2 - 1], sorted[len / 2])
    } else {
        sorted[len / 2]
    };

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "p99 index is bounded strictly within 0..len"
    )]
    let p99_idx = (((len as f32) * 0.99).ceil() as usize)
        .saturating_sub(1)
        .min(len - 1);
    let p99 = sorted[p99_idx];

    #[expect(
        clippy::cast_precision_loss,
        reason = "sample count (~25) fits exactly in f32"
    )]
    let mad = sorted.iter().map(|s| (s - median).abs()).sum::<f32>() / (len as f32);

    Some((median, p99, mad))
}

/// Parses individual `time=X.Y ms` reply samples and packet loss from `ping` stdout.
#[must_use]
pub fn parse_ping_samples_and_loss(stdout: &str, expected_count: usize) -> (Vec<f32>, f32) {
    let mut samples = Vec::new();
    let mut parsed_loss: Option<f32> = None;

    for line in stdout.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(idx) = lower.find("time=") {
            let after = &lower[idx + 5..];
            if let Some(token) = after.split_whitespace().next()
                && let Some(ms) = parse_locale_f32(token)
            {
                samples.push(ms);
            }
        } else if lower.contains("time<1ms") {
            samples.push(0.5);
        }

        if lower.contains("loss") {
            for tok in lower.split_whitespace() {
                if let Some(pct_str) = tok.strip_suffix('%')
                    && let Some(pct) = parse_locale_f32(pct_str.trim_start_matches('('))
                {
                    parsed_loss = Some(pct.clamp(0.0, 100.0));
                    break;
                }
            }
        }
    }

    let loss = parsed_loss.unwrap_or_else(|| {
        if expected_count == 0 {
            0.0
        } else {
            let lost = expected_count.saturating_sub(samples.len());
            #[expect(
                clippy::cast_precision_loss,
                reason = "expected_count is ~25 and fits exactly in f32"
            )]
            let pct = (lost as f32 / expected_count as f32) * 100.0;
            pct.clamp(0.0, 100.0)
        }
    });

    (samples, loss)
}

/// Evaluates an on-demand [`LanJitterProbeResult`] into Layer 1 [`HealthFinding`] entries.
#[must_use]
pub fn evaluate_lan_probe(probe: &LanJitterProbeResult) -> Vec<HealthFinding> {
    let mut findings = Vec::new();
    let method = if probe.used_tcp_fallback {
        "TCP"
    } else {
        "ICMP"
    };

    if probe.sample_count == 0 {
        findings.push(HealthFinding {
            category: "LAN Jitter Probe".to_owned(),
            severity: HealthSeverity::Critical,
            summary: format!(
                "Host {} did not respond to {method} probes",
                probe.target_label
            ),
            suggestion: Some(
                "Verify the host PC is powered on, awake, and reachable on the same LAN."
                    .to_owned(),
            ),
        });
    } else {
        let med = probe.median_rtt_ms.unwrap_or(0.0);
        let p99 = probe.p99_rtt_ms.unwrap_or(med);
        let mad = probe.jitter_mad_ms.unwrap_or(0.0);
        let loss = probe.packet_loss_pct;

        let severity = if loss >= 2.0 || mad >= 8.0 || p99 >= 40.0 {
            HealthSeverity::Critical
        } else if loss > 0.0 || mad >= 3.0 || p99 >= 15.0 {
            HealthSeverity::Warning
        } else {
            HealthSeverity::Healthy
        };

        let suggestion = (severity >= HealthSeverity::Warning).then(|| {
            "Prefer wired Ethernet or 5 GHz Wi-Fi, disable Wi-Fi power-save, or lower stream bitrate."
                .to_owned()
        });

        findings.push(HealthFinding {
            category: "LAN Jitter Probe".to_owned(),
            severity,
            summary: format!(
                "{} ({method}, {} samples): median {med:.1} ms • p99 {p99:.1} ms • jitter {mad:.2} ms • loss {loss:.1}%",
                probe.target_label, probe.sample_count
            ),
            suggestion,
        });
    }

    if probe.wifi_power_save == Some(true) {
        findings.push(HealthFinding {
            category: "Wi-Fi Power Save".to_owned(),
            severity: HealthSeverity::Warning,
            summary: "Wi-Fi power-save is ON — can introduce periodic latency spikes during streaming"
                .to_owned(),
            suggestion: Some(
                "Disable Wi-Fi power-save (e.g. `iw dev <iface> set power_save off` or NetworkManager wifi.powersave=2)."
                    .to_owned(),
            ),
        });
    } else if let Some(band) = probe.wifi_band.as_deref() {
        if band == "2.4 GHz" {
            findings.push(HealthFinding {
                category: "Wi-Fi Link Band".to_owned(),
                severity: HealthSeverity::Warning,
                summary: "Connected on 2.4 GHz Wi-Fi — shares spectrum with Bluetooth controllers"
                    .to_owned(),
                suggestion: Some(
                    "Connect to a 5 GHz / 6 GHz SSID or wired Ethernet to avoid Bluetooth/Wi-Fi jitter."
                        .to_owned(),
                ),
            });
        } else {
            let ps_note = match probe.wifi_power_save {
                Some(false) => " • power-save OFF",
                _ => "",
            };
            findings.push(HealthFinding {
                category: "Wi-Fi Link".to_owned(),
                severity: HealthSeverity::Healthy,
                summary: format!("Active Wi-Fi on {band}{ps_note}"),
                suggestion: None,
            });
        }
    } else if probe.link_type.as_deref() == Some("Ethernet") {
        findings.push(HealthFinding {
            category: "Network Link".to_owned(),
            severity: HealthSeverity::Healthy,
            summary: "Active wired Ethernet link".to_owned(),
            suggestion: None,
        });
    }

    findings
}

/// Probes VA-API hardware decode capabilities once on Linux (`vainfo`), degrading gracefully if
/// `vainfo` is unavailable or on non-Linux platforms.
pub async fn probe_vaapi_capabilities() -> VaapiCapabilities {
    #[cfg(target_os = "linux")]
    {
        match run_linux_command_capture("vainfo", &[], VAINFO_TIMEOUT).await {
            Ok(out) => {
                let combined = format!("{}\n{}", out.stdout, out.stderr);
                if out.success || combined.contains("VAEntrypointVLD") {
                    parse_vainfo_output(&combined)
                } else {
                    VaapiCapabilities::default()
                }
            }
            Err(_) => VaapiCapabilities::default(),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        VaapiCapabilities::default()
    }
}

/// Runs the Layer 1 Pre-Stream Flight Check.
///
/// - When `include_lan_probe` is `false` (pre-launch mode): runs ONLY fast local checks
///   (Display Hz vs. FPS, cached VA-API hardware decode, and active DRM outputs) with zero
///   network probes.
/// - When `include_lan_probe` is `true` (manual **Run Stream Health Check**): also inspects
///   compositor journal logs for DRM atomic-commit stalls and runs the short ~25-sample LAN
///   jitter + Wi-Fi power-save probe against `host_target` when provided.
pub async fn run_pre_stream_flight_check(
    display_hz: Option<f32>,
    target_fps: u32,
    codec: VideoCodec,
    decoder: VideoDecoder,
    cached_vaapi: Option<&VaapiCapabilities>,
    include_lan_probe: bool,
    host_target: Option<(String, String)>,
) -> PreStreamFlightReport {
    let mut findings = Vec::new();

    // 1. Client Display Hz vs. Target FPS.
    let (hz_finding, suggested_match_fps) = match display_hz {
        Some(hz) => evaluate_refresh_rate_match(hz, target_fps),
        None => (
            HealthFinding {
                category: "Display Hz vs. Stream FPS".to_owned(),
                severity: HealthSeverity::Info,
                summary: format!(
                    "Target {target_fps} FPS (active display refresh rate unavailable)"
                ),
                suggestion: None,
            },
            None,
        ),
    };
    findings.push(hz_finding);

    // 2. Hardware decode capability.
    findings.push(evaluate_hardware_decode(cached_vaapi, codec, decoder));

    // 3. Compositor / DRM output health (Linux, read-only, non-root).
    #[cfg(target_os = "linux")]
    {
        let enabled_outputs = tokio::task::spawn_blocking(|| {
            count_enabled_drm_outputs_in_dir(Path::new("/sys/class/drm"))
        })
        .await
        .unwrap_or_default();

        let atomic_busy = if include_lan_probe {
            check_linux_atomic_commit_busy().await
        } else {
            false
        };
        findings.extend(evaluate_compositor_health(&enabled_outputs, atomic_busy));
    }

    // 4. Optional on-demand LAN jitter + Wi-Fi power-save probe (NEVER on launch).
    let lan_probe = if include_lan_probe {
        if let Some((name, addr)) = host_target {
            let probe = run_lan_jitter_probe(&name, &addr).await;
            findings.extend(evaluate_lan_probe(&probe));
            Some(probe)
        } else {
            findings.push(HealthFinding {
                category: "LAN Jitter Probe".to_owned(),
                severity: HealthSeverity::Info,
                summary: "No streaming PC configured — skipped LAN jitter probe".to_owned(),
                suggestion: Some(
                    "Add a streaming PC in Streaming settings to benchmark LAN latency & jitter."
                        .to_owned(),
                ),
            });
            None
        }
    } else {
        None
    };

    PreStreamFlightReport {
        target_fps,
        display_hz,
        codec,
        findings,
        suggested_match_fps,
        lan_probe,
    }
}

#[cfg(target_os = "linux")]
async fn check_linux_atomic_commit_busy() -> bool {
    for args in [
        &["--user", "-b", "--no-pager", "-n", "250", "--quiet"][..],
        &["-b", "--no-pager", "-n", "250", "--quiet"][..],
    ] {
        if let Ok(out) = run_linux_command_capture("journalctl", args, JOURNAL_TIMEOUT).await
            && (log_contains_atomic_commit_busy(&out.stdout)
                || log_contains_atomic_commit_busy(&out.stderr))
        {
            return true;
        }
    }
    false
}

async fn run_lan_jitter_probe(host_name: &str, host_addr: &str) -> LanJitterProbeResult {
    let trimmed = host_addr.trim();
    let target_label = if host_name.trim().is_empty() || host_name == trimmed {
        trimmed.to_owned()
    } else {
        format!("{host_name} ({trimmed})")
    };

    let mut samples: Vec<f32> = Vec::new();
    let mut packet_loss_pct = 100.0;
    let mut used_tcp_fallback = false;

    #[cfg(target_os = "linux")]
    {
        let count_arg = LAN_PROBE_SAMPLES.to_string();
        if let Ok(out) = run_linux_command_capture(
            "ping",
            &["-n", "-c", &count_arg, "-i", "0.08", "-W", "1", trimmed],
            LAN_PING_TIMEOUT,
        )
        .await
        {
            let (parsed_samples, loss) =
                parse_ping_samples_and_loss(&out.stdout, LAN_PROBE_SAMPLES);
            if !parsed_samples.is_empty() {
                samples = parsed_samples;
                packet_loss_pct = loss;
            }
        }
    }

    if samples.is_empty() {
        used_tcp_fallback = true;
        let endpoint = format!("{trimmed}:{MOONLIGHT_HTTP_PORT}");
        let mut successes = 0_usize;
        for idx in 0..LAN_PROBE_SAMPLES {
            let started = Instant::now();
            if tokio::time::timeout(LAN_TCP_CONNECT_TIMEOUT, TcpStream::connect(&endpoint))
                .await
                .is_ok_and(|res| res.is_ok())
            {
                samples.push(started.elapsed().as_secs_f32() * 1000.0);
                successes += 1;
            }
            if idx + 1 < LAN_PROBE_SAMPLES {
                tokio::time::sleep(LAN_TCP_SAMPLE_INTERVAL).await;
            }
        }
        let lost = LAN_PROBE_SAMPLES.saturating_sub(successes);
        #[expect(
            clippy::cast_precision_loss,
            reason = "LAN_PROBE_SAMPLES is 25 and fits exactly in f32"
        )]
        let pct = (lost as f32 / LAN_PROBE_SAMPLES as f32) * 100.0;
        packet_loss_pct = pct.clamp(0.0, 100.0);
    }

    let (median_rtt_ms, p99_rtt_ms, jitter_mad_ms) = match compute_rtt_distribution(&samples) {
        Some((med, p99, mad)) => (Some(med), Some(p99), Some(mad)),
        None => (None, None, None),
    };

    #[cfg(target_os = "linux")]
    let (wifi_power_save, wifi_band, link_type) = probe_linux_wifi_link_info().await;
    #[cfg(not(target_os = "linux"))]
    let (wifi_power_save, wifi_band, link_type) = (None, None, None);

    LanJitterProbeResult {
        target_label,
        median_rtt_ms,
        p99_rtt_ms,
        jitter_mad_ms,
        packet_loss_pct,
        sample_count: samples.len(),
        used_tcp_fallback,
        wifi_power_save,
        wifi_band,
        link_type,
    }
}

#[cfg(target_os = "linux")]
async fn probe_linux_wifi_link_info() -> (Option<bool>, Option<String>, Option<String>) {
    let (active_wifi_iface, has_ethernet) = tokio::task::spawn_blocking(|| {
        let mut wifi_iface = None;
        let mut eth_up = false;
        let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
            return (None, false);
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "lo" {
                continue;
            }
            let path = entry.path();
            let operstate = std::fs::read_to_string(path.join("operstate"))
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let carrier = std::fs::read_to_string(path.join("carrier"))
                .unwrap_or_default()
                .trim()
                .to_owned();
            if operstate != "up" && carrier != "1" {
                continue;
            }
            if path.join("wireless").exists() {
                if wifi_iface.is_none() {
                    wifi_iface = Some(name);
                }
            } else if name.starts_with("en") || name.starts_with("eth") {
                eth_up = true;
            }
        }
        (wifi_iface, eth_up)
    })
    .await
    .unwrap_or((None, false));

    if has_ethernet && active_wifi_iface.is_none() {
        return (None, None, Some("Ethernet".to_owned()));
    }

    let Some(iface) = active_wifi_iface else {
        return (None, None, None);
    };

    let ps = run_linux_command_capture("iw", &["dev", &iface, "get", "power_save"], IW_TIMEOUT)
        .await
        .ok()
        .and_then(|o| parse_iw_power_save(&o.stdout));
    let band = run_linux_command_capture("iw", &["dev", &iface, "link"], IW_TIMEOUT)
        .await
        .ok()
        .and_then(|o| parse_iw_link_band(&o.stdout));

    (ps, band, Some("Wi-Fi".to_owned()))
}

// ---------------------------------------------------------------------------
// Layer 2: Post-Stream Moonlight Log Capture, Parser & Diagnosis Rules Engine
// ---------------------------------------------------------------------------

/// Resolves the single overwritten `tmpfs` capture path for Moonlight stdout/stderr when
/// Layer 2 telemetry analysis is enabled:
/// - Linux: `$XDG_RUNTIME_DIR/docked-last-moonlight.log` (falling back to `/tmp/docked-last-moonlight.log`
///   or user cache dir).
/// - Windows/other: `<temp_dir>/docked-last-moonlight.log`.
#[must_use]
pub fn resolve_moonlight_capture_log_path() -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        let (runtime_dir, _) = resolve_effective_xdg_runtime_dir();
        if let Some(dir) = runtime_dir {
            return PathBuf::from(dir).join("docked-last-moonlight.log");
        }
        let tmp = PathBuf::from("/tmp");
        if tmp.is_dir() {
            return tmp.join("docked-last-moonlight.log");
        }
        if let Some(cache) = dirs::cache_dir() {
            return cache.join("docked").join("docked-last-moonlight.log");
        }
    }

    std::env::temp_dir().join("docked-last-moonlight.log")
}

/// Resolves the persistent human-readable Stream Health report file path
/// (`~/.cache/docked/stream-health-report.log` or `$XDG_STATE_HOME/docked/stream-health-report.log`).
#[must_use]
pub fn default_stream_health_report_path() -> PathBuf {
    if let Some(cache_home) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(cache_home)
            .join("docked")
            .join("stream-health-report.log");
    }
    if let Some(cache_dir) = dirs::cache_dir() {
        return cache_dir.join("docked").join("stream-health-report.log");
    }
    if let Some(state_home) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(state_home)
            .join("docked")
            .join("stream-health-report.log");
    }
    std::env::temp_dir().join("docked-stream-health-report.log")
}

/// Parses a numeric token supporting both `.` and `,` decimal separators and optional trailing
/// punctuation (`.` / `%` / `,` / `)`).
#[must_use]
pub fn parse_locale_f32(raw: &str) -> Option<f32> {
    let trimmed = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '%' | ':' | ';'));
    let trimmed = trimmed.trim_end_matches('.');
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.replace(',', ".");
    normalized.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn extract_first_number(text: &str) -> Option<f32> {
    for tok in text.split_whitespace() {
        if let Some(val) = parse_locale_f32(tok) {
            return Some(val);
        }
    }
    None
}

fn extract_slash_triple(text: &str) -> Option<(f32, f32, f32)> {
    for tok in text.split_whitespace() {
        let clean = tok.trim_end_matches('.');
        let parts: Vec<&str> = clean.split('/').collect();
        if parts.len() == 3
            && let (Some(a), Some(b), Some(c)) = (
                parse_locale_f32(parts[0]),
                parse_locale_f32(parts[1]),
                parse_locale_f32(parts[2]),
            )
        {
            return Some((a, b, c));
        }
    }
    None
}

/// Parses Moonlight Qt session logs into the last complete [`MoonlightSessionStats`] block and
/// full-session [`MoonlightLogWarnings`] counters.
///
/// Supports both `.` and `,` decimal separators, optional trailing periods, and multiple stats
/// blocks within a single session (preferring the last complete stats block over trailing empty
/// teardown blocks).
#[must_use]
pub fn parse_moonlight_log(
    contents: &str,
) -> (Option<MoonlightSessionStats>, MoonlightLogWarnings) {
    let mut warnings = MoonlightLogWarnings::default();
    let mut current: Option<MoonlightSessionStats> = None;
    let mut last_complete: Option<MoonlightSessionStats> = None;
    let mut last_any: Option<MoonlightSessionStats> = None;

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();

        // Session-wide warning counters.
        if lower.contains("presentation wait timed out") {
            warnings.presentation_wait_timeouts += 1;
        }
        if lower.contains("unrecoverable frame") {
            warnings.unrecoverable_frames += 1;
        }
        if lower.contains("network dropped") {
            warnings.network_dropped_warnings += 1;
        }
        if lower.contains("software decoder")
            || lower.contains("falling back to software")
            || lower.contains("using software decoding")
            || lower.contains("using ffmpeg software")
            || lower.contains("software video decoding")
        {
            warnings.software_decoder_detected = true;
        }

        // Session statistics lines.
        if let Some(after) = slice_after_case_insensitive(line, "incoming frame rate from network:")
        {
            if let Some(prev) = current.take() {
                if prev.is_complete() {
                    last_complete = Some(prev.clone());
                }
                if prev.populated_field_count() > 0 {
                    last_any = Some(prev);
                }
            }
            current = Some(MoonlightSessionStats {
                incoming_fps: extract_first_number(after),
                ..MoonlightSessionStats::default()
            });
            continue;
        }

        let Some(block) = current.as_mut() else {
            // Also support logs where a stats block starts with another metric if incoming line was clipped.
            if let Some(after) = slice_after_case_insensitive(line, "decoding frame rate:") {
                current = Some(MoonlightSessionStats {
                    decoding_fps: extract_first_number(after),
                    ..MoonlightSessionStats::default()
                });
            }
            continue;
        };

        if let Some(after) = slice_after_case_insensitive(line, "decoding frame rate:") {
            block.decoding_fps = extract_first_number(after);
        } else if let Some(after) = slice_after_case_insensitive(line, "rendering frame rate:") {
            block.rendering_fps = extract_first_number(after);
        } else if let Some(after) =
            slice_after_case_insensitive(line, "host processing latency min/max/average:")
        {
            if let Some((min, max, avg)) = extract_slash_triple(after) {
                block.host_latency_min_ms = Some(min);
                block.host_latency_max_ms = Some(max);
                block.host_latency_avg_ms = Some(avg);
            }
        } else if let Some(after) =
            slice_after_case_insensitive(line, "frames dropped by your network connection:")
        {
            block.network_drops_pct = extract_first_number(after);
        } else if let Some(after) =
            slice_after_case_insensitive(line, "frames dropped due to network jitter:")
        {
            block.jitter_drops_pct = extract_first_number(after);
        } else if let Some(after) = slice_after_case_insensitive(line, "average network latency:") {
            block.avg_net_latency_ms = extract_first_number(after);
            if let Some(var_after) = slice_after_case_insensitive(after, "variance:") {
                block.net_variance_ms = extract_first_number(var_after);
            }
        } else if let Some(after) = slice_after_case_insensitive(line, "average decoding time:") {
            block.avg_decode_ms = extract_first_number(after);
        } else if let Some(after) = slice_after_case_insensitive(line, "average frame queue delay:")
        {
            block.avg_frame_queue_ms = extract_first_number(after);
        } else if let Some(after) = slice_after_case_insensitive(line, "average rendering time") {
            let value_part = after.split_once(':').map_or(after, |(_, rhs)| rhs);
            block.avg_render_ms = extract_first_number(value_part);
        }
    }

    if let Some(prev) = current.take() {
        if prev.is_complete() {
            last_complete = Some(prev.clone());
        }
        if prev.populated_field_count() > 0 {
            last_any = Some(prev);
        }
    }

    let chosen = last_complete.or(last_any);
    (chosen, warnings)
}

fn slice_after_case_insensitive<'a>(line: &'a str, needle_lower: &str) -> Option<&'a str> {
    let lower = line.to_ascii_lowercase();
    let pos = lower.find(needle_lower)?;
    Some(&line[pos + needle_lower.len()..])
}

/// Deterministic Layer 2 rules engine classifying a parsed Moonlight session into concrete
/// findings across the four bottleneck buckets plus healthy confirmation.
#[must_use]
#[expect(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "evaluates the 4 deterministic Moonlight stream diagnosis rules against session metadata and parsed stats"
)]
pub fn diagnose_stream_session(
    host_name: String,
    app_name: String,
    target_fps: u32,
    display_hz: Option<f32>,
    codec: VideoCodec,
    stats: Option<MoonlightSessionStats>,
    warnings: MoonlightLogWarnings,
    source_log_path: Option<String>,
) -> PostStreamReport {
    let mut findings = Vec::new();

    if let Some(s) = stats.as_ref() {
        #[expect(
            clippy::cast_precision_loss,
            reason = "target FPS (10..=480) fits exactly in f32"
        )]
        let target_f = target_fps.max(1) as f32;
        let net_drops = s.network_drops_pct.unwrap_or(0.0);
        let jitter_drops = s.jitter_drops_pct.unwrap_or(0.0);
        let net_var = s.net_variance_ms.unwrap_or(0.0);

        // 1. Network loss / LAN jitter.
        if net_drops > 0.5
            || net_var >= 3.0
            || warnings.unrecoverable_frames > 0
            || warnings.network_dropped_warnings > 0
        {
            let severity =
                if net_drops >= 2.0 || net_var >= 8.0 || warnings.unrecoverable_frames >= 3 {
                    HealthSeverity::Critical
                } else {
                    HealthSeverity::Warning
                };
            findings.push(HealthFinding {
                category: "Network Loss / LAN Jitter".to_owned(),
                severity,
                summary: format!(
                    "Network drops {net_drops:.2}% • latency variance {net_var:.1} ms (unrecoverable frames: {}, network warnings: {})",
                    warnings.unrecoverable_frames, warnings.network_dropped_warnings
                ),
                suggestion: Some(
                    "Use wired Ethernet or 5 GHz Wi-Fi, disable Wi-Fi power-save, lower bitrate, or check 2.5G-to-1G host switch buffering."
                        .to_owned(),
                ),
            });
        }

        // 2. Client decoder bottleneck.
        let decode_fps_drop = matches!(
            (s.incoming_fps, s.decoding_fps),
            (Some(inc), Some(dec)) if dec < inc - 2.0
        );
        let decode_budget_ms = 500.0 / target_f;
        let decode_time_slow = s.avg_decode_ms.is_some_and(|ms| ms > decode_budget_ms);

        if decode_fps_drop || decode_time_slow || warnings.software_decoder_detected {
            let severe_drop = matches!(
                (s.incoming_fps, s.decoding_fps),
                (Some(inc), Some(dec)) if dec < inc - 5.0
            );
            let severity = if severe_drop
                || warnings.software_decoder_detected
                || s.avg_decode_ms
                    .is_some_and(|ms| ms > decode_budget_ms * 1.5)
            {
                HealthSeverity::Critical
            } else {
                HealthSeverity::Warning
            };
            let mut parts = Vec::new();
            if let (Some(inc), Some(dec)) = (s.incoming_fps, s.decoding_fps) {
                parts.push(format!("decode {dec:.1} vs. incoming {inc:.1} FPS"));
            }
            if let Some(ms) = s.avg_decode_ms {
                parts.push(format!(
                    "avg decode {ms:.2} ms (budget <= {decode_budget_ms:.1} ms)"
                ));
            }
            if warnings.software_decoder_detected {
                parts.push("software decoder fallback detected".to_owned());
            }
            findings.push(HealthFinding {
                category: "Client Decoder Bottleneck".to_owned(),
                severity,
                summary: parts.join(" • "),
                suggestion: Some(
                    "Switch Moonlight codec (e.g. AV1/HEVC -> H.264) or lower stream resolution/bitrate."
                        .to_owned(),
                ),
            });
        }

        // 3. Host capture / game framerate mismatch.
        if let Some(inc) = s.incoming_fps
            && inc < target_f - 2.0
            && net_drops < 0.2
        {
            let severity = if inc < target_f - 8.0 {
                HealthSeverity::Critical
            } else {
                HealthSeverity::Warning
            };
            findings.push(HealthFinding {
                category: "Host Capture / Framerate".to_owned(),
                severity,
                summary: format!(
                    "Host delivered {inc:.1} FPS vs. {target_fps} FPS target with minimal network loss ({net_drops:.2}%)"
                ),
                suggestion: Some(
                    "Disable host VRR/FreeSync, match host refresh rate in Sunshine/Apollo, use a single clean frame cap (RTSS/driver), or lower in-game settings."
                        .to_owned(),
                ),
            });
        }

        // 4. Client display pacing / V-Sync / Hz drift.
        let render_below_decode = matches!(
            (s.decoding_fps, s.rendering_fps),
            (Some(dec), Some(ren)) if ren < dec - 1.0
        );
        let pacing_jitter_on_clean_lan = jitter_drops > 1.0 && net_drops < 0.1 && net_var <= 1.0;

        if render_below_decode
            || warnings.presentation_wait_timeouts > 0
            || pacing_jitter_on_clean_lan
        {
            let severe_render = matches!(
                (s.decoding_fps, s.rendering_fps),
                (Some(dec), Some(ren)) if ren < dec - 4.0
            );
            let severity = if severe_render || warnings.presentation_wait_timeouts >= 5 {
                HealthSeverity::Critical
            } else {
                HealthSeverity::Warning
            };
            let mut parts = Vec::new();
            if let (Some(dec), Some(ren)) = (s.decoding_fps, s.rendering_fps) {
                parts.push(format!("render {ren:.1} vs. decode {dec:.1} FPS"));
            }
            if warnings.presentation_wait_timeouts > 0 {
                parts.push(format!(
                    "{} presentation wait timeout(s)",
                    warnings.presentation_wait_timeouts
                ));
            }
            if pacing_jitter_on_clean_lan {
                parts.push(format!(
                    "{jitter_drops:.2}% jitter drops on clean LAN (var {net_var:.1} ms)"
                ));
            }
            if let Some(hz) = display_hz {
                parts.push(format!("client display {hz:.2} Hz"));
            }
            findings.push(HealthFinding {
                category: "Client Display Pacing / V-Sync".to_owned(),
                severity,
                summary: parts.join(" • "),
                suggestion: Some(
                    "Verify exact client display Hz matches stream FPS, toggle Moonlight V-Sync / Frame Pacing, or test WLR_DRM_NO_ATOMIC=1."
                        .to_owned(),
                ),
            });
        }

        // 5. Healthy confirmation when no bottleneck bucket fired.
        if findings.is_empty() {
            let inc_str = s
                .incoming_fps
                .map_or_else(|| "--".to_owned(), |v| format!("{v:.1}"));
            let dec_str = s
                .decoding_fps
                .map_or_else(|| "--".to_owned(), |v| format!("{v:.1}"));
            let ren_str = s
                .rendering_fps
                .map_or_else(|| "--".to_owned(), |v| format!("{v:.1}"));
            let lat_str = s
                .avg_net_latency_ms
                .map_or_else(|| "--".to_owned(), |v| format!("{v:.1} ms"));
            findings.push(HealthFinding {
                category: "Healthy Stream".to_owned(),
                severity: HealthSeverity::Healthy,
                summary: format!(
                    "Pipeline locked — In {inc_str} / Dec {dec_str} / Ren {ren_str} FPS • Net {lat_str} (±{net_var:.1} ms) • Drops {net_drops:.2}%"
                ),
                suggestion: None,
            });
        }
    } else {
        findings.push(HealthFinding {
            category: "Session Statistics Unavailable".to_owned(),
            severity: HealthSeverity::Info,
            summary: "Moonlight exited before emitting a session statistics summary block."
                .to_owned(),
            suggestion: Some(
                "Stream for a few seconds and exit cleanly to capture full decode/render/network telemetry."
                    .to_owned(),
            ),
        });
        if warnings.software_decoder_detected {
            findings.push(HealthFinding {
                category: "Client Decoder Bottleneck".to_owned(),
                severity: HealthSeverity::Warning,
                summary: "Software video decoder fallback was logged before exit".to_owned(),
                suggestion: Some(
                    "Switch Moonlight codec (e.g. AV1/HEVC -> H.264) or check VA-API drivers."
                        .to_owned(),
                ),
            });
        }
    }

    let overall = findings
        .iter()
        .map(|f| f.severity)
        .max()
        .unwrap_or(HealthSeverity::Healthy);

    PostStreamReport {
        host_name,
        app_name,
        target_fps,
        display_hz,
        codec,
        stats,
        warnings,
        findings,
        overall,
        source_log_path,
        report_path: None,
    }
}

/// Formats a human-readable plain-text report suitable for saving to `stream-health-report.log`.
#[must_use]
pub fn format_post_stream_report_text(report: &PostStreamReport) -> String {
    let mut out = String::from("=== Docked Stream Health Report ===\n");
    let _ = writeln!(out, "Host: {}", report.host_name);
    let _ = writeln!(out, "App: {}", report.app_name);
    let _ = writeln!(out, "Target FPS: {}", report.target_fps);
    if let Some(hz) = report.display_hz {
        let _ = writeln!(out, "Client Display Hz: {hz:.3}");
    }
    let _ = writeln!(out, "Codec: {}", report.codec.label());
    let _ = writeln!(out, "Overall: {}", report.overall.badge_label());
    if let Some(src) = report.source_log_path.as_deref() {
        let _ = writeln!(out, "Source Log: {src}");
    }

    if let Some(s) = report.stats.as_ref() {
        out.push_str("\n--- Moonlight Session Metrics ---\n");
        if let Some(v) = s.incoming_fps {
            let _ = writeln!(out, "Incoming FPS: {v:.2}");
        }
        if let Some(v) = s.decoding_fps {
            let _ = writeln!(out, "Decoding FPS: {v:.2}");
        }
        if let Some(v) = s.rendering_fps {
            let _ = writeln!(out, "Rendering FPS: {v:.2}");
        }
        if let (Some(min), Some(max), Some(avg)) = (
            s.host_latency_min_ms,
            s.host_latency_max_ms,
            s.host_latency_avg_ms,
        ) {
            let _ = writeln!(
                out,
                "Host Latency min/max/avg: {min:.2}/{max:.2}/{avg:.2} ms"
            );
        }
        if let Some(v) = s.network_drops_pct {
            let _ = writeln!(out, "Network Drops: {v:.2}%");
        }
        if let Some(v) = s.jitter_drops_pct {
            let _ = writeln!(out, "Jitter Drops: {v:.2}%");
        }
        if let Some(v) = s.avg_net_latency_ms {
            let var = s.net_variance_ms.unwrap_or(0.0);
            let _ = writeln!(
                out,
                "Average Network Latency: {v:.2} ms (variance: {var:.2} ms)"
            );
        }
        if let Some(v) = s.avg_decode_ms {
            let _ = writeln!(out, "Average Decoding Time: {v:.2} ms");
        }
        if let Some(v) = s.avg_frame_queue_ms {
            let _ = writeln!(out, "Average Frame Queue Delay: {v:.2} ms");
        }
        if let Some(v) = s.avg_render_ms {
            let _ = writeln!(out, "Average Rendering Time: {v:.2} ms");
        }
    }

    out.push_str("\n--- Warning Counters ---\n");
    let _ = writeln!(
        out,
        "Presentation wait timeouts: {}",
        report.warnings.presentation_wait_timeouts
    );
    let _ = writeln!(
        out,
        "Unrecoverable frames: {}",
        report.warnings.unrecoverable_frames
    );
    let _ = writeln!(
        out,
        "Network dropped warnings: {}",
        report.warnings.network_dropped_warnings
    );
    let _ = writeln!(
        out,
        "Software decoder fallback: {}",
        report.warnings.software_decoder_detected
    );

    out.push_str("\n--- Diagnosis & Suggested Fixes ---\n");
    for f in &report.findings {
        let _ = writeln!(
            out,
            "[{}] {}: {}",
            f.severity.badge_label(),
            f.category,
            f.summary
        );
        if let Some(sug) = f.suggestion.as_deref() {
            let _ = writeln!(out, "  Fix: {sug}");
        }
    }

    out
}

/// Reads and analyzes the captured Moonlight log file strictly *after* Moonlight exits, off the UI
/// thread, and persists the human-readable report to [`default_stream_health_report_path`].
pub async fn analyze_post_stream_log(
    capture_log_path: PathBuf,
    stream_started_at: SystemTime,
    host_name: String,
    app_name: String,
    target_fps: u32,
    display_hz: Option<f32>,
    codec: VideoCodec,
) -> PostStreamReport {
    tokio::task::spawn_blocking(move || {
        let (log_contents, resolved_source) =
            read_captured_log_or_windows_fallback(&capture_log_path, stream_started_at);

        let (stats, warnings) = parse_moonlight_log(&log_contents);
        let mut report = diagnose_stream_session(
            host_name,
            app_name,
            target_fps,
            display_hz,
            codec,
            stats,
            warnings,
            resolved_source.map(|p| p.display().to_string()),
        );

        let report_path = default_stream_health_report_path();
        let formatted = format_post_stream_report_text(&report);
        let write_ok = (|| -> std::io::Result<()> {
            if let Some(parent) = report_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&report_path, formatted)
        })()
        .is_ok();

        if write_ok {
            report.report_path = Some(report_path.display().to_string());
        }
        report
    })
    .await
    .unwrap_or_else(|_| {
        diagnose_stream_session(
            String::new(),
            String::new(),
            target_fps,
            display_hz,
            codec,
            None,
            MoonlightLogWarnings::default(),
            None,
        )
    })
}

fn read_bounded_file_tail(path: &Path, max_bytes: usize) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let max_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    if len > max_u64 {
        let _ = file.seek(SeekFrom::Start(len - max_u64));
    }
    let mut buf = Vec::new();
    let _ = file.read_to_end(&mut buf);
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn read_captured_log_or_windows_fallback(
    capture_log_path: &Path,
    stream_started_at: SystemTime,
) -> (String, Option<PathBuf>) {
    if let Some(text) = read_bounded_file_tail(capture_log_path, MAX_CAPTURE_LOG_READ_BYTES) {
        let (stats, _) = parse_moonlight_log(&text);
        if stats.is_some() || !cfg!(windows) {
            return (text, Some(capture_log_path.to_path_buf()));
        }
    }

    #[cfg(windows)]
    if let Some(win_log) = find_newest_windows_moonlight_log(stream_started_at)
        && let Some(text) = read_bounded_file_tail(&win_log, MAX_CAPTURE_LOG_READ_BYTES)
    {
        return (text, Some(win_log));
    }

    #[cfg(not(windows))]
    let _ = stream_started_at;

    (String::new(), Some(capture_log_path.to_path_buf()))
}

#[cfg(windows)]
fn find_newest_windows_moonlight_log(stream_started_at: SystemTime) -> Option<PathBuf> {
    let temp_dir = std::env::temp_dir();
    let entries = std::fs::read_dir(temp_dir).ok()?;
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("Moonlight-")
            || !Path::new(&name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("log"))
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if modified < stream_started_at {
            continue;
        }
        if newest.as_ref().is_none_or(|(ts, _)| modified > *ts) {
            newest = Some((modified, entry.path()));
        }
    }
    newest.map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_rate_mismatch_classifies_all_four_cases() {
        // 1. Target FPS > Display Hz (60 on 30 Hz) -> Critical + MatchDisplay suggestion.
        let (crit, fix) = evaluate_refresh_rate_match(30.000, 60);
        assert_eq!(crit.severity, HealthSeverity::Critical);
        assert_eq!(fix, Some(FrameRate::MatchDisplay));

        // 2. Non-integer ratio (60 on 144 Hz) -> Warning + MatchDisplay suggestion.
        let (non_int, fix2) = evaluate_refresh_rate_match(144.000, 60);
        assert_eq!(non_int.severity, HealthSeverity::Warning);
        assert_eq!(fix2, Some(FrameRate::MatchDisplay));
        assert!(non_int.summary.contains("2.40x"));

        // 3. Fractional Hz drift (60 on 59.94 Hz) -> Info with ~16.7s hitch cadence.
        let (drift, fix3) = evaluate_refresh_rate_match(59.94, 60);
        assert_eq!(drift.severity, HealthSeverity::Info);
        assert_eq!(fix3, None);
        assert!(drift.summary.contains("16.7s"));

        // 4. Exact lock (60 on 59.998 Hz) -> Healthy.
        let (exact, fix4) = evaluate_refresh_rate_match(59.998, 60);
        assert_eq!(exact.severity, HealthSeverity::Healthy);
        assert_eq!(fix4, None);
    }

    #[test]
    fn parse_vainfo_output_extracts_decode_profiles_and_driver() {
        let sample = "\
vainfo: VA-API version: 1.22 (libva 2.22.0)
vainfo: Driver version: Intel iHD driver for Intel(R) Gen Graphics - 24.4.4
vainfo: Supported profile and entrypoints
      VAProfileH264Main               : VAEntrypointVLD
      VAProfileH264High               : VAEntrypointVLD
      VAProfileHEVCMain               : VAEntrypointVLD
      VAProfileHEVCMain10             : VAEntrypointEncSlice
";
        let caps = parse_vainfo_output(sample);
        assert!(caps.tool_available);
        assert!(caps.h264);
        assert!(caps.hevc);
        assert!(!caps.av1);
        assert!(
            caps.driver_summary
                .as_deref()
                .is_some_and(|d| d.contains("Intel iHD"))
        );

        let av1_finding =
            evaluate_hardware_decode(Some(&caps), VideoCodec::Av1, VideoDecoder::Auto);
        assert_eq!(av1_finding.severity, HealthSeverity::Critical);
        let h264_finding =
            evaluate_hardware_decode(Some(&caps), VideoCodec::H264, VideoDecoder::Auto);
        assert_eq!(h264_finding.severity, HealthSeverity::Healthy);
    }

    #[test]
    fn parse_moonlight_log_handles_dot_and_comma_decimals_warnings_and_teardown_blocks() {
        let dot_log = "\
00:00:05 - SDL Info: Incoming frame rate from network: 59.94 FPS.
00:00:05 - SDL Info: Decoding frame rate: 59.94 FPS.
00:00:05 - SDL Info: Rendering frame rate: 59.90 FPS.
00:00:05 - SDL Info: Host processing latency min/max/average: 2.1/6.4/3.2 ms
00:00:05 - SDL Info: Frames dropped by your network connection: 0.05%
00:00:05 - SDL Info: Frames dropped due to network jitter: 0.12%
00:00:05 - SDL Info: Average network latency: 2.4 ms (variance: 0.5 ms)
00:00:05 - SDL Info: Average decoding time: 1.45 ms
00:00:05 - SDL Info: Average frame queue delay: 0.15 ms
00:00:05 - SDL Info: Average rendering time (including monitor V-sync latency): 4.20 ms
00:00:06 - SDL Warn: Presentation wait timed out
00:00:07 - SDL Warn: Unrecoverable frame 123
00:00:08 - SDL Warn: Network dropped 2 frames
00:00:09 - SDL Info: Incoming frame rate from network: 0.00 FPS
";
        let (stats, warnings) = parse_moonlight_log(dot_log);
        let s = stats.expect("expected last complete stats block");
        assert!((s.incoming_fps.unwrap() - 59.94).abs() < 0.01);
        assert!((s.decoding_fps.unwrap() - 59.94).abs() < 0.01);
        assert!((s.rendering_fps.unwrap() - 59.90).abs() < 0.01);
        assert!((s.host_latency_min_ms.unwrap() - 2.1).abs() < 0.01);
        assert!((s.host_latency_max_ms.unwrap() - 6.4).abs() < 0.01);
        assert!((s.host_latency_avg_ms.unwrap() - 3.2).abs() < 0.01);
        assert!((s.network_drops_pct.unwrap() - 0.05).abs() < 0.001);
        assert!((s.jitter_drops_pct.unwrap() - 0.12).abs() < 0.001);
        assert!((s.avg_net_latency_ms.unwrap() - 2.4).abs() < 0.01);
        assert!((s.net_variance_ms.unwrap() - 0.5).abs() < 0.01);
        assert!((s.avg_decode_ms.unwrap() - 1.45).abs() < 0.01);
        assert!((s.avg_frame_queue_ms.unwrap() - 0.15).abs() < 0.01);
        assert!((s.avg_render_ms.unwrap() - 4.20).abs() < 0.01);
        assert_eq!(warnings.presentation_wait_timeouts, 1);
        assert_eq!(warnings.unrecoverable_frames, 1);
        assert_eq!(warnings.network_dropped_warnings, 1);
        assert!(!warnings.software_decoder_detected);

        let comma_log = "\
Incoming frame rate from network: 59,94 FPS
Decoding frame rate: 59,94 FPS
Rendering frame rate: 59,94 FPS
Host processing latency min/max/average: 1,5/4,2/2,8 ms
Frames dropped by your network connection: 0,00%
Frames dropped due to network jitter: 0,25%
Average network latency: 3,5 ms (variance: 0,4 ms)
Average decoding time: 2,10 ms
Average frame queue delay: 0,10 ms
Average rendering time: 3,80 ms
";
        let (comma_stats, _) = parse_moonlight_log(comma_log);
        let cs = comma_stats.expect("comma decimals should parse");
        assert!((cs.incoming_fps.unwrap() - 59.94).abs() < 0.01);
        assert!((cs.host_latency_avg_ms.unwrap() - 2.8).abs() < 0.01);
        assert!((cs.net_variance_ms.unwrap() - 0.4).abs() < 0.01);
        assert!((cs.avg_render_ms.unwrap() - 3.80).abs() < 0.01);

        // Missing/truncated log produces None cleanly without panic.
        let (empty_stats, empty_warn) = parse_moonlight_log("Moonlight starting...\n");
        assert_eq!(empty_stats, None);
        assert_eq!(empty_warn.presentation_wait_timeouts, 0);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "verifies healthy plus all four diagnosis failure buckets in one self-contained test"
    )]
    fn diagnosis_rules_engine_classifies_all_four_buckets_and_healthy() {
        // 1. Healthy stream.
        let healthy = diagnose_stream_session(
            "Gaming PC".to_owned(),
            "Hades".to_owned(),
            60,
            Some(60.0),
            VideoCodec::Hevc,
            Some(MoonlightSessionStats {
                incoming_fps: Some(60.0),
                decoding_fps: Some(60.0),
                rendering_fps: Some(60.0),
                network_drops_pct: Some(0.0),
                jitter_drops_pct: Some(0.0),
                avg_net_latency_ms: Some(1.8),
                net_variance_ms: Some(0.3),
                avg_decode_ms: Some(1.9),
                avg_render_ms: Some(3.5),
                ..MoonlightSessionStats::default()
            }),
            MoonlightLogWarnings::default(),
            None,
        );
        assert_eq!(healthy.overall, HealthSeverity::Healthy);
        assert_eq!(healthy.alert_toast_message(), None);

        // 2. Network loss / LAN jitter.
        let net = diagnose_stream_session(
            "Gaming PC".to_owned(),
            "Hades".to_owned(),
            60,
            Some(60.0),
            VideoCodec::H264,
            Some(MoonlightSessionStats {
                incoming_fps: Some(60.0),
                decoding_fps: Some(60.0),
                rendering_fps: Some(60.0),
                network_drops_pct: Some(2.5),
                net_variance_ms: Some(9.2),
                ..MoonlightSessionStats::default()
            }),
            MoonlightLogWarnings::default(),
            None,
        );
        assert_eq!(net.overall, HealthSeverity::Critical);
        assert!(net.findings.iter().any(|f| f.category.contains("Network")));
        assert!(net.alert_toast_message().is_some());

        // 3. Client decoder bottleneck.
        let dec = diagnose_stream_session(
            "Gaming PC".to_owned(),
            "Cyberpunk".to_owned(),
            60,
            Some(60.0),
            VideoCodec::Av1,
            Some(MoonlightSessionStats {
                incoming_fps: Some(60.0),
                decoding_fps: Some(49.0),
                rendering_fps: Some(49.0),
                avg_decode_ms: Some(12.5),
                ..MoonlightSessionStats::default()
            }),
            MoonlightLogWarnings {
                software_decoder_detected: true,
                ..MoonlightLogWarnings::default()
            },
            None,
        );
        assert_eq!(dec.overall, HealthSeverity::Critical);
        assert!(dec.findings.iter().any(|f| f.category.contains("Decoder")));

        // 4. Host capture / game framerate mismatch.
        let host = diagnose_stream_session(
            "Gaming PC".to_owned(),
            "Elden Ring".to_owned(),
            60,
            Some(60.0),
            VideoCodec::Hevc,
            Some(MoonlightSessionStats {
                incoming_fps: Some(48.0),
                decoding_fps: Some(48.0),
                rendering_fps: Some(48.0),
                network_drops_pct: Some(0.0),
                ..MoonlightSessionStats::default()
            }),
            MoonlightLogWarnings::default(),
            None,
        );
        assert_eq!(host.overall, HealthSeverity::Critical);
        assert!(host.findings.iter().any(|f| f.category.contains("Host")));

        // 5. Client display pacing / V-Sync / Hz drift.
        let pacing = diagnose_stream_session(
            "Gaming PC".to_owned(),
            "Hollow Knight".to_owned(),
            60,
            Some(59.94),
            VideoCodec::H264,
            Some(MoonlightSessionStats {
                incoming_fps: Some(60.0),
                decoding_fps: Some(60.0),
                rendering_fps: Some(58.0),
                network_drops_pct: Some(0.0),
                jitter_drops_pct: Some(2.4),
                net_variance_ms: Some(0.4),
                ..MoonlightSessionStats::default()
            }),
            MoonlightLogWarnings {
                presentation_wait_timeouts: 3,
                ..MoonlightLogWarnings::default()
            },
            None,
        );
        assert!(pacing.overall >= HealthSeverity::Warning);
        assert!(
            pacing
                .findings
                .iter()
                .any(|f| f.category.contains("Display Pacing"))
        );
    }

    #[test]
    fn lan_probe_parsers_and_distribution_work_cleanly() {
        let ping_out = "\
64 bytes from 192.0.2.10: icmp_seq=1 ttl=64 time=1.20 ms
64 bytes from 192.0.2.10: icmp_seq=2 ttl=64 time=1.40 ms
64 bytes from 192.0.2.10: icmp_seq=3 ttl=64 time=2.00 ms
3 packets transmitted, 3 received, 0% packet loss, time 200ms
";
        let (samples, loss) = parse_ping_samples_and_loss(ping_out, 3);
        assert_eq!(samples.len(), 3);
        assert!((loss - 0.0).abs() < 0.01);
        let (med, p99, mad) = compute_rtt_distribution(&samples).unwrap();
        assert!((med - 1.40).abs() < 0.01);
        assert!((p99 - 2.00).abs() < 0.01);
        assert!(mad > 0.2 && mad < 0.35);

        assert_eq!(parse_iw_power_save("Power save: on\n"), Some(true));
        assert_eq!(parse_iw_power_save("Power save: off\n"), Some(false));
        assert_eq!(
            parse_iw_link_band("Connected to ...\n\tfreq: 5180\n"),
            Some("5 GHz".to_owned())
        );
        assert_eq!(
            parse_iw_link_band("Connected to ...\n\tfreq: 2437\n"),
            Some("2.4 GHz".to_owned())
        );
        assert!(log_contains_atomic_commit_busy(
            "cage: Atomic commit failed: Device or resource busy"
        ));
    }
}
