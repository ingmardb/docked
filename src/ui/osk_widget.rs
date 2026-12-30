//! Controller-driven On-Screen Keyboard (OSK) overlay widget.

use eframe::egui::{self, Align2, Color32, CornerRadius, Margin, RichText, Stroke};

use crate::config::{BindableAction, ControllerButton};
use crate::input::ButtonGlyphs;
use crate::state::AppState;
use crate::state::osk::{OskKey, OskLayer};
use crate::ui::controls::modal_scrim;
use crate::ui::{UiStringCache, glyphs, theme};

/// Renders the On-Screen Keyboard overlay with modal scrim when `state.osk` is `Some`.
pub(crate) fn show(ui: &mut egui::Ui, state: &mut AppState, ui_cache: &mut UiStringCache) {
    let Some(osk) = state.osk.as_ref() else {
        return;
    };

    let screen_rect = ui.ctx().content_rect();
    let max_safe_w = (screen_rect.width() - f32::from(theme::SAFE_MARGIN_X) * 2.0).max(320.0);
    let keyboard_width = max_safe_w.min(960.0);
    let key_height = (screen_rect.height() * 0.066).clamp(38.0, 48.0);

    let title = osk.title();
    let layer = osk.layer();
    let layer_badge = osk.active_layer_badge();
    let focused_coords = osk.focused_coords();
    let rows = osk.rows();
    let is_masked = osk.is_masked();
    let is_revealed = osk.is_revealed();
    let can_undo_clear = osk.can_undo_clear();
    let char_len = osk.char_len();
    let max_len = osk.max_len();
    osk.write_preview_with_cursor(&mut ui_cache.osk_preview_buf);

    let active_glyphs = state.glyphs();

    let mut clicked_key: Option<OskKey> = None;
    let mut toggle_reveal_clicked = false;

    // Full-screen modal scrim prevents pointer pass-through to the sidebar or library underneath.
    if modal_scrim(ui.ctx(), "osk_scrim", screen_rect) {
        state.cancel_osk();
        return;
    }

    let frame = egui::Frame::new()
        .fill(theme::BG_OVERLAY)
        .stroke(Stroke::new(theme::STROKE_FOCUS, theme::ACCENT_FOCUS))
        .corner_radius(CornerRadius::same(theme::RADIUS_TILE))
        .inner_margin(Margin::symmetric(18, 16));

    egui::Area::new(egui::Id::unique("osk_overlay"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_BOTTOM, egui::vec2(0.0, -20.0))
        .show(ui.ctx(), |ui| {
            frame.show(ui, |ui| {
                ui.set_width(keyboard_width);

                // Header + char counter + masked reveal toggle + Layer badge.
                if draw_osk_header(
                    ui,
                    title,
                    layer_badge,
                    char_len,
                    max_len,
                    is_masked,
                    is_revealed,
                    active_glyphs.osk_reveal(),
                ) {
                    toggle_reveal_clicked = true;
                }

                ui.add_space(10.0);
                draw_osk_preview(ui, ui_cache.osk_preview_buf.as_str());
                ui.add_space(12.0);

                // 5 keyboard rows.
                for (row_idx, row) in rows.iter().enumerate() {
                    if let Some(key) = draw_key_row(
                        ui,
                        row,
                        row_idx,
                        focused_coords,
                        keyboard_width,
                        key_height,
                        layer,
                        can_undo_clear,
                    ) {
                        clicked_key = Some(key);
                    }
                    ui.add_space(6.0);
                }

                ui.add_space(6.0);
                draw_osk_hints(ui, active_glyphs, is_masked);
            });
        });

    if toggle_reveal_clicked {
        if let Some(osk_mut) = state.osk.as_mut() {
            osk_mut.toggle_reveal();
        }
    } else if let Some(key) = clicked_key {
        state.activate_osk_key(key);
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "renders keyboard and controller OSK legend hint pairs in one flat layout"
)]
fn draw_osk_hints(ui: &mut egui::Ui, active_glyphs: ButtonGlyphs<'_>, is_masked: bool) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        ui.spacing_mut().item_spacing.y = 6.0;

        if active_glyphs.is_keyboard() {
            glyphs::prompt_pair(
                ui,
                active_glyphs,
                BindableAction::OskSubmit,
                "Done",
                13.0,
                theme::TEXT_SECONDARY,
            );
            glyphs::prompt_pair(
                ui,
                active_glyphs,
                BindableAction::OskBackspace,
                "Delete",
                13.0,
                theme::TEXT_SECONDARY,
            );
            glyphs::prompt_pair(
                ui,
                active_glyphs,
                BindableAction::OskNextLayer,
                "Layer",
                13.0,
                theme::TEXT_SECONDARY,
            );
            if is_masked {
                glyphs::button_or_key_prompt_pair(
                    ui,
                    active_glyphs,
                    ControllerButton::RightThumb,
                    "F1",
                    "Show/Hide",
                    13.0,
                    theme::TEXT_SECONDARY,
                );
            }
            glyphs::prompt_pair(
                ui,
                active_glyphs,
                BindableAction::Back,
                "Cancel",
                13.0,
                theme::TEXT_SECONDARY,
            );
            return;
        }

        glyphs::prompt_pair(
            ui,
            active_glyphs,
            BindableAction::Confirm,
            "Type",
            13.0,
            theme::TEXT_SECONDARY,
        );
        glyphs::prompt_pair(
            ui,
            active_glyphs,
            BindableAction::OskBackspace,
            "Delete",
            13.0,
            theme::TEXT_SECONDARY,
        );
        glyphs::prompt_pair(
            ui,
            active_glyphs,
            BindableAction::OskSpace,
            "Space",
            13.0,
            theme::TEXT_SECONDARY,
        );
        glyphs::button_or_key_prompt_pair(
            ui,
            active_glyphs,
            ControllerButton::LeftTrigger,
            "Shift",
            "Shift",
            13.0,
            theme::TEXT_SECONDARY,
        );
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            glyphs::button_badge(
                ui,
                active_glyphs.active_style(),
                ControllerButton::LeftBumper,
                18.0,
            );
            glyphs::button_badge(
                ui,
                active_glyphs.active_style(),
                ControllerButton::RightBumper,
                18.0,
            );
            ui.label(
                RichText::new("Cursor")
                    .size(13.0)
                    .color(theme::TEXT_SECONDARY),
            );
        });
        glyphs::prompt_pair(
            ui,
            active_glyphs,
            BindableAction::OskNextLayer,
            "Symbols",
            13.0,
            theme::TEXT_SECONDARY,
        );
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            glyphs::button_badge(
                ui,
                active_glyphs.active_style(),
                ControllerButton::RightTrigger,
                18.0,
            );
            glyphs::button_badge(
                ui,
                active_glyphs.active_style(),
                ControllerButton::Start,
                18.0,
            );
            ui.label(
                RichText::new("Done")
                    .size(13.0)
                    .color(theme::TEXT_SECONDARY),
            );
        });
        if is_masked {
            glyphs::button_or_key_prompt_pair(
                ui,
                active_glyphs,
                ControllerButton::RightThumb,
                "F1",
                "Show/Hide",
                13.0,
                theme::TEXT_SECONDARY,
            );
        }
        glyphs::prompt_pair(
            ui,
            active_glyphs,
            BindableAction::Back,
            "Cancel",
            13.0,
            theme::TEXT_SECONDARY,
        );
    });
}

#[expect(
    clippy::too_many_arguments,
    reason = "OSK header renders title, layer badge, char counter, and reveal toggle without allocating a wrapper struct"
)]
fn draw_osk_header(
    ui: &mut egui::Ui,
    title: &str,
    layer_badge: &str,
    char_len: usize,
    max_len: usize,
    is_masked: bool,
    is_revealed: bool,
    reveal_glyph: &str,
) -> bool {
    let mut toggle_reveal_clicked = false;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .strong()
                .size(18.0)
                .color(theme::TEXT_PRIMARY),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("Layer: {layer_badge}"))
                    .strong()
                    .size(14.5)
                    .color(theme::ACCENT_FOCUS),
            );

            ui.add_space(12.0);
            ui.label(
                RichText::new(format!("{char_len}/{max_len}"))
                    .size(13.5)
                    .color(theme::TEXT_SECONDARY),
            );

            if is_masked {
                ui.add_space(12.0);
                let reveal_text = if is_revealed {
                    format!("Hide ({reveal_glyph})")
                } else {
                    format!("Show ({reveal_glyph})")
                };
                let reveal_btn = egui::Button::new(
                    RichText::new(reveal_text)
                        .strong()
                        .size(13.5)
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(theme::BG_CARD)
                .stroke(Stroke::new(1.0, theme::ACCENT_FOCUS))
                .corner_radius(CornerRadius::same(5));
                if ui.add(reveal_btn).clicked() {
                    toggle_reveal_clicked = true;
                }
            }
        });
    });
    toggle_reveal_clicked
}

fn draw_osk_preview(ui: &mut egui::Ui, preview: &str) {
    egui::Frame::new()
        .fill(theme::BG_BASE)
        .stroke(Stroke::new(1.5, theme::ACCENT_FOCUS))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::horizontal()
                .stick_to_right(true)
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(preview)
                                .monospace()
                                .size(22.0)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .extend(),
                    );
                });
        });
}

#[expect(
    clippy::too_many_arguments,
    reason = "OSK key row renders one slice of keys with uniform responsive sizing"
)]
fn draw_key_row(
    ui: &mut egui::Ui,
    row: &[OskKey],
    row_idx: usize,
    focused_coords: (usize, usize),
    keyboard_width: f32,
    key_height: f32,
    layer: OskLayer,
    can_undo_clear: bool,
) -> Option<OskKey> {
    let spacing = 6.0;
    #[expect(clippy::cast_precision_loss, reason = "OSK row length is at most 10")]
    let count_f32 = row.len() as f32;
    let key_width = ((keyboard_width - spacing * (count_f32 - 1.0)) / count_f32).max(26.0);
    let mut clicked = None;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        for (col_idx, &key) in row.iter().enumerate() {
            let is_focused = focused_coords == (row_idx, col_idx);
            let is_active_modifier = matches!(
                (key, layer),
                (OskKey::Shift, OskLayer::Upper) | (OskKey::Symbols, OskLayer::Symbols)
            );
            let (fill, fg, stroke) = key_colors(key, is_focused, is_active_modifier);

            let mut char_buf = [0_u8; 4];
            let label = if key == OskKey::Clear && can_undo_clear {
                "UNDO"
            } else {
                key.label_into(&mut char_buf)
            };
            let font_size = match key {
                OskKey::Token(t) if t.len() > 6 => theme::FONT_CAPTION,
                OskKey::Token(_) => 14.0,
                OskKey::Char(_) => 19.0,
                _ => 15.5,
            };

            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(key_width, key_height), egui::Sense::click());
            let painter = ui.painter();
            let rounding = CornerRadius::same(theme::RADIUS_MD);
            painter.rect_filled(rect, rounding, fill);
            painter.rect_stroke(rect, rounding, stroke, egui::StrokeKind::Inside);
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(font_size),
                fg,
            );

            if response.clicked() {
                clicked = Some(key);
            }
        }
    });

    clicked
}

fn key_colors(key: OskKey, focused: bool, active_modifier: bool) -> (Color32, Color32, Stroke) {
    if focused {
        return (
            theme::ACCENT_FOCUS,
            theme::TEXT_ON_ACCENT,
            Stroke::new(theme::STROKE_FOCUS, theme::TEXT_PRIMARY),
        );
    }
    if active_modifier {
        return (
            theme::BG_CARD_FOCUSED,
            theme::ACCENT_FOCUS,
            Stroke::new(theme::STROKE_MEDIUM, theme::ACCENT_FOCUS),
        );
    }
    match key {
        OskKey::Done => (
            theme::BG_SUCCESS_SUBTLE,
            theme::ACCENT_SUCCESS,
            Stroke::new(theme::STROKE_THIN, theme::ACCENT_SUCCESS),
        ),
        OskKey::Clear | OskKey::Cancel => (
            theme::BG_DANGER_SUBTLE,
            theme::ACCENT_DANGER,
            Stroke::new(theme::STROKE_THIN, theme::BORDER_DANGER),
        ),
        _ => (
            theme::BG_CARD,
            theme::TEXT_PRIMARY,
            Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE),
        ),
    }
}
