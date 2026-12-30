//! Bounded, deduplicating status toast queue with smooth enter/exit fade transitions.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, CornerRadius, Margin, RichText, Stroke};

use crate::ui::theme;

const MAX_QUEUED_TOASTS: usize = 3;
const TOAST_VISIBLE_DURATION: Duration = Duration::from_secs(5);
const PERSISTENT_TOAST_SAFETY_TIMEOUT: Duration = Duration::from_secs(20);
const TOAST_FADE_IN: Duration = Duration::from_millis(140);
const TOAST_FADE_OUT: Duration = Duration::from_millis(180);

/// Visual severity tone of a status toast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastTone {
    /// Informational accent toast.
    Info,
    /// Warning / timeout / armed-confirm toast.
    Warning,
    /// Error / failure toast.
    Danger,
}

impl ToastTone {
    /// Classifies a status toast message into an info, warning, or danger visual tone.
    #[must_use]
    pub fn classify(message: &str) -> Self {
        let lower = message.to_ascii_lowercase();
        if lower.contains("failed") || lower.contains("error") || lower.contains("invalid") {
            Self::Danger
        } else if lower.contains("again to") || lower.contains("timed out") {
            Self::Warning
        } else {
            Self::Info
        }
    }

    /// Returns the border accent color corresponding to this toast tone.
    #[must_use]
    pub const fn accent_color(self) -> Color32 {
        match self {
            Self::Info => theme::ACCENT_FOCUS,
            Self::Warning => theme::ACCENT_WARNING,
            Self::Danger => theme::ACCENT_DANGER,
        }
    }
}

/// One toast entry inside [`ToastQueue`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct ToastEntry {
    key: String,
    message: String,
    tone: ToastTone,
    persistent: bool,
    shown_at: Instant,
    expires_at: Option<Instant>,
}

/// Bounded queue that prevents overlapping/stacked toasts and deduplicates repeated updates
/// sharing the same prefix key (such as `"Volume: 65%"` -> `"Volume: 70%"`).
#[derive(Debug, Default)]
pub struct ToastQueue {
    entries: VecDeque<ToastEntry>,
    last_observed_banner: Option<String>,
}

impl ToastQueue {
    /// Synchronizes the queue with `status_banner`, pushing new messages and expiring finished
    /// toasts. Clears `*status_banner` once the active toast finishes dismissing.
    pub fn sync_with_banner(
        &mut self,
        status_banner: &mut Option<String>,
        now: Instant,
        performance_mode: bool,
    ) {
        if *status_banner != self.last_observed_banner {
            self.last_observed_banner.clone_from(status_banner);
            if let Some(msg) = status_banner.as_deref() {
                self.push(msg, now);
            } else {
                self.entries.clear();
            }
        }

        self.advance(now, performance_mode);

        if self.entries.is_empty() && status_banner.is_some() {
            *status_banner = None;
            self.last_observed_banner = None;
        }
    }

    /// Pushes a toast message, replacing any active/queued toast with the same deduplication key.
    ///
    /// Progress toasts ending in `"..."` stay visible while work is in progress (replaced
    /// immediately on completion), bounded by [`PERSISTENT_TOAST_SAFETY_TIMEOUT`] so no toast can
    /// ever hang indefinitely if a background command drops silently.
    pub fn push(&mut self, message: &str, now: Instant) {
        let key = toast_dedup_key(message).to_owned();
        let persistent = message.ends_with("...");
        let ttl = if persistent {
            PERSISTENT_TOAST_SAFETY_TIMEOUT
        } else {
            TOAST_VISIBLE_DURATION
        };
        let expires_at = Some(now + ttl);
        let tone = ToastTone::classify(message);

        // If the currently visible toast shares the same key (or is a persistent progress toast
        // now replaced by a new progress stage or completion message), update it smoothly in place.
        if let Some(front) = self.entries.front_mut()
            && (front.key == key || front.persistent)
        {
            front.key = key;
            message.clone_into(&mut front.message);
            front.tone = tone;
            front.persistent = persistent;
            front.expires_at = expires_at;
            return;
        }

        if let Some(existing) = self.entries.iter_mut().find(|e| e.key == key) {
            message.clone_into(&mut existing.message);
            existing.tone = tone;
            existing.persistent = persistent;
            existing.expires_at = expires_at;
            return;
        }

        if self.entries.len() >= MAX_QUEUED_TOASTS {
            self.entries.pop_front();
        }
        self.entries.push_back(ToastEntry {
            key,
            message: message.to_owned(),
            tone,
            persistent,
            shown_at: now,
            expires_at,
        });
    }

    /// Removes expired toasts and promotes the next queued toast if present.
    pub fn advance(&mut self, now: Instant, performance_mode: bool) {
        let fade_tail = if performance_mode {
            Duration::ZERO
        } else {
            TOAST_FADE_OUT
        };
        while let Some(front) = self.entries.front() {
            if let Some(deadline) = front.expires_at
                && now >= deadline + fade_tail
            {
                self.entries.pop_front();
                if let Some(next) = self.entries.front_mut() {
                    next.shown_at = now;
                    let ttl = if next.persistent {
                        PERSISTENT_TOAST_SAFETY_TIMEOUT
                    } else {
                        TOAST_VISIBLE_DURATION
                    };
                    next.expires_at = Some(now + ttl);
                }
            } else {
                break;
            }
        }
    }

    /// Returns `(is_animating, next_deadline)` for reactive repaint scheduling.
    #[must_use]
    pub fn repaint_state(&self, now: Instant, performance_mode: bool) -> (bool, Option<Duration>) {
        let Some(front) = self.entries.front() else {
            return (false, None);
        };

        if performance_mode {
            let next_deadline = front
                .expires_at
                .map(|deadline| deadline.saturating_duration_since(now));
            return (false, next_deadline);
        }

        let since_show = now.saturating_duration_since(front.shown_at);
        if since_show < TOAST_FADE_IN {
            return (true, None);
        }

        if let Some(deadline) = front.expires_at {
            if now >= deadline {
                return (true, None);
            }
            return (false, Some(deadline.saturating_duration_since(now)));
        }

        (false, None)
    }

    /// Returns the active toast opacity (`0.0..=1.0`).
    #[must_use]
    pub fn active_alpha(&self, now: Instant, performance_mode: bool) -> f32 {
        let Some(front) = self.entries.front() else {
            return 0.0;
        };
        if performance_mode {
            return 1.0;
        }
        let enter_t = now.saturating_duration_since(front.shown_at).as_secs_f32()
            / TOAST_FADE_IN.as_secs_f32();
        let enter_alpha = theme::ease_out_cubic(enter_t);

        let exit_alpha = if let Some(deadline) = front.expires_at
            && now >= deadline
        {
            let out_t = now.saturating_duration_since(deadline).as_secs_f32()
                / TOAST_FADE_OUT.as_secs_f32();
            1.0 - theme::ease_out_cubic(out_t)
        } else {
            1.0
        };

        (enter_alpha * exit_alpha).clamp(0.0, 1.0)
    }

    /// Renders the active toast at the top-center of the viewport without ever overlapping.
    pub fn show(&self, ui: &egui::Ui, now: Instant, performance_mode: bool) {
        let Some(front) = self.entries.front() else {
            return;
        };
        let alpha = self.active_alpha(now, performance_mode);
        if alpha <= 0.01 {
            return;
        }

        let screen_rect = ui.ctx().content_rect();
        let max_width = (screen_rect.width() - 64.0).clamp(280.0, 740.0);
        let accent = theme::with_alpha(front.tone.accent_color(), alpha);
        let fill = theme::with_alpha(theme::BG_TOAST, alpha);
        let text_color = theme::with_alpha(theme::TEXT_PRIMARY, alpha);

        let slide_y = if performance_mode {
            62.0
        } else {
            62.0 - (1.0 - alpha) * 8.0
        };

        let frame = egui::Frame::new()
            .fill(fill)
            .stroke(Stroke::new(theme::STROKE_MEDIUM, accent))
            .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
            .inner_margin(Margin::symmetric(18, 10));

        egui::Area::new(egui::Id::unique("status_toast"))
            .order(egui::Order::Debug)
            .interactable(false)
            .anchor(Align2::CENTER_TOP, egui::vec2(0.0, slide_y))
            .show(ui.ctx(), |ui| {
                frame.show(ui, |ui| {
                    ui.set_max_width(max_width);
                    ui.add(
                        egui::Label::new(
                            RichText::new(front.message.as_str())
                                .strong()
                                .size(theme::FONT_BODY)
                                .color(text_color),
                        )
                        .wrap(),
                    );
                });
            });
    }

    /// Number of active + queued toasts (used by unit tests).
    #[cfg(test)]
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no toast is active or queued (used by unit tests).
    #[cfg(test)]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Extracts a stable deduplication key so related status updates replace cleanly in place
/// (e.g. `"Volume: 60%"` -> `"Volume: 65%"` or `"Cancelled pairing with PC"` -> `"Paired with PC"`).
#[must_use]
pub fn toast_dedup_key(message: &str) -> &str {
    if message.starts_with("Paired with ")
        || message.starts_with("Cancelled pairing with ")
        || message.starts_with("Pairing ")
    {
        return "pairing";
    }
    message
        .split_once(':')
        .map_or(message, |(prefix, _)| prefix.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_key_toasts_replace_in_place_without_stacking() {
        let mut queue = ToastQueue::default();
        let t0 = Instant::now();
        queue.push("Volume: 60%", t0);
        queue.push("Volume: 65%", t0 + Duration::from_millis(50));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.entries[0].message, "Volume: 65%");
    }

    #[test]
    fn paired_toast_replaces_cancelled_pairing_toast_immediately() {
        let mut queue = ToastQueue::default();
        let t0 = Instant::now();
        queue.push("Cancelled pairing with Gaming PC", t0);
        queue.push("Paired with Gaming PC", t0 + Duration::from_millis(100));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.entries[0].message, "Paired with Gaming PC");
    }

    #[test]
    fn toast_queue_is_bounded_and_expires_cleanly() {
        let mut queue = ToastQueue::default();
        let t0 = Instant::now();
        for i in 0..5 {
            queue.push(&format!("Notice {i}"), t0);
        }
        assert_eq!(queue.len(), MAX_QUEUED_TOASTS);

        // Drops to idle between fade-in and fade-out.
        let steady = t0 + Duration::from_secs(2);
        let (animating, deadline) = queue.repaint_state(steady, false);
        assert!(!animating);
        assert!(deadline.is_some());

        // Performance mode snaps immediately with zero fade animation.
        let (perf_anim, _) = queue.repaint_state(t0, true);
        assert!(!perf_anim);
        assert!((queue.active_alpha(t0, true) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn progress_toast_has_safety_timeout_and_cannot_hang_indefinitely() {
        let mut queue = ToastQueue::default();
        let t0 = Instant::now();
        let mut banner = Some("Refreshing device network info...".to_owned());
        queue.sync_with_banner(&mut banner, t0, true);
        assert_eq!(queue.len(), 1);
        assert!(banner.is_some());

        // Still visible while within the safety timeout.
        queue.sync_with_banner(&mut banner, t0 + Duration::from_secs(10), true);
        assert_eq!(queue.len(), 1);

        // Auto-expires once safety timeout elapses so no toast can stay stuck forever.
        queue.sync_with_banner(
            &mut banner,
            t0 + PERSISTENT_TOAST_SAFETY_TIMEOUT + Duration::from_secs(1),
            true,
        );
        assert!(queue.is_empty());
        assert!(banner.is_none());
    }
}
