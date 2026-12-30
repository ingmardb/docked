//! Controller-navigable dropdown picker modal for Display Output, Resolution, and Refresh Rate.

use eframe::egui::{self, Align, Align2, Color32, CornerRadius, Margin, RichText, Sense, Stroke};

use crate::config::BindableAction;
use crate::state::{AppState, DropdownKind};
use crate::ui::controls::{badge_pill, modal_frame, modal_scrim, scroll_with_lead_in};
use crate::ui::{UiStringCache, glyphs, theme};

const CONTEXT_POPOVER_WIDTH: f32 = 300.0;
const CONTEXT_POPOVER_GAP: f32 = 10.0;
const CONTEXT_CARET_HALF_W: f32 = 7.0;
const CONTEXT_CARET_H: f32 = 7.0;

/// Renders the dropdown picker modal when [`AppState::dropdown_modal`] is active.
///
/// Top-bar gamepad quick actions (`DropdownKind::GamepadActions`) render as a contextual popover
/// centered directly underneath the clicked gamepad chip; all other pickers render centered.
#[expect(
    clippy::too_many_lines,
    reason = "renders dimmed/contextual backdrop, anchored or centered card, scrollable options, and glyph footer in one pass"
)]
pub(crate) fn show(ui: &mut egui::Ui, state: &mut AppState, ui_cache: &mut UiStringCache) {
    let Some(modal) = state.dropdown_modal.as_ref() else {
        ui_cache.last_scrolled_dropdown = None;
        return;
    };

    let selected_index = modal.selected_index;
    let should_scroll = ui_cache.last_scrolled_dropdown != Some(selected_index);
    ui_cache.last_scrolled_dropdown = Some(selected_index);

    let active_glyphs = state.glyphs();
    let perf_mode = state.config.performance_mode;
    let confirm_pulse = if perf_mode {
        0.0
    } else {
        ui_cache.confirm_pulse
    };
    let screen_rect = ui.ctx().content_rect();

    let contextual_anchor = if modal.kind == DropdownKind::GamepadActions {
        state.topbar_gamepad_target.as_ref().and_then(|target| {
            ui_cache
                .topbar_gamepad_rects
                .iter()
                .find(|(key, _)| key == &target.profile_key)
                .map(|(_, rect)| *rect)
        })
    } else {
        None
    };

    let backdrop_clicked = if contextual_anchor.is_some() {
        let mut clicked = false;
        egui::Area::new(egui::Id::unique("dropdown_popover_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen_rect.min)
            .show(ui.ctx(), |ui| {
                let (rect, response) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(72));
                clicked = response.clicked();
            });
        clicked
    } else {
        modal_scrim(ui.ctx(), "dropdown_modal_backdrop", screen_rect)
    };

    let mut chosen_index: Option<usize> = None;

    if let Some(anchor) = contextual_anchor {
        let popover_w = CONTEXT_POPOVER_WIDTH.min((screen_rect.width() - 24.0).max(220.0));
        // Frame adds 24px horizontal inner margin on each side; clamp outer box within screen.
        let outer_w = popover_w + 32.0;
        let clamped_x = (anchor.center().x - outer_w * 0.5).clamp(
            screen_rect.min.x + 12.0,
            (screen_rect.max.x - outer_w - 12.0).max(screen_rect.min.x + 12.0),
        );
        let popover_y = (anchor.max.y + CONTEXT_POPOVER_GAP)
            .min((screen_rect.max.y - 160.0).max(screen_rect.min.y + 12.0));
        let caret_tip_x = anchor
            .center()
            .x
            .clamp(clamped_x + 20.0, clamped_x + outer_w - 20.0);

        let area_resp = egui::Area::new(egui::Id::unique("dropdown_popover_card"))
            .order(egui::Order::Tooltip)
            .fixed_pos(egui::pos2(clamped_x, popover_y))
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(theme::BG_OVERLAY)
                    .stroke(Stroke::new(theme::STROKE_FOCUS, theme::ACCENT_FOCUS))
                    .corner_radius(CornerRadius::same(theme::RADIUS_TILE))
                    .inner_margin(Margin::symmetric(16, 14))
                    .show(ui, |ui| {
                        ui.set_width(popover_w);
                        ui.add(
                            egui::Label::new(
                                RichText::new(&modal.title)
                                    .strong()
                                    .size(theme::FONT_BODY)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .truncate(),
                        );
                        ui.add_space(10.0);

                        for (idx, opt) in modal.options.iter().enumerate() {
                            let focused = idx == selected_index;
                            let fill = if focused {
                                theme::BG_CARD_FOCUSED
                            } else {
                                theme::BG_CARD
                            };
                            let stroke = if focused {
                                Stroke::new(
                                    theme::STROKE_FOCUS,
                                    theme::focus_ring_color(confirm_pulse),
                                )
                            } else {
                                Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE)
                            };
                            let resp = crate::ui::controls::show_constant_frame(
                                ui,
                                fill,
                                stroke,
                                CornerRadius::same(theme::RADIUS_CARD),
                                Margin::symmetric(12, 9),
                                |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.vertical(|ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&opt.label)
                                                    .strong()
                                                    .size(theme::FONT_BODY)
                                                    .color(theme::TEXT_PRIMARY),
                                            )
                                            .truncate(),
                                        );
                                        if let Some(sub) = &opt.subtitle {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(sub)
                                                        .size(theme::FONT_CAPTION)
                                                        .color(theme::TEXT_SECONDARY),
                                                )
                                                .truncate(),
                                            );
                                        }
                                    });
                                },
                            )
                            .response;

                            if resp.interact(Sense::click()).clicked() {
                                chosen_index = Some(idx);
                            }
                            if idx + 1 < modal.options.len() {
                                ui.add_space(6.0);
                            }
                        }

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 14.0;
                            glyphs::prompt_pair(
                                ui,
                                active_glyphs,
                                BindableAction::Confirm,
                                "Select",
                                theme::FONT_CAPTION,
                                theme::TEXT_SECONDARY,
                            );
                            glyphs::prompt_pair(
                                ui,
                                active_glyphs,
                                BindableAction::Back,
                                "Close",
                                theme::FONT_CAPTION,
                                theme::TEXT_SECONDARY,
                            );
                        });
                    });
            });

        // Paint upward caret pointing directly at the anchored controller chip.
        let card_top = area_resp.response.rect.min.y;
        let tip = egui::pos2(caret_tip_x, card_top - CONTEXT_CARET_H);
        let left = egui::pos2(caret_tip_x - CONTEXT_CARET_HALF_W, card_top + 1.0);
        let right = egui::pos2(caret_tip_x + CONTEXT_CARET_HALF_W, card_top + 1.0);
        let painter = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::unique("dropdown_popover_caret"),
        ));
        painter.add(egui::Shape::convex_polygon(
            vec![tip, right, left],
            theme::BG_OVERLAY,
            Stroke::NONE,
        ));
        painter.line_segment(
            [left, tip],
            Stroke::new(theme::STROKE_FOCUS, theme::ACCENT_FOCUS),
        );
        painter.line_segment(
            [tip, right],
            Stroke::new(theme::STROKE_FOCUS, theme::ACCENT_FOCUS),
        );
    } else {
        let modal_w = theme::responsive_modal_width(screen_rect.width(), theme::MODAL_MAX_WIDTH);
        let max_list_h = (screen_rect.height() - 220.0).clamp(160.0, 420.0);

        egui::Area::new(egui::Id::unique("dropdown_modal_card"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ui.ctx(), |ui| {
                modal_frame(theme::ACCENT_FOCUS).show(ui, |ui| {
                    ui.set_width(modal_w);
                    ui.label(
                        RichText::new(&modal.title)
                            .strong()
                            .size(theme::FONT_TILE_TITLE)
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.add_space(12.0);

                    let has_subtitles = modal.options.iter().any(|o| o.subtitle.is_some());
                    let row_stride = if has_subtitles { 62.0 } else { 48.0 };
                    let total_rows = modal.options.len();

                    egui::ScrollArea::vertical()
                        .id_salt("dropdown_modal_scroll")
                        .max_height(max_list_h)
                        .auto_shrink([false, true])
                        .show_rows(ui, row_stride, total_rows, |ui, row_range| {
                            if ui_cache.right_stick_scroll_delta.abs() > 0.01 {
                                ui.scroll_with_delta(egui::vec2(
                                    0.0,
                                    ui_cache.right_stick_scroll_delta,
                                ));
                            }

                            if should_scroll && !row_range.contains(&selected_index) {
                                #[expect(
                                    clippy::cast_precision_loss,
                                    reason = "option list index fits cleanly in f32"
                                )]
                                let rel_y =
                                    (selected_index as f32 - row_range.start as f32) * row_stride;
                                let origin = ui.cursor().min;
                                let target = egui::Rect::from_min_size(
                                    egui::pos2(origin.x, origin.y + rel_y),
                                    egui::vec2(modal_w - 14.0, row_stride),
                                );
                                scroll_with_lead_in(ui, target, selected_index == 0);
                            }

                            ui.vertical(|ui| {
                                ui.set_width((modal_w - 14.0).max(240.0));
                                ui.spacing_mut().item_spacing.y = 0.0;
                                for idx in row_range {
                                    let Some(opt) = modal.options.get(idx) else {
                                        continue;
                                    };
                                    let focused = idx == selected_index;
                                    let fill = if focused {
                                        theme::BG_CARD_FOCUSED
                                    } else {
                                        theme::BG_CARD
                                    };
                                    let stroke = if focused {
                                        Stroke::new(
                                            theme::STROKE_FOCUS,
                                            theme::focus_ring_color(confirm_pulse),
                                        )
                                    } else {
                                        Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE)
                                    };
                                    let resp = crate::ui::controls::show_constant_frame(
                                        ui,
                                        fill,
                                        stroke,
                                        CornerRadius::same(theme::RADIUS_CARD),
                                        Margin::symmetric(14, 10),
                                        |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.horizontal(|ui| {
                                                ui.vertical(|ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&opt.label)
                                                                .strong()
                                                                .size(16.0)
                                                                .color(theme::TEXT_PRIMARY),
                                                        )
                                                        .truncate(),
                                                    );
                                                    if let Some(sub) = &opt.subtitle {
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(sub)
                                                                    .size(theme::FONT_CAPTION)
                                                                    .color(theme::TEXT_SECONDARY),
                                                            )
                                                            .truncate(),
                                                        );
                                                    }
                                                });
                                                if opt.active {
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(Align::Center),
                                                        |ui| {
                                                            badge_pill(
                                                                ui,
                                                                "ACTIVE",
                                                                theme::ACCENT_SUCCESS,
                                                                true,
                                                            );
                                                        },
                                                    );
                                                }
                                            });
                                        },
                                    )
                                    .response;

                                    if focused && should_scroll {
                                        scroll_with_lead_in(ui, resp.rect, idx == 0);
                                    }
                                    if resp.interact(Sense::click()).clicked() {
                                        chosen_index = Some(idx);
                                    }
                                    ui.add_space(6.0);
                                }
                            });
                        });

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 18.0;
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
    }

    if let Some(idx) = chosen_index {
        state.select_dropdown_option(idx);
    } else if backdrop_clicked {
        state.close_dropdown_modal();
    }
}
