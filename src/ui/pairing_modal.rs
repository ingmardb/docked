//! Controller-navigable modal overlay for live Moonlight host pairing PIN entry.

use eframe::egui::{self, Align2, CornerRadius, Margin, RichText, Sense, Stroke};

use crate::config::BindableAction;
use crate::state::AppState;
use crate::ui::controls::{modal_frame, modal_scrim};
use crate::ui::{glyphs, theme};

/// Renders the Moonlight pairing modal when `state.pairing_modal` is `Some`.
pub fn show(ui: &mut egui::Ui, state: &mut AppState) {
    let Some(modal) = state.pairing_modal.as_ref() else {
        return;
    };

    let host_name = modal.host_name.as_str();
    let pin = modal.pin.as_deref();
    let status_message = modal.status_message.as_str();
    let active_glyphs = state.glyphs();

    let screen_rect = ui.ctx().content_rect();
    let mut cancel_clicked = modal_scrim(ui.ctx(), "pairing_modal_scrim", screen_rect);

    let frame = modal_frame(theme::ACCENT_FOCUS);
    let modal_width = theme::responsive_modal_width(screen_rect.width(), theme::MODAL_MAX_WIDTH);

    egui::Area::new(egui::Id::unique("pairing_modal"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ui.ctx(), |ui| {
            frame.show(ui, |ui| {
                ui.set_width(modal_width);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(format!("Pairing with {host_name}"))
                            .strong()
                            .size(theme::FONT_HEADING)
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.add_space(10.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(status_message)
                                .size(theme::FONT_BODY)
                                .color(theme::TEXT_SECONDARY),
                        )
                        .wrap(),
                    );
                    ui.add_space(20.0);

                    if let Some(pin_code) = pin {
                        draw_pin_box(ui, pin_code);
                    } else {
                        ui.label(
                            RichText::new("Waiting for PIN from Moonlight...")
                                .strong()
                                .size(theme::FONT_SUBHEADING)
                                .color(theme::ACCENT_WARNING),
                        );
                    }

                    ui.add_space(22.0);
                    if draw_cancel_button(ui, active_glyphs) {
                        cancel_clicked = true;
                    }
                });
            });
        });

    if cancel_clicked {
        state.cancel_pairing();
    }
}

fn draw_pin_box(ui: &mut egui::Ui, pin_code: &str) {
    let mut spaced_buf = [0_u8; 64];
    let spaced_pin = format_spaced_pin(pin_code, &mut spaced_buf);
    egui::Frame::new()
        .fill(theme::BG_BASE)
        .stroke(Stroke::new(theme::STROKE_FOCUS, theme::ACCENT_FOCUS))
        .corner_radius(CornerRadius::same(theme::RADIUS_TILE))
        .inner_margin(Margin::symmetric(32, 18))
        .show(ui, |ui| {
            ui.label(
                RichText::new(spaced_pin)
                    .monospace()
                    .strong()
                    .size(52.0)
                    .color(theme::ACCENT_FOCUS),
            );
        });
}

fn draw_cancel_button(ui: &mut egui::Ui, active_glyphs: crate::input::ButtonGlyphs<'_>) -> bool {
    let cancel_resp = egui::Frame::new()
        .fill(theme::ACCENT_FOCUS)
        .stroke(Stroke::new(theme::STROKE_FOCUS, theme::TEXT_PRIMARY))
        .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
        .inner_margin(Margin::symmetric(22, 11))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                glyphs::action_badge(ui, active_glyphs, BindableAction::Back, 22.0);
                ui.label(
                    RichText::new("Cancel Pairing")
                        .strong()
                        .size(16.0)
                        .color(theme::TEXT_ON_ACCENT),
                );
            });
        })
        .response;

    let clicked = cancel_resp.interact(Sense::click()).clicked();
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        glyphs::prompt_pair(
            ui,
            active_glyphs,
            BindableAction::Confirm,
            "Cancel",
            theme::FONT_SMALL,
            theme::TEXT_SECONDARY,
        );
        glyphs::prompt_pair(
            ui,
            active_glyphs,
            BindableAction::Back,
            "Back",
            theme::FONT_SMALL,
            theme::TEXT_SECONDARY,
        );
    });
    clicked
}

/// Inserts double spaces between ASCII PIN digits into a stack buffer for 10-foot legibility.
fn format_spaced_pin<'a>(pin: &'a str, buf: &'a mut [u8; 64]) -> &'a str {
    let mut len = 0;
    for (idx, b) in pin.bytes().enumerate() {
        if !b.is_ascii() {
            return pin;
        }
        if idx > 0 {
            if len + 2 > buf.len() {
                return pin;
            }
            buf[len] = b' ';
            buf[len + 1] = b' ';
            len += 2;
        }
        if len + 1 > buf.len() {
            return pin;
        }
        buf[len] = b;
        len += 1;
    }
    std::str::from_utf8(&buf[..len]).unwrap_or(pin)
}
