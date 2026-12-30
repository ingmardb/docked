//! Wayland display mode switching (`wlr-randr`) and laptop backlight control (`brightnessctl`).

use crate::error::SystemError;
use crate::system::run_linux_command;

/// A single resolution and refresh-rate mode reported by `wlr-randr`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayMode {
    /// Horizontal resolution in pixels.
    pub width: u32,
    /// Vertical resolution in pixels.
    pub height: u32,
    /// Refresh rate string in Hz (e.g. `"60.000000"`).
    pub refresh_hz: String,
    /// Whether this mode is currently active.
    pub current: bool,
}

impl DisplayMode {
    /// Argument value passed to `wlr-randr --output <name> --mode <arg>`.
    #[must_use]
    pub fn mode_arg(&self) -> String {
        format!("{}x{}@{}", self.width, self.height, self.refresh_hz)
    }

    /// Parses `refresh_hz` as a floating-point Hz value for sorting and closest-rate matching.
    #[must_use]
    pub fn refresh_hz_f32(&self) -> f32 {
        self.refresh_hz.trim().parse::<f32>().unwrap_or(0.0)
    }

    /// Formats the refresh rate cleanly (e.g. `"60 Hz"`, or `"59.94 Hz"` when `show_decimals`).
    #[must_use]
    pub fn format_hz(&self, show_decimals: bool) -> String {
        let hz = self.refresh_hz_f32();
        if hz <= 0.0 {
            return format!("{} Hz", self.refresh_hz);
        }
        if show_decimals {
            format!("{hz:.2} Hz")
        } else {
            format!("{:.0} Hz", hz.round())
        }
    }

    /// Compact human-readable label (e.g. `"1920x1080 @ 60 Hz"`).
    #[must_use]
    pub fn label(&self) -> String {
        let short_hz = self
            .refresh_hz
            .split('.')
            .next()
            .unwrap_or(&self.refresh_hz);
        format!("{}x{} @ {short_hz} Hz", self.width, self.height)
    }
}

/// A display output parsed from `wlr-randr`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayOutput {
    /// Output connector name (e.g. `"HDMI-A-1"`, `"eDP-1"`).
    pub name: String,
    /// Human-readable monitor description.
    pub description: String,
    /// Whether the output is currently enabled.
    pub enabled: bool,
    /// Available display modes.
    pub modes: Vec<DisplayMode>,
}

impl DisplayOutput {
    /// Returns the currently active mode on this output, or the first mode as fallback.
    #[must_use]
    pub fn current_mode(&self) -> Option<&DisplayMode> {
        self.modes
            .iter()
            .find(|m| m.current)
            .or_else(|| self.modes.first())
    }

    /// Returns deduplicated `(width, height)` resolutions sorted highest-first.
    #[must_use]
    pub fn deduped_resolutions(&self) -> Vec<(u32, u32)> {
        let mut res: Vec<(u32, u32)> = Vec::new();
        for mode in &self.modes {
            let pair = (mode.width, mode.height);
            if !res.contains(&pair) {
                res.push(pair);
            }
        }
        res.sort_by(|a, b| {
            let area_a = u64::from(a.0) * u64::from(a.1);
            let area_b = u64::from(b.0) * u64::from(b.1);
            area_b
                .cmp(&area_a)
                .then_with(|| b.0.cmp(&a.0))
                .then_with(|| b.1.cmp(&a.1))
        });
        res
    }

    /// Returns deduplicated refresh-rate modes supported at `(width, height)`, sorted highest-first.
    #[must_use]
    pub fn refresh_rates_for(&self, width: u32, height: u32) -> Vec<&DisplayMode> {
        let mut modes: Vec<&DisplayMode> = Vec::new();
        for mode in &self.modes {
            if mode.width != width || mode.height != height {
                continue;
            }
            if let Some(existing) = modes.iter_mut().find(|m| m.refresh_hz == mode.refresh_hz) {
                if mode.current {
                    *existing = mode;
                }
            } else {
                modes.push(mode);
            }
        }
        modes.sort_by(|a, b| {
            b.refresh_hz_f32()
                .total_cmp(&a.refresh_hz_f32())
                .then_with(|| b.current.cmp(&a.current))
        });
        modes
    }

    /// Selects the mode for `(width, height)` whose refresh rate is closest to `preferred_hz`
    /// (or highest available if `preferred_hz` is `None`).
    #[must_use]
    pub fn pick_best_mode_for_resolution(
        &self,
        width: u32,
        height: u32,
        preferred_hz: Option<f32>,
    ) -> Option<&DisplayMode> {
        let candidates = self.refresh_rates_for(width, height);
        let Some(target) = preferred_hz else {
            return candidates.first().copied();
        };
        candidates.into_iter().min_by(|a, b| {
            let diff_a = (a.refresh_hz_f32() - target).abs();
            let diff_b = (b.refresh_hz_f32() - target).abs();
            diff_a
                .total_cmp(&diff_b)
                .then_with(|| b.refresh_hz_f32().total_cmp(&a.refresh_hz_f32()))
        })
    }

    /// Returns `true` if multiple rates for `(width, height)` round to the same integer Hz
    /// (e.g. `60.00` and `59.94`), so the UI should show two decimal places.
    #[must_use]
    pub fn needs_decimal_hz(&self, width: u32, height: u32) -> bool {
        let rates = self.refresh_rates_for(width, height);
        let mut rounded: Vec<i32> = Vec::with_capacity(rates.len());
        for mode in rates {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "display refresh rate rounded to integer fits easily in i32"
            )]
            let r = mode.refresh_hz_f32().round() as i32;
            if rounded.contains(&r) {
                return true;
            }
            rounded.push(r);
        }
        false
    }
}

/// Parses `wlr-randr` stdout into a list of [`DisplayOutput`]s and their modes.
#[must_use]
pub fn parse_wlr_randr(stdout: &str) -> Vec<DisplayOutput> {
    let mut outputs: Vec<DisplayOutput> = Vec::new();
    let mut in_modes = false;

    for raw_line in stdout.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }

        // Top-level output header has no leading whitespace.
        if !raw_line.starts_with(' ') && !raw_line.starts_with('\t') {
            in_modes = false;
            let mut parts = raw_line.splitn(2, ' ');
            let Some(name) = parts.next() else {
                continue;
            };
            let description = parts
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .to_owned();
            outputs.push(DisplayOutput {
                name: name.to_owned(),
                description,
                enabled: false,
                modes: Vec::new(),
            });
            continue;
        }

        let Some(current_output) = outputs.last_mut() else {
            continue;
        };
        let trimmed = raw_line.trim();
        if trimmed == "Modes:" {
            in_modes = true;
            continue;
        }
        if let Some(val) = trimmed.strip_prefix("Enabled:") {
            current_output.enabled = val.trim().eq_ignore_ascii_case("yes");
            in_modes = false;
            continue;
        }
        if !raw_line.starts_with("    ") && !raw_line.starts_with("\t\t") {
            in_modes = false;
        }

        if in_modes && let Some(mode) = parse_mode_line(trimmed) {
            current_output.modes.push(mode);
        }
    }

    outputs
}

fn parse_mode_line(line: &str) -> Option<DisplayMode> {
    // Example: "1920x1080 px, 60.000000 Hz (preferred, current)"
    let mut tokens = line.split_whitespace();
    let res = tokens.next()?;
    let (w_str, h_str) = res.split_once('x')?;
    let width = w_str.parse::<u32>().ok()?;
    let height = h_str.parse::<u32>().ok()?;

    let hz_idx = line.find("Hz")?;
    let before_hz = line[..hz_idx].trim();
    let refresh_hz = before_hz
        .split_whitespace()
        .last()?
        .trim_end_matches(',')
        .to_owned();
    let current = line.contains("current");

    Some(DisplayMode {
        width,
        height,
        refresh_hz,
        current,
    })
}

/// Parses `brightnessctl -m` machine-readable output (`device,class,current,percent%,max`) into
/// an integer brightness percentage (`0..=100`).
#[must_use]
pub fn parse_brightnessctl_machine(stdout: &str) -> Option<u8> {
    let line = stdout.lines().next()?.trim();
    let mut fields = line.split(',');
    let _device = fields.next()?;
    let _class = fields.next()?;
    let current = fields.next()?;
    let _pct_str = fields.next()?;
    let max = fields.next()?;
    parse_brightness_percent(current, max)
}

/// Computes integer brightness percentage (`0..=100`) from `brightnessctl get` and `max` output.
#[must_use]
pub fn parse_brightness_percent(current_raw: &str, max_raw: &str) -> Option<u8> {
    let current = current_raw.trim().parse::<u64>().ok()?;
    let max = max_raw.trim().parse::<u64>().ok()?;
    if max == 0 {
        return None;
    }
    let pct = ((current.saturating_mul(100)) + (max / 2)) / max;
    u8::try_from(pct.min(100)).ok()
}

/// Queries connected Wayland display outputs via `wlr-randr`.
///
/// # Errors
///
/// Returns [`SystemError`] if `wlr-randr` is unavailable or fails.
pub async fn list_outputs() -> Result<Vec<DisplayOutput>, SystemError> {
    let stdout = run_linux_command("wlr-randr", &[]).await?;
    Ok(parse_wlr_randr(&stdout))
}

fn validate_wlr_arg(value: &str, kind: &str) -> Result<(), SystemError> {
    if value.is_empty()
        || value.starts_with('-')
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(SystemError::ParseError(format!(
            "invalid {kind} argument '{value}'"
        )));
    }
    Ok(())
}

/// Applies a display mode via `wlr-randr --output <output> --mode <mode_arg>`.
///
/// # Errors
///
/// Returns [`SystemError`] if `output`/`mode_arg` are malformed or `wlr-randr` fails.
pub async fn apply_mode(output: &str, mode_arg: &str) -> Result<(), SystemError> {
    validate_wlr_arg(output, "display output")?;
    validate_wlr_arg(mode_arg, "display mode")?;
    let _ = run_linux_command("wlr-randr", &["--output", output, "--mode", mode_arg]).await?;
    Ok(())
}

/// Reads current backlight brightness percentage via a single `brightnessctl -m` invocation,
/// returning `None` if no backlight device is present or `brightnessctl` is unavailable.
pub async fn read_brightness_percent() -> Option<u8> {
    let machine_out = run_linux_command("brightnessctl", &["-m"]).await.ok()?;
    parse_brightnessctl_machine(&machine_out)
}

/// Sets laptop backlight brightness (`5..=100%`) via `brightnessctl`.
///
/// # Errors
///
/// Returns [`SystemError`] if `brightnessctl` is unavailable or fails.
pub async fn set_brightness_percent(percent: u8) -> Result<(), SystemError> {
    let clamped = percent.clamp(5, 100);
    let arg = format!("{clamped}%");
    let _ = run_linux_command("brightnessctl", &["set", &arg]).await?;
    Ok(())
}

/// Adjusts laptop backlight brightness relatively (`delta_pct`, e.g. `+10` or `-10`), clamping
/// to `5..=100%` so the screen never goes completely dark by accident.
///
/// # Errors
///
/// Returns [`SystemError`] if `brightnessctl` is unavailable or fails.
pub async fn step_brightness_percent(delta_pct: i8) -> Result<u8, SystemError> {
    let current = read_brightness_percent().await.unwrap_or(50);
    let next = if delta_pct >= 0 {
        current.saturating_add(delta_pct.unsigned_abs()).min(100)
    } else {
        current.saturating_sub(delta_pct.unsigned_abs()).max(5)
    };
    set_brightness_percent(next).await?;
    Ok(next)
}

/// Saved display state before idle screen blanking so input restores it cleanly.
#[derive(Debug, Default)]
pub struct ScreenBlankState {
    saved_brightness: Option<u8>,
    blanked_outputs: Vec<String>,
}

/// Blanks the screen via `brightnessctl` (saving current brightness) or `wlr-randr --off`.
pub async fn blank_screen(saved: &mut ScreenBlankState) {
    if let Some(current) = read_brightness_percent().await {
        saved.saved_brightness = Some(current.max(5));
        let _ = run_linux_command("brightnessctl", &["set", "0%"]).await;
        return;
    }

    if let Ok(outputs) = list_outputs().await {
        saved.blanked_outputs.clear();
        for output in outputs.into_iter().filter(|o| o.enabled) {
            if run_linux_command("wlr-randr", &["--output", &output.name, "--off"])
                .await
                .is_ok()
            {
                saved.blanked_outputs.push(output.name);
            }
        }
    }
}

/// Restores a previously blanked screen via `brightnessctl` or `wlr-randr --on`.
pub async fn restore_screen(saved: &mut ScreenBlankState) {
    if let Some(pct) = saved.saved_brightness.take() {
        let _ = set_brightness_percent(pct).await;
    }
    for output in saved.blanked_outputs.drain(..) {
        let _ = run_linux_command("wlr-randr", &["--output", &output, "--on"]).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_wlr_randr_extracts_outputs_and_modes() {
        let fixture = r#"HDMI-A-1 "LG Electronics LG TV"
  Enabled: yes
  Modes:
    1920x1080 px, 60.000000 Hz (preferred, current)
    1280x720 px, 60.000000 Hz
  Position: 0,0
"#;
        let outputs = parse_wlr_randr(fixture);
        assert_eq!(outputs.len(), 1);
        assert_eq!(
            outputs[0].deduped_resolutions(),
            vec![(1920, 1080), (1280, 720)]
        );
    }

    #[test]
    fn display_output_dedupes_resolutions_and_picks_closest_refresh_rate() {
        let fixture = r#"HDMI-A-1 "LG TV"
  Enabled: yes
  Modes:
    1280x720 px, 60.000000 Hz
    3840x2160 px, 60.000000 Hz
    3840x2160 px, 30.000000 Hz
    1920x1080 px, 120.000000 Hz (current)
    1920x1080 px, 60.000000 Hz
    1920x1080 px, 59.940000 Hz
"#;
        let outputs = parse_wlr_randr(fixture);
        let out = &outputs[0];
        assert_eq!(
            out.deduped_resolutions(),
            vec![(3840, 2160), (1920, 1080), (1280, 720)]
        );
        let rates_1080 = out.refresh_rates_for(1920, 1080);
        assert_eq!(rates_1080.len(), 3);
        assert_eq!(rates_1080[0].refresh_hz, "120.000000");
        assert_eq!(rates_1080[1].refresh_hz, "60.000000");
        assert_eq!(rates_1080[2].refresh_hz, "59.940000");
        assert!(out.needs_decimal_hz(1920, 1080));
        assert!(!out.needs_decimal_hz(3840, 2160));

        // Switching from 120Hz to 4K picks 60Hz (closest to 120Hz).
        let best_4k = out
            .pick_best_mode_for_resolution(3840, 2160, Some(120.0))
            .unwrap();
        assert_eq!(best_4k.mode_arg(), "3840x2160@60.000000");

        // Switching from 30Hz to 4K keeps 30Hz.
        let keep_30 = out
            .pick_best_mode_for_resolution(3840, 2160, Some(30.0))
            .unwrap();
        assert_eq!(keep_30.mode_arg(), "3840x2160@30.000000");
    }

    #[test]
    fn parse_wlr_randr_legacy_assertions() {
        let fixture = r#"HDMI-A-1 "LG Electronics LG TV"
  Enabled: yes
  Modes:
    1920x1080 px, 60.000000 Hz (preferred, current)
    1280x720 px, 60.000000 Hz
  Position: 0,0
"#;
        let outputs = parse_wlr_randr(fixture);
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].name, "HDMI-A-1");
        assert!(outputs[0].enabled);
        assert_eq!(outputs[0].modes.len(), 2);
        assert!(outputs[0].modes[0].current);
        assert_eq!(outputs[0].modes[0].mode_arg(), "1920x1080@60.000000");
        assert_eq!(outputs[0].modes[0].label(), "1920x1080 @ 60 Hz");
    }

    #[test]
    fn parse_brightness_percent_handles_valid_and_zero_max() {
        assert_eq!(parse_brightness_percent("128\n", "255\n"), Some(50));
        assert_eq!(parse_brightness_percent("0", "0"), None);
    }

    #[test]
    fn parse_brightnessctl_machine_extracts_percentage_from_csv() {
        let fixture = "intel_backlight,backlight,128,50%,255\n";
        assert_eq!(parse_brightnessctl_machine(fixture), Some(50));
        assert_eq!(parse_brightnessctl_machine("invalid"), None);
    }
}
