//! Centered controller-navigable Layer 1 pre-stream warning modal when a critical framerate or
//! hardware-decode mismatch is detected right before launching Moonlight.

use eframe::egui::{self, Align2, RichText};

use crate::config::BindableAction;
use crate::moonlight::health::HealthSeverity;
use crate::state::AppState;
use crate::ui::controls::{badge_pill, modal_button, modal_frame, modal_scrim};
use crate::ui::{glyphs, theme};

/// Renders the pre-stream warning modal when [`AppState::stream_warning_modal`] is active.
#[expect(
    clippy::too_many_lines,
    reason = "renders dimmed scrim, warning cards with fix suggestions, action buttons, and gamepad hint footer"
)]
pub fn show(ui: &mut egui::Ui, state: &mut AppState) {
    let Some(modal) = state.stream_warning_modal.as_ref() else {
        return;
    };

    let app_name = modal.app_name.clone();
    let focused_btn = modal.focused_button;
    let suggested_fps = modal.report.suggested_match_fps;
    let issues: Vec<_> = modal
        .report
        .findings
        .iter()
        .filter(|f| f.severity >= HealthSeverity::Warning)
        .cloned()
        .collect();
    let active_glyphs = state.glyphs();

    let screen_rect = ui.ctx().content_rect();
    let mut action_choice: Option<usize> = None;
    if modal_scrim(ui.ctx(), "stream_warning_modal_scrim", screen_rect) {
        action_choice = Some(0);
    }

    let modal_width = theme::responsive_modal_width(screen_rect.width(), 600.0);
    let frame = modal_frame(theme::ACCENT_WARNING);

    egui::Area::new(egui::Id::unique("stream_warning_modal"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ui.ctx(), |ui| {
            frame.show(ui, |ui| {
                ui.set_width(modal_width);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Pre-Stream Health Warning")
                            .strong()
                            .size(theme::FONT_HEADING)
                            .color(theme::ACCENT_WARNING),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Before launching '{app_name}':"))
                            .size(theme::FONT_BODY)
                            .color(theme::TEXT_SECONDARY),
                    );
                    ui.add_space(12.0);

                    for finding in &issues {
                        let badge_color = match finding.severity {
                            HealthSeverity::Critical => theme::ACCENT_DANGER,
                            HealthSeverity::Warning => theme::ACCENT_WARNING,
                            HealthSeverity::Info => theme::ACCENT_FOCUS,
                            HealthSeverity::Healthy => theme::ACCENT_SUCCESS,
                        };
                        egui::Frame::new()
                            .fill(theme::BG_CARD)
                            .stroke(egui::Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE))
                            .corner_radius(egui::CornerRadius::same(theme::RADIUS_CARD))
                            .inner_margin(egui::Margin::symmetric(12, 10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    badge_pill(
                                        ui,
                                        finding.severity.badge_label(),
                                        badge_color,
                                        true,
                                    );
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new(&finding.category)
                                            .strong()
                                            .size(theme::FONT_BODY)
                                            .color(theme::TEXT_PRIMARY),
                                    );
                                });
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&finding.summary)
                                            .size(theme::FONT_SMALL)
                                            .color(theme::TEXT_PRIMARY),
                                    )
                                    .wrap(),
                                );
                                if let Some(sug) = finding.suggestion.as_deref() {
                                    ui.add_space(3.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("Suggested fix: {sug}"))
                                                .size(theme::FONT_CAPTION)
                                                .color(theme::TEXT_SECONDARY),
                                        )
                                        .wrap(),
                                    );
                                }
                            });
                        ui.add_space(8.0);
                    }

                    ui.add_space(10.0);

                    let has_fps_fix = suggested_fps.is_some();
                    let btn_count = if has_fps_fix { 3.0 } else { 2.0 };
                    let spacing = 12.0;
                    let btn_w =
                        ((modal_width - spacing * (btn_count - 1.0)) / btn_count).max(120.0);

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = spacing;
                        if modal_button(ui, "Cancel", btn_w, focused_btn == 0, false) {
                            action_choice = Some(0);
                        }
                        if modal_button(ui, "Launch Anyway", btn_w, focused_btn == 1, !has_fps_fix)
                        {
                            action_choice = Some(1);
                        }
                        if has_fps_fix
                            && modal_button(
                                ui,
                                "Match FPS & Launch",
                                btn_w,
                                focused_btn == 2,
                                false,
                            )
                        {
                            action_choice = Some(2);
                        }
                    });

                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 16.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            glyphs::neutral_pill(ui, "◀/▶", 18.0);
                            ui.label(
                                RichText::new("Choose")
                                    .size(theme::FONT_SMALL)
                                    .color(theme::TEXT_SECONDARY),
                            );
                        });
                        glyphs::prompt_pair(
                            ui,
                            active_glyphs,
                            BindableAction::Confirm,
                            "Select",
                            theme::FONT_SMALL,
                            theme::TEXT_SECONDARY,
                        );
                        glyphs::prompt_pair(
                            ui,
                            active_glyphs,
                            BindableAction::Back,
                            "Cancel",
                            theme::FONT_SMALL,
                            theme::TEXT_SECONDARY,
                        );
                    });
                });
            });
        });

    match action_choice {
        Some(0) => state.dismiss_stream_warning_modal(),
        Some(1) => state.stream_warning_launch_anyway(),
        Some(2) => state.stream_warning_match_fps_and_launch(),
        _ => {}
    }
}
