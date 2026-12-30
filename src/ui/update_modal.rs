//! Controller-navigable modal prompting the user when a newer GitHub release is available.

use eframe::egui::{self, Align2, CornerRadius, Margin, RichText, Stroke};

use crate::config::BindableAction;
use crate::state::AppState;
use crate::ui::controls::{modal_button, modal_frame, modal_scrim};
use crate::ui::{UiStringCache, glyphs, theme};

/// Renders the self-update prompt modal when `state.update_modal` is `Some`.
#[expect(
    clippy::too_many_lines,
    reason = "renders update available, installing progress, and restart-ready states in one modal"
)]
pub(crate) fn show(ui: &mut egui::Ui, state: &mut AppState, ui_cache: &mut UiStringCache) {
    let Some(modal) = state.update_modal.as_ref() else {
        return;
    };

    let current_tag = ui_cache.version_tag().to_owned();
    let new_tag = modal.release.tag.as_str();
    let notes = modal.release.notes.as_str();
    let update_focused = modal.update_focused;
    let progress = modal.progress.as_deref();
    let restart_ready = modal.restart_ready;
    let active_glyphs = state.glyphs();

    let screen_rect = ui.ctx().content_rect();
    let modal_width = theme::responsive_modal_width(screen_rect.width(), theme::MODAL_MAX_WIDTH);

    let mut clicked_update = false;
    let mut clicked_later =
        modal_scrim(ui.ctx(), "update_modal_scrim", screen_rect) && progress.is_none();

    let frame = modal_frame(theme::ACCENT_FOCUS);

    egui::Area::new(egui::Id::unique("update_modal"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ui.ctx(), |ui| {
            frame.show(ui, |ui| {
                ui.set_width(modal_width);
                ui.vertical_centered(|ui| {
                    let heading = if restart_ready {
                        "Update Installed"
                    } else {
                        "Update Available"
                    };
                    ui.label(
                        RichText::new(heading)
                            .strong()
                            .size(theme::FONT_HEADING)
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.add_space(10.0);

                    egui::Frame::new()
                        .fill(theme::BG_BASE)
                        .stroke(Stroke::new(theme::STROKE_MEDIUM, theme::ACCENT_SUCCESS))
                        .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
                        .inner_margin(Margin::symmetric(18, 8))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!("{current_tag}  →  {new_tag}"))
                                    .monospace()
                                    .strong()
                                    .size(theme::FONT_SUBHEADING)
                                    .color(theme::ACCENT_SUCCESS),
                            );
                        });

                    ui.add_space(14.0);
                    let body = if restart_ready {
                        "The update has finished installing. Would you like to restart Docked now to use the new version?"
                    } else {
                        notes
                    };
                    draw_release_notes_box(ui, body);
                    ui.add_space(20.0);

                    if let Some(stage) = progress {
                        egui::Frame::new()
                            .fill(theme::BG_CARD_FOCUSED)
                            .stroke(Stroke::new(theme::STROKE_MEDIUM, theme::ACCENT_FOCUS))
                            .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
                            .inner_margin(Margin::symmetric(20, 12))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(stage)
                                            .strong()
                                            .size(16.0)
                                            .color(theme::ACCENT_FOCUS),
                                    )
                                    .wrap(),
                                );
                            });
                    } else {
                        let btn_w = ((modal_width - 16.0) * 0.5).max(140.0);
                        let primary_label = if restart_ready {
                            "Restart Now"
                        } else {
                            "Update Now"
                        };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 16.0;
                            if modal_button(ui, primary_label, btn_w, update_focused, false) {
                                clicked_update = true;
                            }
                            if modal_button(ui, "Later", btn_w, !update_focused, false) {
                                clicked_later = true;
                            }
                        });

                        ui.add_space(16.0);
                        draw_update_footer(ui, active_glyphs);
                    }
                });
            });
        });

    if clicked_update {
        state.start_modal_update();
    } else if clicked_later {
        state.dismiss_update_modal();
    }
}

fn draw_release_notes_box(ui: &mut egui::Ui, notes: &str) {
    egui::Frame::new()
        .fill(theme::BG_BASE)
        .stroke(Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical()
                .max_height(130.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(notes)
                                .size(theme::FONT_SMALL)
                                .color(theme::TEXT_SECONDARY),
                        )
                        .wrap(),
                    );
                });
        });
}

fn draw_update_footer(ui: &mut egui::Ui, active_glyphs: crate::input::ButtonGlyphs<'_>) {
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
            "Later",
            theme::FONT_SMALL,
            theme::TEXT_SECONDARY,
        );
    });
}
