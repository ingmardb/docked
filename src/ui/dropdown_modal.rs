//! Controller-navigable dropdown picker modal for Display Output, Resolution, and Refresh Rate.

use eframe::egui::{self, Align, Align2, CornerRadius, Margin, RichText, Sense, Stroke};

use crate::config::BindableAction;
use crate::state::AppState;
use crate::ui::controls::{badge_pill, modal_frame, modal_scrim, scroll_with_lead_in};
use crate::ui::{UiStringCache, glyphs, theme};

/// Renders the centered dropdown picker modal when [`AppState::dropdown_modal`] is active.
#[expect(
    clippy::too_many_lines,
    reason = "renders dimmed backdrop, centered modal frame, scrollable options, and glyph footer in one pass"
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
    let modal_w = theme::responsive_modal_width(screen_rect.width(), theme::MODAL_MAX_WIDTH);
    let max_list_h = (screen_rect.height() - 220.0).clamp(160.0, 420.0);

    let backdrop_clicked = modal_scrim(ui.ctx(), "dropdown_modal_backdrop", screen_rect);
    let mut chosen_index: Option<usize> = None;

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

    if let Some(idx) = chosen_index {
        state.select_dropdown_option(idx);
    } else if backdrop_clicked {
        state.close_dropdown_modal();
    }
}
