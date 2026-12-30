//! Unified 10-foot console settings row widgets (pill toggle switches, sliders, steppers,
//! action/status rows, section headers, and info cards).

use eframe::egui::{
    self, Align, Color32, CornerRadius, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    Vec2,
};

use crate::ui::theme;

/// Semantic visual tone for settings/overlay rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowTone {
    /// Standard neutral row.
    Normal,
    /// Destructive action (subtle danger styling).
    Danger,
    /// Armed two-step confirmation waiting for a second press.
    ConfirmArmed,
}

/// Geometric vector icon drawn inside [`empty_state_card`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmptyIcon {
    /// Wireless signal arcs for Wi-Fi empty/scanning states.
    Wifi,
    /// Bluetooth rune/diamond for Bluetooth empty/scanning states.
    Bluetooth,
    /// Minimal controller silhouette for no-gamepad states.
    Gamepad,
    /// Package/cube icon for empty Addons list.
    Addon,
    /// Display/monitor icon for unpaired or empty streaming host states.
    Host,
}

/// Shared focus, animation, and scroll-on-change context for row lists.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RowCtx {
    /// Currently focused row index (`None` when focus is on the category rail).
    pub(crate) focused_index: Option<usize>,
    /// Whether the focused row should scroll into view this frame.
    pub(crate) scroll_focused: bool,
    /// Whether animations are disabled (Performance Mode).
    pub(crate) performance_mode: bool,
    /// Transient confirm/press feedback strength (`0.0..=1.0`, always `0.0` in Performance Mode).
    pub(crate) confirm_pulse: f32,
}

impl RowCtx {
    #[must_use]
    pub(crate) const fn is_focused(self, idx: usize) -> bool {
        matches!(self.focused_index, Some(cur) if cur == idx)
    }
}

/// Scrolls a focused item into view using minimum-distance scrolling with comfortable vertical
/// lead-in padding so moving down never jumps upward and already-visible items stay still.
pub(crate) fn scroll_with_lead_in(ui: &egui::Ui, rect: Rect, is_first: bool) {
    if is_first {
        let padded = Rect::from_min_max(
            Pos2::new(rect.min.x, rect.min.y - 120.0),
            Pos2::new(rect.max.x, rect.max.y + theme::SCROLL_LEAD_IN),
        );
        ui.scroll_to_rect(padded, Some(Align::Min));
    } else {
        let padded = rect.expand2(Vec2::new(0.0, theme::SCROLL_LEAD_IN));
        ui.scroll_to_rect(padded, None);
    }
}

/// Renders a unified status badge pill (`ONLINE`, `UNPAIRED`, `GAMEPAD`, `CONNECTED`, `ACTIVE`).
pub(crate) fn badge_pill(ui: &mut egui::Ui, label: &str, color: Color32, compact: bool) {
    let (radius, margin, font_size) = if compact {
        (theme::RADIUS_XS, Margin::symmetric(7, 2), theme::FONT_MICRO)
    } else {
        (
            theme::RADIUS_SM,
            Margin::symmetric(9, 4),
            theme::FONT_CAPTION,
        )
    };
    egui::Frame::new()
        .fill(theme::BG_BASE)
        .corner_radius(CornerRadius::same(radius))
        .stroke(Stroke::new(theme::STROKE_THIN, color))
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.label(RichText::new(label).strong().size(font_size).color(color));
        });
}

/// Renders the unified full-screen modal dimming scrim and returns `true` if clicked.
pub(crate) fn modal_scrim(ctx: &egui::Context, id_salt: &str, screen_rect: Rect) -> bool {
    let mut clicked = false;
    egui::Area::new(egui::Id::unique(id_salt))
        .order(egui::Order::Tooltip)
        .fixed_pos(screen_rect.min)
        .show(ctx, |ui| {
            let (rect, response) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, theme::BG_SCRIM);
            if response.clicked() {
                clicked = true;
            }
        });
    clicked
}

/// Returns the standardized centered modal card frame with consistent border and inner padding.
pub(crate) fn modal_frame(accent_color: Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(theme::BG_OVERLAY)
        .stroke(Stroke::new(theme::STROKE_FOCUS, accent_color))
        .corner_radius(CornerRadius::same(theme::RADIUS_MODAL))
        .inner_margin(theme::MODAL_MARGIN)
}

/// Renders a container with fixed outer bounds and a crisp `StrokeKind::Inside` border so
/// changing stroke width on focus never shifts or resizes the widget.
pub(crate) fn show_constant_frame<R>(
    ui: &mut egui::Ui,
    fill: Color32,
    stroke: Stroke,
    corner_radius: CornerRadius,
    inner_margin: Margin,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let inner = egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .inner_margin(inner_margin)
        .show(ui, add_contents);
    ui.painter().set(
        bg_idx,
        egui::Shape::Rect(egui::epaint::RectShape::new(
            inner.response.rect,
            corner_radius,
            fill,
            stroke,
            StrokeKind::Inside,
        )),
    );
    inner
}

/// Renders a standardized 10-foot modal action button with unmistakable focus highlighting
/// and constant outer size regardless of stroke width.
pub(crate) fn modal_button(
    ui: &mut egui::Ui,
    label: &str,
    width: f32,
    focused: bool,
    danger: bool,
) -> bool {
    let (fill, fg, stroke) = match (focused, danger) {
        (true, true) => (
            theme::ACCENT_DANGER,
            theme::TEXT_ON_ACCENT,
            Stroke::new(theme::STROKE_FOCUS, theme::TEXT_PRIMARY),
        ),
        (true, false) => (
            theme::ACCENT_FOCUS,
            theme::TEXT_ON_ACCENT,
            Stroke::new(theme::STROKE_FOCUS, theme::TEXT_PRIMARY),
        ),
        (false, true) => (
            theme::BG_DANGER_SUBTLE,
            theme::ACCENT_DANGER,
            Stroke::new(theme::STROKE_MEDIUM, theme::ACCENT_DANGER),
        ),
        (false, false) => (
            theme::BG_CARD,
            theme::TEXT_PRIMARY,
            Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE),
        ),
    };

    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, theme::MODAL_BUTTON_HEIGHT), Sense::click());
    let painter = ui.painter();
    let rounding = CornerRadius::same(theme::RADIUS_CARD);
    painter.rect_filled(rect, rounding, fill);
    painter.rect_stroke(rect, rounding, stroke, StrokeKind::Inside);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(16.0),
        fg,
    );
    response.clicked()
}

/// Renders a clean console empty/loading state card with a lightweight geometric vector icon.
pub(crate) fn empty_state_card(
    ui: &mut egui::Ui,
    icon: EmptyIcon,
    title: &str,
    subtitle: &str,
    accent: Color32,
) {
    egui::Frame::new()
        .fill(theme::BG_OVERLAY)
        .stroke(Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                draw_empty_icon(ui, icon, 32.0, accent);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(title)
                            .strong()
                            .size(theme::FONT_BODY)
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.add_space(2.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(subtitle)
                                .size(theme::FONT_CAPTION)
                                .color(theme::TEXT_SECONDARY),
                        )
                        .wrap(),
                    );
                });
            });
        });
}

fn draw_empty_icon(ui: &mut egui::Ui, icon: EmptyIcon, size: f32, accent: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter();
    let rounding = CornerRadius::same(theme::RADIUS_CARD);
    painter.rect_filled(rect, rounding, theme::BG_CARD);
    painter.rect_stroke(
        rect,
        rounding,
        Stroke::new(theme::STROKE_THIN, theme::with_alpha(accent, 0.55)),
        StrokeKind::Inside,
    );

    let c = rect.center();
    let stroke = Stroke::new(1.6, accent);
    match icon {
        EmptyIcon::Wifi => {
            painter.circle_filled(Pos2::new(c.x, c.y + 6.0), 2.2, accent);
            painter.line_segment(
                [
                    Pos2::new(c.x - 5.0, c.y + 1.0),
                    Pos2::new(c.x + 5.0, c.y + 1.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - 8.5, c.y - 4.0),
                    Pos2::new(c.x + 8.5, c.y - 4.0),
                ],
                stroke,
            );
        }
        EmptyIcon::Bluetooth => {
            let pts = vec![
                Pos2::new(c.x - 4.0, c.y - 5.0),
                Pos2::new(c.x + 4.5, c.y + 3.5),
                Pos2::new(c.x, c.y + 8.0),
                Pos2::new(c.x, c.y - 8.0),
                Pos2::new(c.x + 4.5, c.y - 3.5),
                Pos2::new(c.x - 4.0, c.y + 5.0),
            ];
            painter.add(egui::Shape::line(pts, stroke));
        }
        EmptyIcon::Gamepad => {
            let body = Rect::from_center_size(c, Vec2::new(18.0, 11.0));
            painter.rect_stroke(body, CornerRadius::same(4), stroke, StrokeKind::Middle);
            painter.circle_filled(Pos2::new(c.x - 4.5, c.y), 1.6, accent);
            painter.circle_filled(Pos2::new(c.x + 4.5, c.y), 1.6, accent);
        }
        EmptyIcon::Addon => {
            let box_rect = Rect::from_center_size(c, Vec2::splat(14.0));
            painter.rect_stroke(box_rect, CornerRadius::same(2), stroke, StrokeKind::Middle);
            painter.line_segment(
                [Pos2::new(c.x - 4.0, c.y), Pos2::new(c.x + 4.0, c.y)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(c.x, c.y - 4.0), Pos2::new(c.x, c.y + 4.0)],
                stroke,
            );
        }
        EmptyIcon::Host => {
            let monitor = Rect::from_center_size(Pos2::new(c.x, c.y - 1.5), Vec2::new(17.0, 12.0));
            painter.rect_stroke(monitor, CornerRadius::same(2), stroke, StrokeKind::Middle);
            painter.line_segment(
                [
                    Pos2::new(c.x - 5.0, c.y + 7.5),
                    Pos2::new(c.x + 5.0, c.y + 7.5),
                ],
                stroke,
            );
        }
    }
}

/// Renders a non-focusable uppercase section header inside a settings pane.
pub(crate) fn section_header(ui: &mut egui::Ui, label: &str) {
    ui.add_space(6.0);
    ui.label(
        RichText::new(label)
            .strong()
            .size(theme::FONT_CAPTION)
            .color(theme::ACCENT_FOCUS),
    );
    ui.add_space(6.0);
}

/// Renders a non-focusable informational banner card (e.g. network summary or About info)
/// with uniform single-line key/value rows so heights remain stable across dynamic values.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "kept alongside focusable_info_card for non-interactive previews and unit tests"
    )
)]
pub(crate) fn info_card(ui: &mut egui::Ui, title: &str, lines: &[(&str, &str)]) {
    draw_info_card_body(
        ui,
        title,
        lines,
        theme::BG_CARD,
        Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE),
        false,
        theme::ACCENT_FOCUS,
    );
}

/// Renders a selectable (focusable, constant-size) informational card with an optional
/// right-aligned summary value and a lightweight 2-rectangle horizontal usage bar (`0.0..=100.0`).
#[expect(
    clippy::too_many_lines,
    reason = "renders focusable card header, 2-rect usage meter, and key-value rows in one frame"
)]
pub(crate) fn focusable_meter_card(
    ui: &mut egui::Ui,
    ctx: RowCtx,
    idx: usize,
    title: &str,
    percent: Option<f32>,
    badge_text: Option<&str>,
    lines: &[(&str, &str)],
) -> bool {
    let focused = ctx.is_focused(idx);
    let pulse = if ctx.performance_mode {
        0.0
    } else {
        ctx.confirm_pulse
    };
    let (fill, stroke, _, bar_color) = row_colors(focused, RowTone::Normal, pulse);
    let meter_accent = percent.map_or(theme::ACCENT_FOCUS, |pct| {
        if pct >= 90.0 {
            theme::ACCENT_DANGER
        } else if pct >= 75.0 {
            theme::ACCENT_WARNING
        } else {
            theme::ACCENT_FOCUS
        }
    });

    let response = show_constant_frame(
        ui,
        fill,
        stroke,
        CornerRadius::same(theme::RADIUS_CARD),
        Margin {
            left: 16,
            right: 16,
            top: 12,
            bottom: 12,
        },
        |ui| {
            ui.set_width(ui.available_width());
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 22.0),
                egui::Layout::left_to_right(Align::Center),
                |ui| {
                    ui.label(
                        RichText::new(title)
                            .strong()
                            .size(15.5)
                            .color(theme::TEXT_PRIMARY),
                    );
                    if let Some(badge) = badge_text {
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            badge_pill(ui, badge, meter_accent, true);
                        });
                    }
                },
            );

            if let Some(pct) = percent {
                ui.add_space(6.0);
                let frac = (pct / 100.0).clamp(0.0, 1.0);
                let bar_h = 7.0;
                let (bar_rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), bar_h), Sense::hover());
                let rounding = CornerRadius::same(3);
                ui.painter().rect_filled(bar_rect, rounding, theme::BG_BASE);
                let fill_w = (bar_rect.width() * frac).max(if frac > 0.0 { 4.0 } else { 0.0 });
                if fill_w > 0.0 {
                    let fill_rect = Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_h));
                    ui.painter().rect_filled(fill_rect, rounding, meter_accent);
                }
            }

            if !lines.is_empty() {
                ui.add_space(6.0);
                for &(key, val) in lines {
                    let row_h = 20.0;
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), row_h),
                        egui::Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.label(
                                RichText::new(key)
                                    .size(theme::FONT_SMALL)
                                    .color(theme::TEXT_SECONDARY),
                            );
                            ui.add_space(12.0);
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(val)
                                            .strong()
                                            .size(theme::FONT_SMALL)
                                            .color(theme::TEXT_PRIMARY),
                                    )
                                    .truncate(),
                                );
                            });
                        },
                    );
                }
            }
        },
    )
    .response;

    if focused {
        let accent_bar = Rect::from_min_max(
            Pos2::new(response.rect.min.x + 2.0, response.rect.min.y + 6.0),
            Pos2::new(response.rect.min.x + 6.0, response.rect.max.y - 6.0),
        );
        ui.painter()
            .rect_filled(accent_bar, CornerRadius::same(2), bar_color);
    }

    if focused && ctx.scroll_focused {
        scroll_with_lead_in(ui, response.rect, idx == 0);
    }
    response.interact(Sense::click()).clicked()
}

/// Renders a selectable (focusable, constant-size) informational card for natural controller
/// navigation even when pressing Confirm performs no action.
pub(crate) fn focusable_info_card(
    ui: &mut egui::Ui,
    ctx: RowCtx,
    idx: usize,
    title: &str,
    lines: &[(&str, &str)],
) -> bool {
    let focused = ctx.is_focused(idx);
    let pulse = if ctx.performance_mode {
        0.0
    } else {
        ctx.confirm_pulse
    };
    let (fill, stroke, _, bar_color) = row_colors(focused, RowTone::Normal, pulse);
    let response = draw_info_card_body(ui, title, lines, fill, stroke, focused, bar_color);
    if focused && ctx.scroll_focused {
        scroll_with_lead_in(ui, response.rect, idx == 0);
    }
    response.interact(Sense::click()).clicked()
}

fn draw_info_card_body(
    ui: &mut egui::Ui,
    title: &str,
    lines: &[(&str, &str)],
    fill: Color32,
    stroke: Stroke,
    focused: bool,
    bar_color: Color32,
) -> egui::Response {
    let response = show_constant_frame(
        ui,
        fill,
        stroke,
        CornerRadius::same(theme::RADIUS_CARD),
        Margin {
            left: 16,
            right: 16,
            top: 12,
            bottom: 12,
        },
        |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(title)
                    .strong()
                    .size(15.5)
                    .color(theme::TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            for &(key, val) in lines {
                let row_h = 20.0;
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), row_h),
                    egui::Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.label(
                            RichText::new(key)
                                .size(theme::FONT_SMALL)
                                .color(theme::TEXT_SECONDARY),
                        );
                        ui.add_space(12.0);
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(val)
                                        .strong()
                                        .size(theme::FONT_SMALL)
                                        .color(theme::TEXT_PRIMARY),
                                )
                                .truncate(),
                            );
                        });
                    },
                );
                ui.add_space(3.0);
            }
        },
    )
    .response;

    if focused {
        let bar_rect = Rect::from_min_max(
            Pos2::new(response.rect.min.x + 2.0, response.rect.min.y + 6.0),
            Pos2::new(response.rect.min.x + 6.0, response.rect.max.y - 6.0),
        );
        ui.painter()
            .rect_filled(bar_rect, CornerRadius::same(2), bar_color);
    }

    response
}

fn row_colors(
    focused: bool,
    tone: RowTone,
    confirm_pulse: f32,
) -> (Color32, Stroke, Color32, Color32) {
    match tone {
        RowTone::Normal => {
            let accent = if focused {
                theme::focus_ring_color(confirm_pulse)
            } else {
                theme::ACCENT_FOCUS
            };
            let fill = if focused {
                theme::BG_CARD_FOCUSED
            } else {
                theme::BG_CARD
            };
            let stroke = if focused {
                Stroke::new(theme::STROKE_FOCUS, accent)
            } else {
                Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE)
            };
            (fill, stroke, theme::TEXT_PRIMARY, accent)
        }
        RowTone::Danger => {
            let fill = if focused {
                theme::BG_DANGER_FOCUSED
            } else {
                theme::BG_DANGER_SUBTLE
            };
            let stroke = if focused {
                Stroke::new(theme::STROKE_FOCUS, theme::ACCENT_DANGER)
            } else {
                Stroke::new(theme::STROKE_THIN, theme::BORDER_DANGER)
            };
            (fill, stroke, theme::ACCENT_DANGER, theme::ACCENT_DANGER)
        }
        RowTone::ConfirmArmed => {
            let fill = theme::BG_DANGER_FOCUSED;
            let stroke = Stroke::new(theme::STROKE_FOCUS_STRONG, theme::ACCENT_WARNING);
            (fill, stroke, theme::ACCENT_WARNING, theme::ACCENT_WARNING)
        }
    }
}

fn show_row_frame(
    ui: &mut egui::Ui,
    ctx: RowCtx,
    idx: usize,
    tone: RowTone,
    add_contents: impl FnOnce(&mut egui::Ui, bool, Color32),
) -> bool {
    let focused = ctx.is_focused(idx);
    let pulse = if ctx.performance_mode {
        0.0
    } else {
        ctx.confirm_pulse
    };
    let (fill, stroke, title_color, bar_color) = row_colors(focused, tone, pulse);

    let response = show_constant_frame(
        ui,
        fill,
        stroke,
        CornerRadius::same(theme::RADIUS_CARD),
        Margin {
            left: 16,
            right: 14,
            top: 11,
            bottom: 11,
        },
        |ui| {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                add_contents(ui, focused, title_color);
            });
        },
    )
    .response;

    if focused {
        let bar_rect = Rect::from_min_max(
            Pos2::new(response.rect.min.x + 2.0, response.rect.min.y + 6.0),
            Pos2::new(response.rect.min.x + 6.0, response.rect.max.y - 6.0),
        );
        ui.painter()
            .rect_filled(bar_rect, CornerRadius::same(2), bar_color);
    }

    if focused && ctx.scroll_focused {
        scroll_with_lead_in(ui, response.rect, idx == 0);
    }

    response.interact(Sense::click()).clicked()
}

/// Renders a bounded two-column row (title + wrapped subtitle on the left, right-aligned
/// control vertically centered on the right) without ever stretching vertically to fill
/// the surrounding `ScrollArea`.
fn split_row(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    title_color: Color32,
    right_width: f32,
    add_right: impl FnOnce(&mut egui::Ui),
) {
    let total_w = ui.available_width();
    let gap = 14.0;
    let right_w = right_width.min((total_w * 0.45).max(56.0));
    let left_w = (total_w - right_w - gap).max(120.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let left_resp = ui.allocate_ui_with_layout(
            egui::vec2(left_w, 0.0),
            egui::Layout::top_down(Align::LEFT),
            |ui| {
                ui.set_width(left_w);
                ui.set_max_width(left_w);
                ui.add(
                    egui::Label::new(RichText::new(title).strong().size(16.5).color(title_color))
                        .truncate(),
                );
                ui.add_space(3.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(subtitle)
                            .size(13.5)
                            .color(theme::TEXT_SECONDARY),
                    )
                    .wrap(),
                );
            },
        );
        let row_h = left_resp.response.rect.height().max(28.0);
        ui.allocate_ui_with_layout(
            egui::vec2(right_w, row_h),
            egui::Layout::right_to_left(Align::Center),
            |ui| {
                add_right(ui);
            },
        );
    });
}

/// Renders a standard clickable/focusable action row with title and subtitle.
pub(crate) fn action_row(
    ui: &mut egui::Ui,
    ctx: RowCtx,
    idx: usize,
    title: &str,
    subtitle: &str,
    tone: RowTone,
) -> bool {
    show_row_frame(ui, ctx, idx, tone, |ui, _focused, title_color| {
        ui.add(
            egui::Label::new(RichText::new(title).strong().size(16.5).color(title_color))
                .truncate(),
        );
        ui.add_space(3.0);
        ui.add(
            egui::Label::new(
                RichText::new(subtitle)
                    .size(13.5)
                    .color(theme::TEXT_SECONDARY),
            )
            .wrap(),
        );
    })
}

/// Renders a boolean setting row with a rounded pill toggle switch and sliding circular knob.
pub(crate) fn toggle_row(
    ui: &mut egui::Ui,
    ctx: RowCtx,
    idx: usize,
    title: &str,
    subtitle: &str,
    is_on: bool,
) -> bool {
    show_row_frame(
        ui,
        ctx,
        idx,
        RowTone::Normal,
        |ui, _focused, title_color| {
            split_row(ui, title, subtitle, title_color, 56.0, |ui| {
                draw_toggle_switch(ui, title, is_on, ctx.performance_mode);
            });
        },
    )
}

fn draw_toggle_switch(ui: &mut egui::Ui, id_salt: &str, is_on: bool, performance_mode: bool) {
    let switch_size = egui::vec2(48.0, 26.0);
    let (rect, _) = ui.allocate_exact_size(switch_size, Sense::hover());
    let t = if performance_mode {
        if is_on { 1.0 } else { 0.0 }
    } else {
        let raw = ui
            .ctx()
            .animate_bool(ui.make_persistent_id(("toggle_switch", id_salt)), is_on);
        if is_on {
            theme::ease_out_cubic(raw)
        } else {
            1.0 - theme::ease_out_cubic(1.0 - raw)
        }
    };

    let painter = ui.painter();
    let radius = rect.height() * 0.5;
    let track_fill = if performance_mode {
        if is_on {
            theme::ACCENT_FOCUS
        } else {
            theme::BG_BASE
        }
    } else {
        theme::lerp_color(theme::BG_BASE, theme::ACCENT_FOCUS, t)
    };
    let track_stroke = if is_on {
        Stroke::new(theme::STROKE_MEDIUM, theme::ACCENT_FOCUS)
    } else {
        Stroke::new(theme::STROKE_MEDIUM, theme::BORDER_SUBTLE)
    };

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "switch track radius is a small positive constant (13.0)"
    )]
    let rounding = CornerRadius::same(radius as u8);
    painter.rect_filled(rect, rounding, track_fill);
    painter.rect_stroke(rect, rounding, track_stroke, egui::StrokeKind::Inside);

    let knob_radius = radius - 4.0;
    let min_x = rect.min.x + radius;
    let max_x = rect.max.x - radius;
    let knob_x = egui::lerp(min_x..=max_x, t);
    let knob_center = egui::pos2(knob_x, rect.center().y);
    let knob_color = if is_on {
        theme::TEXT_ON_ACCENT
    } else {
        theme::TEXT_SECONDARY
    };
    painter.circle_filled(knob_center, knob_radius, knob_color);
}

/// Renders a stepped selector row (`◀ Value ▶`).
pub(crate) fn stepper_row(
    ui: &mut egui::Ui,
    ctx: RowCtx,
    idx: usize,
    title: &str,
    subtitle: &str,
    value: &str,
) -> bool {
    show_row_frame(ui, ctx, idx, RowTone::Normal, |ui, focused, title_color| {
        let right_w = (ui.available_width() * 0.40).clamp(160.0, 280.0);
        let arrow_color = if focused {
            theme::ACCENT_FOCUS
        } else {
            theme::TEXT_SECONDARY
        };
        split_row(ui, title, subtitle, title_color, right_w, |ui| {
            egui::Frame::new()
                .fill(theme::BG_BASE)
                .corner_radius(CornerRadius::same(6))
                .stroke(Stroke::new(1.0, arrow_color))
                .inner_margin(Margin::symmetric(10, 5))
                .show(ui, |ui| {
                    // Parent layout is `right_to_left`, so `ui.horizontal` lays items out
                    // right-to-left: adding `▶`, `value`, `◀` renders `◀ value ▶`.
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(RichText::new("▶").size(12.0).color(arrow_color));
                        ui.add(
                            egui::Label::new(
                                RichText::new(value)
                                    .strong()
                                    .size(14.0)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .truncate(),
                        );
                        ui.label(RichText::new("◀").size(12.0).color(arrow_color));
                    });
                });
        });
    })
}

/// Renders a controller-friendly dropdown selector row (`Value ▾`).
pub(crate) fn dropdown_row(
    ui: &mut egui::Ui,
    ctx: RowCtx,
    idx: usize,
    title: &str,
    subtitle: &str,
    value: &str,
) -> bool {
    show_row_frame(ui, ctx, idx, RowTone::Normal, |ui, focused, title_color| {
        let right_w = (ui.available_width() * 0.40).clamp(150.0, 280.0);
        let chevron_color = if focused {
            theme::ACCENT_FOCUS
        } else {
            theme::TEXT_SECONDARY
        };
        split_row(ui, title, subtitle, title_color, right_w, |ui| {
            egui::Frame::new()
                .fill(theme::BG_BASE)
                .corner_radius(CornerRadius::same(6))
                .stroke(Stroke::new(1.0, chevron_color))
                .inner_margin(Margin::symmetric(12, 5))
                .show(ui, |ui| {
                    // Parent layout is `right_to_left`, so adding `▾` then `value` renders `value ▾`.
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(RichText::new("▾").size(13.0).color(chevron_color));
                        ui.add(
                            egui::Label::new(
                                RichText::new(value)
                                    .strong()
                                    .size(14.0)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .truncate(),
                        );
                    });
                });
        });
    })
}

/// Renders a compact, smaller secondary toggle button (e.g. `"Show Devices ▸"` under Bluetooth
/// or `"Show Networks ▸"` under Wi-Fi). Set `indent` to visually nest it directly under a parent
/// setting card.
pub(crate) fn compact_button_row(
    ui: &mut egui::Ui,
    ctx: RowCtx,
    idx: usize,
    label: &str,
    meta: Option<&str>,
    expanded: bool,
    indent: bool,
) -> bool {
    let focused = ctx.is_focused(idx);
    let fill = if focused {
        theme::BG_CARD_FOCUSED
    } else if expanded {
        theme::BG_CARD
    } else {
        theme::BG_OVERLAY
    };
    let stroke = if focused {
        Stroke::new(2.0, theme::ACCENT_FOCUS)
    } else if expanded {
        Stroke::new(1.2, theme::ACCENT_FOCUS.linear_multiply(0.55))
    } else {
        Stroke::new(1.0, theme::BORDER_SUBTLE)
    };
    let fg = if focused || expanded {
        theme::ACCENT_FOCUS
    } else {
        theme::TEXT_PRIMARY
    };

    let mut clicked = false;
    ui.horizontal(|ui| {
        if indent {
            ui.add_space(14.0);
        }
        let resp = show_constant_frame(
            ui,
            fill,
            stroke,
            CornerRadius::same(6),
            Margin::symmetric(12, 6),
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    ui.label(RichText::new(label).strong().size(13.5).color(fg));
                    if let Some(m) = meta {
                        ui.label(RichText::new(m).size(12.0).color(theme::TEXT_SECONDARY));
                    }
                });
            },
        )
        .response;

        if focused && ctx.scroll_focused {
            scroll_with_lead_in(ui, resp.rect, idx == 0);
        }
        if resp.interact(Sense::click()).clicked() {
            clicked = true;
        }
    });
    clicked
}

/// Renders an indented, visually connected dropdown drawer container directly below a parent
/// control (with a vertical accent guide rail on the left edge and darker inset background).
pub(crate) fn nested_dropdown_container(
    ui: &mut egui::Ui,
    indent_px: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let total_w = ui.available_width();
    let inner_w = (total_w - indent_px).max(160.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(indent_px);

        let frame_resp = egui::Frame::new()
            .fill(theme::BG_BASE)
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin {
                left: 12,
                right: 10,
                top: 8,
                bottom: 8,
            })
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    let content_w = (inner_w - 22.0).max(140.0);
                    ui.set_width(content_w);
                    ui.set_max_width(content_w);
                    add_contents(ui);
                });
            })
            .response;

        // Subtle left vertical guide rail connecting the dropdown drawer to its parent control.
        let rail = egui::Rect::from_min_max(
            egui::pos2(frame_resp.rect.min.x + 1.0, frame_resp.rect.min.y + 6.0),
            egui::pos2(frame_resp.rect.min.x + 3.5, frame_resp.rect.max.y - 6.0),
        );
        ui.painter().rect_filled(
            rail,
            CornerRadius::same(2),
            theme::ACCENT_FOCUS.linear_multiply(0.55),
        );
    });
}

/// Renders a noticeably smaller, compact child item row inside a [`nested_dropdown_container`]
/// (e.g. Bluetooth devices, Wi-Fi networks, audio output sinks, or assigned hotkeys).
pub(crate) fn sub_item_row(
    ui: &mut egui::Ui,
    ctx: RowCtx,
    idx: usize,
    title: &str,
    subtitle: &str,
    badge: Option<(&str, Color32)>,
    tone: RowTone,
) -> bool {
    let focused = ctx.is_focused(idx);
    let pulse = if ctx.performance_mode {
        0.0
    } else {
        ctx.confirm_pulse
    };
    let (base_fill, stroke, title_color, bar_color) = row_colors(focused, tone, pulse);
    let fill = if !focused && tone == RowTone::Normal {
        theme::BG_OVERLAY
    } else {
        base_fill
    };
    let sub_stroke = if focused {
        Stroke::new(1.75, stroke.color)
    } else {
        Stroke::new(theme::STROKE_THIN, stroke.color.linear_multiply(0.75))
    };

    let response = show_constant_frame(
        ui,
        fill,
        sub_stroke,
        CornerRadius::same(theme::RADIUS_MD),
        Margin {
            left: 12,
            right: 10,
            top: 6,
            bottom: 6,
        },
        |ui| {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                draw_sub_item_content(ui, title, subtitle, title_color, badge);
            });
        },
    )
    .response;

    if focused {
        let bar_rect = Rect::from_min_max(
            Pos2::new(response.rect.min.x + 2.0, response.rect.min.y + 4.0),
            Pos2::new(response.rect.min.x + 5.0, response.rect.max.y - 4.0),
        );
        ui.painter()
            .rect_filled(bar_rect, CornerRadius::same(2), bar_color);
    }

    if focused && ctx.scroll_focused {
        scroll_with_lead_in(ui, response.rect, false);
    }

    response.interact(Sense::click()).clicked()
}

fn draw_sub_item_content(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    title_color: Color32,
    badge: Option<(&str, Color32)>,
) {
    let Some((badge_text, badge_color)) = badge else {
        ui.add(
            egui::Label::new(RichText::new(title).strong().size(14.5).color(title_color))
                .truncate(),
        );
        ui.add_space(1.5);
        ui.add(
            egui::Label::new(
                RichText::new(subtitle)
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
            )
            .wrap(),
        );
        return;
    };

    let total_w = ui.available_width();
    let gap = 10.0;
    let right_w = 106.0_f32.min((total_w * 0.36).max(52.0));
    let left_w = (total_w - right_w - gap).max(100.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let left_resp = ui.allocate_ui_with_layout(
            egui::vec2(left_w, 0.0),
            egui::Layout::top_down(Align::LEFT),
            |ui| {
                ui.set_width(left_w);
                ui.set_max_width(left_w);
                ui.add(
                    egui::Label::new(RichText::new(title).strong().size(14.5).color(title_color))
                        .truncate(),
                );
                ui.add_space(1.5);
                ui.add(
                    egui::Label::new(
                        RichText::new(subtitle)
                            .size(12.0)
                            .color(theme::TEXT_SECONDARY),
                    )
                    .wrap(),
                );
            },
        );
        let row_h = left_resp.response.rect.height().max(22.0);
        ui.allocate_ui_with_layout(
            egui::vec2(right_w, row_h),
            egui::Layout::right_to_left(Align::Center),
            |ui| {
                badge_pill(ui, badge_text, badge_color, true);
            },
        );
    });
}

/// Renders a stepped color selector row (`● ◀ Label ▶`) with a live RGB swatch circle.
pub(crate) fn color_stepper_row(
    ui: &mut egui::Ui,
    ctx: RowCtx,
    idx: usize,
    title: &str,
    subtitle: &str,
    value: &str,
    rgb: [u8; 3],
) -> bool {
    show_row_frame(ui, ctx, idx, RowTone::Normal, |ui, focused, title_color| {
        let right_w = (ui.available_width() * 0.44).clamp(180.0, 300.0);
        let arrow_color = if focused {
            theme::ACCENT_FOCUS
        } else {
            theme::TEXT_SECONDARY
        };
        let swatch = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
        split_row(ui, title, subtitle, title_color, right_w, |ui| {
            egui::Frame::new()
                .fill(theme::BG_BASE)
                .corner_radius(CornerRadius::same(6))
                .stroke(Stroke::new(1.0, arrow_color))
                .inner_margin(Margin::symmetric(10, 5))
                .show(ui, |ui| {
                    // Parent layout is `right_to_left`, so items added first appear rightmost.
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 7.0;
                        ui.label(RichText::new("▶").size(12.0).color(arrow_color));
                        ui.add(
                            egui::Label::new(
                                RichText::new(value)
                                    .strong()
                                    .size(14.0)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .truncate(),
                        );
                        ui.label(RichText::new("◀").size(12.0).color(arrow_color));
                        draw_color_dot(ui, swatch, 12.0);
                    });
                });
        });
    })
}

/// Draws a small circular RGB color swatch dot with a subtle outline.
pub(crate) fn draw_color_dot(ui: &mut egui::Ui, color: Color32, diameter: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(diameter, diameter), Sense::hover());
    let radius = diameter * 0.5;
    ui.painter().circle_filled(rect.center(), radius, color);
    ui.painter().circle_stroke(
        rect.center(),
        radius,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 110)),
    );
}

/// Renders a horizontal progress slider row with right-aligned value label.
pub(crate) fn slider_row(
    ui: &mut egui::Ui,
    ctx: RowCtx,
    idx: usize,
    title: &str,
    value_label: &str,
    fraction: f32,
) -> bool {
    let clamped = fraction.clamp(0.0, 1.0);
    show_row_frame(ui, ctx, idx, RowTone::Normal, |ui, focused, title_color| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).strong().size(16.5).color(title_color));
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(value_label)
                        .strong()
                        .size(14.0)
                        .color(if focused {
                            theme::ACCENT_FOCUS
                        } else {
                            theme::TEXT_PRIMARY
                        }),
                );
            });
        });
        ui.add_space(8.0);
        let bar_height = 8.0;
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), bar_height), Sense::hover());
        let rounding = CornerRadius::same(4);
        ui.painter().rect_filled(rect, rounding, theme::BG_BASE);
        let fill_w = (rect.width() * clamped).max(if clamped > 0.0 { 6.0 } else { 0.0 });
        if fill_w > 0.0 {
            let fill_rect = egui::Rect::from_min_size(rect.min, egui::vec2(fill_w, bar_height));
            ui.painter()
                .rect_filled(fill_rect, rounding, theme::ACCENT_FOCUS);
        }
    })
}

/// Renders a row with an optional right-aligned status pill badge and optional RGB swatch dot.
#[expect(
    clippy::too_many_arguments,
    reason = "internal row widget helper mirroring status_row with an optional LED color swatch dot"
)]
pub(crate) fn status_row_with_swatch(
    ui: &mut egui::Ui,
    ctx: RowCtx,
    idx: usize,
    title: &str,
    subtitle: &str,
    badge: Option<(&str, Color32)>,
    swatch_rgb: Option<[u8; 3]>,
    tone: RowTone,
) -> bool {
    show_row_frame(ui, ctx, idx, tone, |ui, _focused, title_color| {
        if badge.is_some() || swatch_rgb.is_some() {
            let right_w = if swatch_rgb.is_some() && badge.is_some() {
                160.0
            } else {
                130.0
            };
            split_row(ui, title, subtitle, title_color, right_w, |ui| {
                if let Some((badge_text, badge_color)) = badge {
                    badge_pill(ui, badge_text, badge_color, false);
                }
                if let Some([r, g, b]) = swatch_rgb {
                    ui.add_space(4.0);
                    draw_color_dot(ui, Color32::from_rgb(r, g, b), 13.0);
                }
            });
        } else {
            ui.add(
                egui::Label::new(RichText::new(title).strong().size(16.5).color(title_color))
                    .truncate(),
            );
            ui.add_space(3.0);
            ui.add(
                egui::Label::new(
                    RichText::new(subtitle)
                        .size(13.5)
                        .color(theme::TEXT_SECONDARY),
                )
                .wrap(),
            );
        }
    })
}

/// Renders a row with an optional right-aligned status pill badge.
pub(crate) fn status_row(
    ui: &mut egui::Ui,
    ctx: RowCtx,
    idx: usize,
    title: &str,
    subtitle: &str,
    badge: Option<(&str, Color32)>,
    tone: RowTone,
) -> bool {
    status_row_with_swatch(ui, ctx, idx, title, subtitle, badge, None, tone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "renders all 5 row widgets in one headless egui frame to assert compact vertical layout"
    )]
    fn settings_rows_stay_compact_and_stack_vertically_in_scroll_area() {
        let egui_ctx = egui::Context::default();
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };

        let mut row_rects: Vec<egui::Rect> = Vec::new();
        let col_width = 760.0_f32;
        let row_ctx = RowCtx {
            focused_index: Some(0),
            scroll_focused: false,
            performance_mode: true,
            confirm_pulse: 0.0,
        };

        let mut out = egui_ctx.run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(col_width);
                            ui.set_max_width(col_width);

                            let r0 = ui.scope(|ui| {
                                let _ = action_row(
                                    ui,
                                    row_ctx,
                                    0,
                                    "+ Add Streaming PC",
                                    "Enter host IP address or hostname to pair with Moonlight",
                                    RowTone::Normal,
                                );
                            });
                            row_rects.push(r0.response.rect);
                            ui.add_space(8.0);

                            let r1 = ui.scope(|ui| {
                                let _ = status_row(
                                    ui,
                                    row_ctx,
                                    1,
                                    "192.0.2.10",
                                    "192.0.2.10",
                                    Some(("ONLINE", theme::ACCENT_SUCCESS)),
                                    RowTone::Normal,
                                );
                            });
                            row_rects.push(r1.response.rect);
                            ui.add_space(8.0);

                            let r2 = ui.scope(|ui| {
                                let _ = toggle_row(
                                    ui,
                                    row_ctx,
                                    2,
                                    "Performance Mode",
                                    "Disable UI transitions and minimize idle wakeups",
                                    true,
                                );
                            });
                            row_rects.push(r2.response.rect);
                            ui.add_space(8.0);

                            let r3 = ui.scope(|ui| {
                                let _ = stepper_row(
                                    ui,
                                    row_ctx,
                                    3,
                                    "Country / Region",
                                    "Timezone and Wi-Fi regulatory domain",
                                    "United Kingdom (GB)",
                                );
                            });
                            row_rects.push(r3.response.rect);
                            ui.add_space(8.0);

                            let r4 = ui.scope(|ui| {
                                let _ = slider_row(ui, row_ctx, 4, "Volume", "75%", 0.75);
                            });
                            row_rects.push(r4.response.rect);
                            ui.add_space(8.0);

                            let r5 = ui.scope(|ui| {
                                let _ = dropdown_row(
                                    ui,
                                    row_ctx,
                                    5,
                                    "Resolution",
                                    "HDMI-A-1 • Keeps closest matching refresh rate",
                                    "1920x1080",
                                );
                            });
                            row_rects.push(r5.response.rect);
                            ui.add_space(6.0);

                            let r6 = ui.scope(|ui| {
                                let _ = compact_button_row(
                                    ui,
                                    row_ctx,
                                    6,
                                    "Hide Devices ▾",
                                    Some("1 connected"),
                                    true,
                                    true,
                                );
                            });
                            row_rects.push(r6.response.rect);
                            ui.add_space(4.0);

                            let mut sub_rect = egui::Rect::NOTHING;
                            nested_dropdown_container(ui, 22.0, |ui| {
                                let sr = ui.scope(|ui| {
                                    let _ = sub_item_row(
                                        ui,
                                        row_ctx,
                                        7,
                                        "DualSense Wireless Controller",
                                        "Controller • 80% • Connected",
                                        Some(("CONNECTED", theme::ACCENT_SUCCESS)),
                                        RowTone::Normal,
                                    );
                                });
                                sub_rect = sr.response.rect;
                            });
                            row_rects.push(sub_rect);
                        });
                    });
            });
        });
        out.textures_delta.clear();

        assert_eq!(row_rects.len(), 8);
        for (i, rect) in row_rects.iter().take(6).enumerate() {
            assert!(
                rect.height() >= 36.0 && rect.height() <= 110.0,
                "row {i} stretched unexpectedly: height = {} (rect = {rect:?})",
                rect.height()
            );
            assert!(
                rect.width() <= col_width + 4.0,
                "row {i} overflowed column width: width = {} > {col_width}",
                rect.width()
            );
        }
        // Compact button and nested sub-item should be noticeably smaller and indented.
        assert!(
            row_rects[6].height() < row_rects[0].height(),
            "compact_button_row should be shorter than top-level action_row"
        );
        assert!(
            row_rects[7].height() < row_rects[1].height(),
            "sub_item_row ({}) should be shorter than top-level status_row ({})",
            row_rects[7].height(),
            row_rects[1].height()
        );
        assert!(
            row_rects[7].min.x > row_rects[0].min.x + 16.0,
            "nested sub_item_row should be visually indented under its parent ({:?} vs {:?})",
            row_rects[7],
            row_rects[0]
        );
        for pair in row_rects.windows(2) {
            assert!(
                pair[1].min.y >= pair[0].max.y,
                "rows should stack vertically, not side-by-side: {:?} vs {:?}",
                pair[0],
                pair[1]
            );
        }

        // Verify stepper arrow ordering (`◀` left of value left of `▶`).
        let mut text_positions: Vec<(String, egui::Pos2)> = Vec::new();
        for clipped in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                text_positions.push((t.galley.text().to_owned(), t.pos));
            }
        }
        let pos_of = |needle: &str| {
            text_positions
                .iter()
                .find(|(s, _)| s == needle)
                .map_or_else(
                    || panic!("missing rendered text {needle:?} in {text_positions:?}"),
                    |(_, p)| *p,
                )
        };
        let left_arrow = pos_of("◀");
        let val_pos = pos_of("United Kingdom (GB)");
        let right_arrow = pos_of("▶");
        assert!(
            left_arrow.x < val_pos.x && val_pos.x < right_arrow.x,
            "stepper must render `◀ value ▶` left-to-right, got ◀={left_arrow:?}, val={val_pos:?}, ▶={right_arrow:?}"
        );

        // Verify `ONLINE` badge frame is compact (not stretched vertically).
        let online_pos = pos_of("ONLINE");
        let row1 = row_rects[1];
        assert!(
            online_pos.y >= row1.min.y && online_pos.y <= row1.max.y,
            "ONLINE badge must sit inside status_row rect {row1:?}, got {online_pos:?}"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "renders all focusable row and button primitives in both states to verify zero size drift"
    )]
    fn focus_selection_does_not_change_row_or_button_sizes() {
        let render_sizes = |focused_idx: Option<usize>| -> Vec<Vec2> {
            let egui_ctx = egui::Context::default();
            let raw_input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
                ..Default::default()
            };
            let ctx = RowCtx {
                focused_index: focused_idx,
                scroll_focused: false,
                performance_mode: true,
                confirm_pulse: 0.0,
            };
            let mut sizes = Vec::new();
            let mut out = egui_ctx.run_ui(raw_input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(520.0);
                        ui.set_max_width(520.0);
                        sizes.push(
                            ui.scope(|ui| {
                                let _ = action_row(
                                    ui,
                                    ctx,
                                    0,
                                    "Action Row",
                                    "Subtitle that might wrap cleanly inside fixed margins",
                                    RowTone::Normal,
                                );
                            })
                            .response
                            .rect
                            .size(),
                        );
                        sizes.push(
                            ui.scope(|ui| {
                                let _ =
                                    toggle_row(ui, ctx, 1, "Toggle", "On/Off description", true);
                            })
                            .response
                            .rect
                            .size(),
                        );
                        sizes.push(
                            ui.scope(|ui| {
                                let _ =
                                    dropdown_row(ui, ctx, 2, "Target", "Pick target", "Internet");
                            })
                            .response
                            .rect
                            .size(),
                        );
                        sizes.push(
                            ui.scope(|ui| {
                                let _ = compact_button_row(
                                    ui,
                                    ctx,
                                    3,
                                    "Show Devices ▸",
                                    Some("2 available"),
                                    false,
                                    true,
                                );
                            })
                            .response
                            .rect
                            .size(),
                        );
                        sizes.push(
                            ui.scope(|ui| {
                                let _ = sub_item_row(
                                    ui,
                                    ctx,
                                    4,
                                    "Child Item",
                                    "Sub-item description",
                                    Some(("ACTIVE", theme::ACCENT_SUCCESS)),
                                    RowTone::Normal,
                                );
                            })
                            .response
                            .rect
                            .size(),
                        );
                        sizes.push(
                            ui.scope(|ui| {
                                let _ = modal_button(
                                    ui,
                                    "Confirm",
                                    180.0,
                                    focused_idx == Some(5),
                                    false,
                                );
                            })
                            .response
                            .rect
                            .size(),
                        );
                    });
                });
            });
            out.textures_delta.clear();
            sizes
        };

        let unfocused = render_sizes(None);
        for idx in 0..unfocused.len() {
            let focused = render_sizes(Some(idx));
            assert_eq!(
                focused[idx], unfocused[idx],
                "widget {idx} changed size when focused: unfocused={:?}, focused={:?}",
                unfocused[idx], focused[idx]
            );
        }
    }

    #[test]
    fn info_card_keeps_identical_size_across_network_test_modes() {
        let measure = |lines: &[(&str, &str); 9]| -> Vec2 {
            let egui_ctx = egui::Context::default();
            let raw_input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
                ..Default::default()
            };
            let mut size = Vec2::ZERO;
            let mut out = egui_ctx.run_ui(raw_input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(520.0);
                        ui.set_max_width(520.0);
                        size = ui
                            .scope(|ui| {
                                info_card(ui, "Latest Test Results", lines);
                            })
                            .response
                            .rect
                            .size();
                    });
                });
            });
            out.textures_delta.clear();
            size
        };

        let internet = measure(&[
            ("Streaming Quality", "Good"),
            ("Target", "1.1.1.1 (Internet)"),
            ("Latency (Avg)", "11.2 ms (9.0–14.0 ms)"),
            ("Jitter", "1.10 ms"),
            ("Packet Loss", "0.0%"),
            ("Moonlight Port RTT", "N/A"),
            ("Download Speed", "300.0 Mbps"),
            ("Upload Speed", "120.0 Mbps"),
            (
                "Summary",
                "Smooth 1080p 60 FPS / 1440p 60 FPS streaming ready",
            ),
        ]);
        let paired_pc = measure(&[
            ("Streaming Quality", "Excellent"),
            ("Target", "Gaming PC With Very Long Hostname (192.0.2.10)"),
            ("Latency (Avg)", "1.5 ms (1.1–2.2 ms)"),
            ("Jitter", "0.30 ms"),
            ("Packet Loss", "0.0%"),
            ("Moonlight Port RTT", "1.8 ms"),
            ("Download Speed", "N/A"),
            ("Upload Speed", "N/A"),
            (
                "Summary",
                "Ready for 4K 60 FPS / 1440p 120 FPS low-latency streaming across LAN",
            ),
        ]);
        assert_eq!(internet, paired_pc);
    }
}
