//! Centered controller-navigable confirmation modal for high-impact destructive actions.

use eframe::egui::{self, Align2, RichText};

use crate::config::BindableAction;
use crate::state::{AppState, PendingConfirm};
use crate::ui::controls::{modal_button, modal_frame, modal_scrim};
use crate::ui::{glyphs, theme};

/// Renders the centered confirmation modal when `state.pending_confirm` is a [`PendingConfirm::Modal`].
pub fn show(ui: &mut egui::Ui, state: &mut AppState) {
    let Some(PendingConfirm::Modal {
        action,
        confirm_focused,
    }) = state.pending_confirm.as_ref()
    else {
        return;
    };

    let title = action.modal_title();
    let message = action.modal_message();
    let confirm_text = action.confirm_button_label();
    let is_confirm_focused = *confirm_focused;
    let active_glyphs = state.glyphs();

    let screen_rect = ui.ctx().content_rect();
    let mut clicked_cancel = modal_scrim(ui.ctx(), "confirm_modal_scrim", screen_rect);
    let mut clicked_confirm = false;

    let frame = modal_frame(theme::ACCENT_DANGER);
    let modal_width = theme::responsive_modal_width(screen_rect.width(), 520.0);

    egui::Area::new(egui::Id::unique("confirm_modal"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ui.ctx(), |ui| {
            frame.show(ui, |ui| {
                ui.set_width(modal_width);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(title)
                            .strong()
                            .size(theme::FONT_HEADING)
                            .color(theme::ACCENT_DANGER),
                    );
                    ui.add_space(12.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(&message)
                                .size(16.0)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .wrap(),
                    );
                    ui.add_space(24.0);

                    let button_width = ((modal_width - 16.0) * 0.5).max(130.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 16.0;
                        if modal_button(ui, "Cancel", button_width, !is_confirm_focused, false) {
                            clicked_cancel = true;
                        }
                        if modal_button(ui, confirm_text, button_width, is_confirm_focused, true) {
                            clicked_confirm = true;
                        }
                    });

                    ui.add_space(16.0);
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

    if clicked_cancel {
        state.dismiss_confirm();
    } else if clicked_confirm
        && let Some(PendingConfirm::Modal { action, .. }) = state.pending_confirm.take()
    {
        state.execute_confirmed_action(action);
    }
}
