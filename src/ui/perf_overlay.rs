//! Lightweight diagnostic performance overlay (FPS, frame time, activity state, gamepads, CPU, RSS)
//! and pure reactive repaint-gate scheduling helpers.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, CornerRadius, Margin, RichText, Stroke};

use crate::system::resources::CpuSample;
#[cfg(target_os = "linux")]
use crate::system::resources::parse_proc_stat_cpu;
use crate::ui::theme;

const FRAME_SAMPLE_CAPACITY: usize = 60;
const DEFAULT_DISPLAY_HZ: u32 = 60;
const RSS_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const HUD_TEXT_REFRESH_INTERVAL: Duration = Duration::from_millis(250);

/// Returns the native frame interval (ms) matching the active display refresh rate so
/// animations at 30 Hz do not over-poll ahead of Wayland vsync.
#[must_use]
pub fn active_frame_interval(display_hz: Option<u32>) -> Duration {
    let hz = display_hz.unwrap_or(DEFAULT_DISPLAY_HZ).clamp(24, 240);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped refresh rate 24..=240 Hz maps to 4..=42 ms"
    )]
    let ms = (1000.0 / f64::from(hz)).round() as u64;
    Duration::from_millis(ms.max(4))
}

/// High-level launcher render activity state shown in the diagnostic overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityState {
    /// No transitions or continuous polling; waiting reactively for events or next deadline.
    Idle,
    /// Active UI transition, fade, scroll, remap capture, or live controller tester update.
    Animating,
    /// Moonlight stream or addon is running; UI repaints and background polling are suspended.
    Streaming,
}

impl ActivityState {
    /// Short human-readable label displayed in the diagnostic corner HUD.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Animating => "Animating",
            Self::Streaming => "Streaming",
        }
    }
}

/// Inputs used to determine whether the UI should run at frame rate or drop to reactive idle.
#[derive(Debug, Clone, Copy)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat immutable snapshot of independent reactive repaint conditions for pure unit testing"
)]
pub struct RepaintGateInput {
    /// `true` while a Moonlight stream or addon holds [`crate::moonlight::service::StreamSuspension`].
    pub streaming: bool,
    /// `true` when Performance Mode is enabled (snaps decorative animations to instant).
    pub performance_mode: bool,
    /// `true` when `egui` itself reports ongoing built-in widget animations.
    pub egui_animating: bool,
    /// `true` while right-stick continuous scrolling is active.
    pub right_stick_scrolling: bool,
    /// `true` while holding Back inside Controller Tester to fill the exit progress bar.
    pub controller_tester_hold: bool,
    /// `true` while a toast enter/exit fade is actively running.
    pub toast_animating: bool,
    /// Remaining duration until the active toast starts exiting or dismisses.
    pub toast_next_deadline: Option<Duration>,
    /// `true` while a brief confirm/press visual pulse is active.
    pub confirm_pulse_active: bool,
    /// Remaining duration until the next remap countdown tick/expiration.
    pub remap_deadline: Option<Duration>,
    /// Remaining duration until the next idle power action (screen off or auto-sleep).
    pub idle_power_deadline: Option<Duration>,
    /// Optional 1 Hz countdown tick while a timed Bluetooth `On Display Wake` window is active.
    pub pairing_window_tick: Option<Duration>,
    /// Optional foreground refresh deadline while `Settings -> System -> Resource Monitor` is open.
    pub resource_monitor_deadline: Option<Duration>,
    /// `true` when the diagnostic performance stats overlay is enabled.
    pub show_perf_stats: bool,
    /// Seconds remaining until the top-bar clock rolls over to the next minute (`1..=60`).
    pub secs_until_next_minute: u64,
    /// Active display refresh rate in Hz (used to pace animations cleanly at 30 Hz / 60 Hz / 120 Hz).
    pub display_hz: Option<u32>,
}

/// Pure output of [`evaluate_repaint_gate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepaintDecision {
    /// High-level render activity state.
    pub state: ActivityState,
    /// Next wakeup delay (`None` when streaming is active and UI wakeups are suspended).
    pub next_wakeup: Option<Duration>,
}

/// Computes the exact reactive repaint state and shortest required wakeup deadline.
///
/// Never schedules continuous repaints on an idle screen; returns `None` while streaming.
#[must_use]
pub fn evaluate_repaint_gate(input: RepaintGateInput) -> RepaintDecision {
    if input.streaming {
        return RepaintDecision {
            state: ActivityState::Streaming,
            next_wakeup: None,
        };
    }

    let manual_animating = input.right_stick_scrolling
        || input.controller_tester_hold
        || (!input.performance_mode && (input.toast_animating || input.confirm_pulse_active));

    if manual_animating {
        return RepaintDecision {
            state: ActivityState::Animating,
            next_wakeup: Some(active_frame_interval(input.display_hz)),
        };
    }

    // When only `egui` built-in animations (e.g. `animate_bool` or smooth `ScrollArea`) are
    // running, `egui` already requested a compositor-paced repaint. Returning `None` avoids
    // scheduling a premature 16 ms timer that fights 30 Hz Wayland frame callbacks.
    if !input.performance_mode && input.egui_animating {
        return RepaintDecision {
            state: ActivityState::Animating,
            next_wakeup: None,
        };
    }

    let mut next_wakeup = Duration::from_secs(input.secs_until_next_minute.max(1));

    if let Some(toast_rem) = input.toast_next_deadline {
        next_wakeup = next_wakeup.min(toast_rem.max(Duration::from_millis(50)));
    }
    if let Some(remap_rem) = input.remap_deadline {
        next_wakeup = next_wakeup.min(
            remap_rem
                .min(Duration::from_millis(250))
                .max(Duration::from_millis(50)),
        );
    }
    if let Some(idle_rem) = input.idle_power_deadline {
        next_wakeup = next_wakeup.min(idle_rem.max(Duration::from_millis(250)));
    }
    if let Some(pair_tick) = input.pairing_window_tick {
        next_wakeup = next_wakeup.min(pair_tick.max(Duration::from_millis(250)));
    }
    if let Some(res_rem) = input.resource_monitor_deadline {
        next_wakeup = next_wakeup.min(res_rem.max(Duration::from_millis(250)));
    }
    if input.show_perf_stats {
        next_wakeup = next_wakeup.min(RSS_SAMPLE_INTERVAL);
    }

    RepaintDecision {
        state: ActivityState::Idle,
        next_wakeup: Some(next_wakeup),
    }
}

/// Rolling frame-time ring buffer and ~1 Hz Linux CPU/RSS sampler for the diagnostic perf HUD.
pub(crate) struct PerfStatsTracker {
    frame_work_ms: [f32; FRAME_SAMPLE_CAPACITY],
    sample_count: usize,
    sample_cursor: usize,
    frame_timestamps: [Option<Instant>; FRAME_SAMPLE_CAPACITY],
    ts_cursor: usize,
    last_rss_sample: Option<Instant>,
    cached_rss_bytes: Option<u64>,
    prev_cpu_sample: Option<(u64, CpuSample)>,
    cached_cpu_percent: Option<f32>,
    last_text_refresh: Option<Instant>,
    last_state: ActivityState,
    last_gamepads: usize,
    line1_buf: String,
    line2_buf: String,
}

impl Default for PerfStatsTracker {
    fn default() -> Self {
        Self {
            frame_work_ms: [0.0; FRAME_SAMPLE_CAPACITY],
            sample_count: 0,
            sample_cursor: 0,
            frame_timestamps: [None; FRAME_SAMPLE_CAPACITY],
            ts_cursor: 0,
            last_rss_sample: None,
            cached_rss_bytes: None,
            prev_cpu_sample: None,
            cached_cpu_percent: None,
            last_text_refresh: None,
            last_state: ActivityState::Idle,
            last_gamepads: usize::MAX,
            line1_buf: String::with_capacity(64),
            line2_buf: String::with_capacity(64),
        }
    }
}

impl PerfStatsTracker {
    /// Records one completed UI frame's CPU work duration and timestamp.
    pub(crate) fn record_frame(&mut self, now: Instant, work_duration: Duration) {
        let ms = work_duration.as_secs_f32() * 1000.0;
        self.frame_work_ms[self.sample_cursor] = ms;
        self.sample_cursor = (self.sample_cursor + 1) % FRAME_SAMPLE_CAPACITY;
        if self.sample_count < FRAME_SAMPLE_CAPACITY {
            self.sample_count += 1;
        }

        self.frame_timestamps[self.ts_cursor] = Some(now);
        self.ts_cursor = (self.ts_cursor + 1) % FRAME_SAMPLE_CAPACITY;
    }

    /// Computes rolling `(avg_ms, max_ms)` over recorded frame CPU durations.
    #[must_use]
    pub(crate) fn frame_time_stats(&self) -> (f32, f32) {
        if self.sample_count == 0 {
            return (0.0, 0.0);
        }
        let mut sum = 0.0_f32;
        let mut max_ms = 0.0_f32;
        for &ms in &self.frame_work_ms[..self.sample_count] {
            sum += ms;
            if ms > max_ms {
                max_ms = ms;
            }
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "sample_count is bounded by FRAME_SAMPLE_CAPACITY (60)"
        )]
        let avg = sum / self.sample_count as f32;
        (avg, max_ms)
    }

    /// Counts frames presented within the trailing 1-second window.
    #[must_use]
    pub(crate) fn recent_fps(&self, now: Instant) -> usize {
        self.frame_timestamps
            .iter()
            .flatten()
            .filter(|&&ts| now.saturating_duration_since(ts) <= Duration::from_secs(1))
            .count()
    }

    /// Refreshes cached CPU/RSS (~1 Hz on Linux) and formatted display strings (~4 Hz or on change).
    pub(crate) fn refresh_display(
        &mut self,
        now: Instant,
        state: ActivityState,
        connected_gamepads: usize,
    ) {
        let should_sample = self
            .last_rss_sample
            .is_none_or(|prev| now.saturating_duration_since(prev) >= RSS_SAMPLE_INTERVAL);
        if should_sample {
            self.last_rss_sample = Some(now);
            self.cached_rss_bytes = read_process_rss_bytes();
            if let Some(curr) = read_process_cpu_sample() {
                if let Some(prev) = self.prev_cpu_sample {
                    self.cached_cpu_percent = process_cpu_usage_percent(prev, curr);
                }
                self.prev_cpu_sample = Some(curr);
            }
        }

        let state_changed = state != self.last_state || connected_gamepads != self.last_gamepads;
        let text_stale = self
            .last_text_refresh
            .is_none_or(|prev| now.saturating_duration_since(prev) >= HUD_TEXT_REFRESH_INTERVAL);

        if state_changed || text_stale {
            self.last_text_refresh = Some(now);
            self.last_state = state;
            self.last_gamepads = connected_gamepads;

            let fps = self.recent_fps(now);
            let (avg_ms, max_ms) = self.frame_time_stats();

            self.line1_buf.clear();
            let _ = write!(
                self.line1_buf,
                "{fps:>2} FPS  •  {avg_ms:.1}/{max_ms:.1} ms  •  {}",
                state.label()
            );

            self.line2_buf.clear();
            let _ = write!(self.line2_buf, "Pads: {connected_gamepads}");
            if let Some(cpu_pct) = self.cached_cpu_percent {
                let _ = write!(self.line2_buf, "  •  CPU: {cpu_pct:.1}%");
            } else {
                self.line2_buf.push_str("  •  CPU: N/A");
            }
            if let Some(rss) = self.cached_rss_bytes {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "process RSS in bytes is well below 2^52 for MiB display"
                )]
                let rss_mib = rss as f64 / (1024.0 * 1024.0);
                let _ = write!(self.line2_buf, "  •  RSS: {rss_mib:.1} MiB");
            } else {
                self.line2_buf.push_str("  •  RSS: N/A");
            }
        }
    }

    /// Renders the compact diagnostic HUD in the bottom-right safe corner.
    pub(crate) fn show(&self, ui: &egui::Ui) {
        let state_color = match self.last_state {
            ActivityState::Idle => theme::ACCENT_SUCCESS,
            ActivityState::Animating => theme::ACCENT_FOCUS,
            ActivityState::Streaming => theme::ACCENT_WARNING,
        };

        let frame = egui::Frame::new()
            .fill(theme::with_alpha(theme::BG_BAR, 0.92))
            .stroke(Stroke::new(theme::STROKE_THIN, state_color))
            .corner_radius(CornerRadius::same(theme::RADIUS_MD))
            .inner_margin(Margin::symmetric(10, 6));

        egui::Area::new(egui::Id::unique("perf_stats_overlay"))
            .order(egui::Order::Debug)
            .interactable(false)
            .anchor(Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -48.0))
            .show(ui.ctx(), |ui| {
                frame.show(ui, |ui| {
                    ui.label(
                        RichText::new(self.line1_buf.as_str())
                            .monospace()
                            .strong()
                            .size(theme::FONT_MICRO)
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(self.line2_buf.as_str())
                            .monospace()
                            .size(theme::FONT_MICRO)
                            .color(theme::TEXT_SECONDARY),
                    );
                });
            });
    }
}

/// Parses resident set size (in bytes) from Linux `/proc/self/statm` contents.
///
/// The second whitespace-delimited integer in `/proc/self/statm` is the resident page count.
#[must_use]
pub fn parse_statm_rss_bytes(statm_contents: &str, page_size: u64) -> Option<u64> {
    let resident_pages: u64 = statm_contents.split_whitespace().nth(1)?.parse().ok()?;
    resident_pages.checked_mul(page_size)
}

/// Parses resident set size (in bytes) from Linux `/proc/self/status` (`VmRSS: <kB> kB`),
/// which is independent of kernel page size (4 KiB vs 16 KiB on Raspberry Pi 5 / ARM64).
#[must_use]
pub fn parse_proc_status_vm_rss_bytes(status_contents: &str) -> Option<u64> {
    for line in status_contents.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kib = rest.split_whitespace().next()?.parse::<u64>().ok()?;
            return kib.checked_mul(1024);
        }
    }
    None
}

/// Parses process CPU jiffies (`utime + stime`) from Linux `/proc/self/stat`.
#[must_use]
pub fn parse_proc_self_stat_ticks(stat_contents: &str) -> Option<u64> {
    let (_, after_comm) = stat_contents.rsplit_once(')')?;
    let mut fields = after_comm.split_whitespace();
    let utime = fields.nth(11)?.parse::<u64>().ok()?;
    let stime = fields.next()?.parse::<u64>().ok()?;
    Some(utime.saturating_add(stime))
}

/// Computes process CPU share (`0.0..=100.0`) of total system CPU capacity from two
/// consecutive `(proc_ticks, system_cpu_sample)` snapshots.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "CPU utilization percentage for diagnostic display"
)]
pub fn process_cpu_usage_percent(prev: (u64, CpuSample), curr: (u64, CpuSample)) -> Option<f32> {
    let sys_delta = curr.1.total.checked_sub(prev.1.total)?;
    if sys_delta == 0 {
        return None;
    }
    let proc_delta = curr.0.saturating_sub(prev.0);
    Some(((proc_delta as f64 / sys_delta as f64) * 100.0).clamp(0.0, 100.0) as f32)
}

fn read_process_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let content = std::fs::read_to_string("/proc/self/status").ok()?;
        parse_proc_status_vm_rss_bytes(&content)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn read_process_cpu_sample() -> Option<(u64, CpuSample)> {
    #[cfg(target_os = "linux")]
    {
        let proc_raw = std::fs::read_to_string("/proc/self/stat").ok()?;
        let sys_raw = std::fs::read_to_string("/proc/stat").ok()?;
        let proc_ticks = parse_proc_self_stat_ticks(&proc_raw)?;
        let (sys_sample, _) = parse_proc_stat_cpu(&sys_raw)?;
        Some((proc_ticks, sys_sample))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle_input() -> RepaintGateInput {
        RepaintGateInput {
            streaming: false,
            performance_mode: false,
            egui_animating: false,
            right_stick_scrolling: false,
            controller_tester_hold: false,
            toast_animating: false,
            toast_next_deadline: None,
            confirm_pulse_active: false,
            remap_deadline: None,
            idle_power_deadline: None,
            pairing_window_tick: None,
            resource_monitor_deadline: None,
            show_perf_stats: false,
            secs_until_next_minute: 42,
            display_hz: Some(60),
        }
    }

    #[test]
    fn repaint_gate_paces_30hz_and_does_not_override_egui_vsync_repaints() {
        assert_eq!(active_frame_interval(Some(30)), Duration::from_millis(33));
        assert_eq!(active_frame_interval(Some(60)), Duration::from_millis(17));
        assert_eq!(active_frame_interval(Some(120)), Duration::from_millis(8));
        assert_eq!(active_frame_interval(None), Duration::from_millis(17));

        let mut egui_only = idle_input();
        egui_only.display_hz = Some(30);
        egui_only.egui_animating = true;
        assert_eq!(
            evaluate_repaint_gate(egui_only),
            RepaintDecision {
                state: ActivityState::Animating,
                next_wakeup: None,
            }
        );

        let mut scroll_30hz = idle_input();
        scroll_30hz.display_hz = Some(30);
        scroll_30hz.right_stick_scrolling = true;
        assert_eq!(
            evaluate_repaint_gate(scroll_30hz),
            RepaintDecision {
                state: ActivityState::Animating,
                next_wakeup: Some(Duration::from_millis(33)),
            }
        );
    }

    #[test]
    fn repaint_gate_drops_to_reactive_idle_on_static_screen() {
        let decision = evaluate_repaint_gate(idle_input());
        assert_eq!(decision.state, ActivityState::Idle);
        assert_eq!(decision.next_wakeup, Some(Duration::from_secs(42)));
    }

    #[test]
    fn repaint_gate_suspends_wakeups_while_streaming() {
        let mut input = idle_input();
        input.streaming = true;
        input.egui_animating = true;
        input.right_stick_scrolling = true;
        let decision = evaluate_repaint_gate(input);
        assert_eq!(decision.state, ActivityState::Streaming);
        assert_eq!(decision.next_wakeup, None);
    }

    #[test]
    fn repaint_gate_suppresses_decorative_animations_in_performance_mode() {
        let mut input = idle_input();
        input.performance_mode = true;
        input.egui_animating = true;
        input.toast_animating = true;
        input.confirm_pulse_active = true;
        let decision = evaluate_repaint_gate(input);
        assert_eq!(decision.state, ActivityState::Idle);
        assert_eq!(decision.next_wakeup, Some(Duration::from_secs(42)));
    }

    #[test]
    fn repaint_gate_selects_shortest_active_deadline() {
        let mut input = idle_input();
        input.toast_next_deadline = Some(Duration::from_secs(4));
        input.idle_power_deadline = Some(Duration::from_secs(12));
        let decision = evaluate_repaint_gate(input);
        assert_eq!(decision.state, ActivityState::Idle);
        assert_eq!(decision.next_wakeup, Some(Duration::from_secs(4)));

        input.pairing_window_tick = Some(Duration::from_secs(1));
        let decision = evaluate_repaint_gate(input);
        assert_eq!(decision.state, ActivityState::Idle);
        assert_eq!(decision.next_wakeup, Some(Duration::from_secs(1)));
    }

    #[test]
    fn parse_statm_rss_bytes_reads_second_field() {
        let sample = "142031 8192 5120 412 0 11200 0\n";
        assert_eq!(parse_statm_rss_bytes(sample, 4096), Some(8192 * 4096));
        assert_eq!(parse_statm_rss_bytes("only_one_field", 4096), None);
        assert_eq!(parse_statm_rss_bytes("123 not_a_num", 4096), None);
    }

    #[test]
    fn parse_proc_status_vm_rss_bytes_parses_kib_to_bytes() {
        let sample = "Name:\tdocked\nVmSize:\t  512000 kB\nVmRSS:\t   42180 kB\nThreads:\t3\n";
        assert_eq!(parse_proc_status_vm_rss_bytes(sample), Some(42_180 * 1024));
        assert_eq!(parse_proc_status_vm_rss_bytes("Name:\tdocked\n"), None);
        assert_eq!(
            parse_proc_status_vm_rss_bytes("VmRSS:\tnot_a_num kB\n"),
            None
        );
    }

    #[test]
    fn parse_proc_self_stat_ticks_handles_spaces_and_parens_in_comm() {
        let sample = "1234 (docked (ui)) S 1 1234 1234 0 -1 4194304 100 0 0 0 42 8 0 0 20 0 3 0\n";
        assert_eq!(parse_proc_self_stat_ticks(sample), Some(50));
        assert_eq!(parse_proc_self_stat_ticks("1234 (docked) S 1 2"), None);
    }

    #[test]
    fn process_cpu_usage_percent_computes_ratio() {
        let prev = (
            100,
            CpuSample {
                total: 1000,
                idle: 800,
            },
        );
        let curr = (
            125,
            CpuSample {
                total: 1100,
                idle: 875,
            },
        );
        let pct = process_cpu_usage_percent(prev, curr).expect("valid delta");
        assert!((pct - 25.0).abs() < 0.01);
        assert_eq!(process_cpu_usage_percent(prev, prev), None);
    }

    #[test]
    fn perf_tracker_computes_avg_and_max_frame_times() {
        let mut tracker = PerfStatsTracker::default();
        let now = Instant::now();
        tracker.record_frame(now, Duration::from_millis(2));
        tracker.record_frame(now, Duration::from_millis(6));
        let (avg, max) = tracker.frame_time_stats();
        assert!((avg - 4.0).abs() < 0.05);
        assert!((max - 6.0).abs() < 0.05);
        assert_eq!(tracker.recent_fps(now), 2);
    }
}
