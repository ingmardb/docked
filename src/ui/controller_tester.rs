//! Interactive live Controller Tester sub-view (`Settings -> Controller -> Test Controller`).

use std::fmt::Write as _;
use std::time::Instant;

use eframe::egui::{
    self, Align2, CornerRadius, FontId, Margin, Pos2, Rect, RichText, Sense, Shape, Stroke,
    StrokeKind, Vec2,
};

use crate::config::{BindableAction, ControllerButton};
use crate::input::{ControllerLiveState, ControllerModel, Direction};
use crate::state::{AppState, TESTER_HOLD_EXIT_DURATION};
use crate::ui::controls::modal_scrim;
use crate::ui::{UiStringCache, glyphs, theme};

/// Renders the interactive visual Controller Tester when `state.controller_tester` is `Some`.
pub(crate) fn show(ui: &mut egui::Ui, state: &mut AppState, ui_cache: &mut UiStringCache) {
    let Some(tester) = state.controller_tester.as_ref() else {
        return;
    };

    let model = tester.preview_model;
    let live = tester.live;
    let hold_fraction = tester.back_held_since.map_or(0.0, |started| {
        (Instant::now()
            .saturating_duration_since(started)
            .as_secs_f32()
            / TESTER_HOLD_EXIT_DURATION.as_secs_f32())
        .clamp(0.0, 1.0)
    });
    let pad_label = if let Some(first) = state.system_ui.controllers_hw.first() {
        let name = state
            .config
            .controller
            .display_name(first.mac.as_deref(), &first.name);
        match (first.battery_percent, first.charging) {
            (Some(pct), true) => format!("{name} • Battery {pct}% (Charging)"),
            (Some(pct), false) => format!("{name} • Battery {pct}%"),
            (None, _) => name.to_owned(),
        }
    } else {
        state.active_gamepad.as_ref().map_or_else(
            || "No controller connected — connect a gamepad or preview layouts".to_owned(),
            |gp| gp.name.clone(),
        )
    };
    let active_glyphs = state.glyphs();

    let screen_rect = ui.ctx().content_rect();
    let max_safe_w = (screen_rect.width() - f32::from(theme::SAFE_MARGIN_X) * 2.0).max(480.0);
    let panel_width = max_safe_w.min(820.0);
    let diagram_height = (screen_rect.height() - 220.0).clamp(250.0, 286.0);

    let mut exit_clicked = false;
    let mut selected_model: Option<ControllerModel> = None;

    let _ = modal_scrim(ui.ctx(), "controller_tester_scrim", screen_rect);

    let frame = egui::Frame::new()
        .fill(theme::BG_OVERLAY)
        .stroke(Stroke::new(theme::STROKE_FOCUS, theme::ACCENT_FOCUS))
        .corner_radius(CornerRadius::same(theme::RADIUS_HERO))
        .inner_margin(Margin::symmetric(28, 20));

    egui::Area::new(egui::Id::unique("controller_tester_overlay"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ui.ctx(), |ui| {
            frame.show(ui, |ui| {
                ui.set_width(panel_width);

                if let Some(next_model) = draw_tester_header(ui, &pad_label, model) {
                    selected_model = Some(next_model);
                }

                ui.add_space(12.0);
                draw_controller_diagram(ui, model, live, panel_width, diagram_height);
                ui.add_space(12.0);
                draw_pressed_readout(ui, model, live, &mut ui_cache.scratch_buf);
                ui.add_space(12.0);

                if draw_tester_footer(ui, active_glyphs, hold_fraction) {
                    exit_clicked = true;
                }
            });
        });

    if exit_clicked {
        state.close_controller_tester();
    } else if let Some(next_model) = selected_model
        && let Some(tester_mut) = state.controller_tester.as_mut()
    {
        tester_mut.preview_model = next_model;
    }
}

fn draw_tester_header(
    ui: &mut egui::Ui,
    pad_label: &str,
    active_model: ControllerModel,
) -> Option<ControllerModel> {
    let mut chosen = None;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new("Controller Tester")
                    .strong()
                    .size(22.0)
                    .color(theme::TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(pad_label)
                    .size(13.5)
                    .color(theme::TEXT_SECONDARY),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for candidate in ControllerModel::ALL.into_iter().rev() {
                let active = candidate == active_model;
                let fill = if active {
                    theme::ACCENT_FOCUS
                } else {
                    theme::BG_CARD
                };
                let fg = if active {
                    theme::TEXT_ON_ACCENT
                } else {
                    theme::TEXT_SECONDARY
                };
                let short_name = match candidate {
                    ControllerModel::DualSense => "DualSense",
                    ControllerModel::DualShock4 => "DS4",
                    ControllerModel::DualShock3 => "DS3",
                    ControllerModel::Xbox => "Xbox",
                };
                let btn =
                    egui::Button::new(RichText::new(short_name).strong().size(13.0).color(fg))
                        .fill(fill)
                        .corner_radius(CornerRadius::same(6))
                        .min_size(egui::vec2(66.0, 28.0));
                if ui.add(btn).clicked() {
                    chosen = Some(candidate);
                }
            }
        });
    });
    chosen
}

#[expect(
    clippy::too_many_lines,
    reason = "lays out controller triggers, bumpers, chassis, center pills, dpad, face cluster, and sticks in one canvas pass"
)]
fn draw_controller_diagram(
    ui: &mut egui::Ui,
    model: ControllerModel,
    live: ControllerLiveState,
    width: f32,
    height: f32,
) {
    let (canvas, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(
        canvas,
        CornerRadius::same(theme::RADIUS_TILE),
        theme::BG_BASE,
    );
    painter.rect_stroke(
        canvas,
        CornerRadius::same(theme::RADIUS_TILE),
        Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE),
        StrokeKind::Inside,
    );

    let cx = canvas.center().x;
    let cy = canvas.center().y + 18.0;

    // Triggers (L2/R2 or LT/RT) with analog fill bars above the shoulders.
    let (left_trig, right_trig, left_bump, right_bump) = if model.is_playstation() {
        ("L2", "R2", "L1", "R1")
    } else {
        ("LT", "RT", "LB", "RB")
    };
    draw_trigger_bar(
        painter,
        Rect::from_center_size(Pos2::new(cx - 140.0, cy - 122.0), Vec2::new(112.0, 24.0)),
        left_trig,
        live.left_trigger,
        live.is_button_pressed(ControllerButton::LeftTrigger),
    );
    draw_trigger_bar(
        painter,
        Rect::from_center_size(Pos2::new(cx + 140.0, cy - 122.0), Vec2::new(112.0, 24.0)),
        right_trig,
        live.right_trigger,
        live.is_button_pressed(ControllerButton::RightTrigger),
    );

    // Bumpers (L1/R1 or LB/RB).
    draw_bumper_pill(
        painter,
        Rect::from_center_size(Pos2::new(cx - 140.0, cy - 90.0), Vec2::new(112.0, 24.0)),
        left_bump,
        live.is_button_pressed(ControllerButton::LeftBumper),
    );
    draw_bumper_pill(
        painter,
        Rect::from_center_size(Pos2::new(cx + 140.0, cy - 90.0), Vec2::new(112.0, 24.0)),
        right_bump,
        live.is_button_pressed(ControllerButton::RightBumper),
    );

    // Abstract controller chassis silhouette tailored to DualSense / DS4 / DS3 / Xbox.
    draw_chassis(painter, cx, cy, model);

    // Center menu/select pills spaced cleanly outside the DualSense/DS4 touchpad so labels never overlap.
    let (select_lbl, start_lbl) = match model {
        ControllerModel::DualSense => ("Create", "Options"),
        ControllerModel::DualShock4 => ("Share", "Options"),
        ControllerModel::DualShock3 => ("Select", "Start"),
        ControllerModel::Xbox => ("View", "Menu"),
    };
    let center_pill_dx = match model {
        ControllerModel::DualSense | ControllerModel::DualShock4 => 76.0,
        ControllerModel::DualShock3 | ControllerModel::Xbox => 62.0,
    };
    draw_center_pill(
        painter,
        Pos2::new(cx - center_pill_dx, cy - 42.0),
        select_lbl,
        live.is_button_pressed(ControllerButton::Select),
    );
    draw_center_pill(
        painter,
        Pos2::new(cx + center_pill_dx, cy - 42.0),
        start_lbl,
        live.is_button_pressed(ControllerButton::Start),
    );

    // Stick & D-pad coordinates vary between symmetrical PlayStation and asymmetrical Xbox.
    let (dpad_center, left_stick_center, right_stick_center, face_center) =
        if model.is_playstation() {
            (
                Pos2::new(cx - 148.0, cy - 16.0),
                Pos2::new(cx - 68.0, cy + 52.0),
                Pos2::new(cx + 68.0, cy + 52.0),
                Pos2::new(cx + 148.0, cy - 16.0),
            )
        } else {
            (
                Pos2::new(cx - 72.0, cy + 50.0),
                Pos2::new(cx - 148.0, cy - 18.0),
                Pos2::new(cx + 72.0, cy + 50.0),
                Pos2::new(cx + 148.0, cy - 18.0),
            )
        };

    draw_dpad(painter, dpad_center, live);
    draw_face_cluster(painter, face_center, model.is_playstation(), live);
    draw_analog_stick(
        painter,
        left_stick_center,
        "L3",
        live.left_stick,
        live.is_button_pressed(ControllerButton::LeftThumb),
    );
    draw_analog_stick(
        painter,
        right_stick_center,
        "R3",
        live.right_stick,
        live.is_button_pressed(ControllerButton::RightThumb),
    );
}

fn draw_chassis(painter: &egui::Painter, cx: f32, cy: f32, model: ControllerModel) {
    let body_fill = theme::BG_CARD;
    let body_stroke = Stroke::new(theme::STROKE_FOCUS, theme::BORDER_SUBTLE);
    let grip_radius = CornerRadius::same(24);
    let bridge_radius = CornerRadius::same(28);

    // Left & right angled handles with moderate corner radii to minimize vertex tessellation.
    let left_grip =
        Rect::from_center_size(Pos2::new(cx - 164.0, cy + 44.0), Vec2::new(98.0, 128.0));
    let right_grip =
        Rect::from_center_size(Pos2::new(cx + 164.0, cy + 44.0), Vec2::new(98.0, 128.0));
    painter.rect_filled(left_grip, grip_radius, body_fill);
    painter.rect_filled(right_grip, grip_radius, body_fill);
    painter.rect_stroke(left_grip, grip_radius, body_stroke, StrokeKind::Inside);
    painter.rect_stroke(right_grip, grip_radius, body_stroke, StrokeKind::Inside);

    // Central bridge.
    let bridge_h = match model {
        ControllerModel::DualSense => 152.0,
        ControllerModel::DualShock4 | ControllerModel::Xbox => 144.0,
        ControllerModel::DualShock3 => 132.0,
    };
    let bridge = Rect::from_center_size(Pos2::new(cx, cy + 6.0), Vec2::new(360.0, bridge_h));
    painter.rect_filled(bridge, bridge_radius, body_fill);
    painter.rect_stroke(bridge, bridge_radius, body_stroke, StrokeKind::Inside);

    // Model-distinctive center feature (DualSense/DS4 touchpad or Xbox Guide ring).
    match model {
        ControllerModel::DualSense => {
            let pad = Rect::from_center_size(Pos2::new(cx, cy - 30.0), Vec2::new(82.0, 44.0));
            painter.rect_filled(
                pad,
                CornerRadius::same(theme::RADIUS_CARD),
                theme::BG_OVERLAY,
            );
            painter.rect_stroke(
                pad,
                CornerRadius::same(theme::RADIUS_CARD),
                Stroke::new(theme::STROKE_MEDIUM, theme::ACCENT_FOCUS),
                StrokeKind::Inside,
            );
        }
        ControllerModel::DualShock4 => {
            let pad = Rect::from_center_size(Pos2::new(cx, cy - 30.0), Vec2::new(80.0, 42.0));
            painter.rect_filled(pad, CornerRadius::same(theme::RADIUS_MD), theme::BG_OVERLAY);
            painter.rect_stroke(
                pad,
                CornerRadius::same(theme::RADIUS_MD),
                Stroke::new(1.2, theme::BORDER_SUBTLE),
                StrokeKind::Inside,
            );
            let bar = Rect::from_min_size(
                Pos2::new(pad.min.x + 11.0, pad.min.y + 3.0),
                Vec2::new(58.0, 3.0),
            );
            painter.rect_filled(bar, CornerRadius::same(2), theme::ACCENT_FOCUS);
        }
        ControllerModel::DualShock3 => {
            painter.circle_stroke(
                Pos2::new(cx, cy - 8.0),
                12.0,
                Stroke::new(theme::STROKE_MEDIUM, theme::BORDER_SUBTLE),
            );
            painter.text(
                Pos2::new(cx, cy - 8.0),
                Align2::CENTER_CENTER,
                "PS",
                FontId::proportional(10.0),
                theme::TEXT_SECONDARY,
            );
        }
        ControllerModel::Xbox => {
            painter.circle_filled(Pos2::new(cx, cy - 42.0), 15.0, theme::BG_OVERLAY);
            painter.circle_stroke(
                Pos2::new(cx, cy - 42.0),
                15.0,
                Stroke::new(theme::STROKE_MEDIUM, theme::XBOX_A),
            );
            painter.text(
                Pos2::new(cx, cy - 42.0),
                Align2::CENTER_CENTER,
                "X",
                FontId::proportional(13.0),
                theme::XBOX_A,
            );
        }
    }
}

fn draw_trigger_bar(painter: &egui::Painter, rect: Rect, label: &str, value: f32, pressed: bool) {
    let clamped = value.clamp(0.0, 1.0);
    let rounding = CornerRadius::same(6);
    painter.rect_filled(rect, rounding, theme::BG_CARD);
    if clamped > 0.01 {
        let fill_rect =
            Rect::from_min_size(rect.min, Vec2::new(rect.width() * clamped, rect.height()));
        painter.rect_filled(fill_rect, rounding, theme::ACCENT_FOCUS);
    }
    painter.rect_stroke(
        rect,
        rounding,
        Stroke::new(
            if pressed { 2.0 } else { 1.0 },
            if pressed {
                theme::TEXT_PRIMARY
            } else {
                theme::BORDER_SUBTLE
            },
        ),
        StrokeKind::Inside,
    );

    let text_color = if clamped > 0.45 {
        theme::TEXT_ON_ACCENT
    } else {
        theme::TEXT_PRIMARY
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped trigger fraction in 0.0..=1.0 scales cleanly to 0..=100"
    )]
    let pct = (clamped * 100.0).round() as u8;
    let mut buf = [0_u8; 16];
    let text = if pct > 0 {
        format_trigger_pct(label, pct, &mut buf)
    } else {
        label
    };
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(12.5),
        text_color,
    );
}

fn format_trigger_pct<'a>(label: &'a str, pct: u8, buf: &'a mut [u8; 16]) -> &'a str {
    let mut idx = 0;
    for &b in label.as_bytes() {
        if idx < buf.len() {
            buf[idx] = b;
            idx += 1;
        }
    }
    if idx < buf.len() {
        buf[idx] = b' ';
        idx += 1;
    }
    if pct >= 100 && idx < buf.len() {
        buf[idx] = b'0' + (pct / 100);
        idx += 1;
    }
    if pct >= 10 && idx < buf.len() {
        buf[idx] = b'0' + ((pct / 10) % 10);
        idx += 1;
    }
    if idx < buf.len() {
        buf[idx] = b'0' + (pct % 10);
        idx += 1;
    }
    if idx < buf.len() {
        buf[idx] = b'%';
        idx += 1;
    }
    std::str::from_utf8(&buf[..idx]).unwrap_or(label)
}

fn draw_bumper_pill(painter: &egui::Painter, rect: Rect, label: &str, pressed: bool) {
    let rounding = CornerRadius::same(8);
    let fill = if pressed {
        theme::ACCENT_FOCUS
    } else {
        theme::BG_CARD
    };
    let fg = if pressed {
        theme::TEXT_ON_ACCENT
    } else {
        theme::TEXT_PRIMARY
    };
    let stroke = if pressed {
        Stroke::new(2.0, theme::TEXT_PRIMARY)
    } else {
        Stroke::new(1.0, theme::BORDER_SUBTLE)
    };
    painter.rect_filled(rect, rounding, fill);
    painter.rect_stroke(rect, rounding, stroke, StrokeKind::Inside);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(12.5),
        fg,
    );
}

fn draw_center_pill(painter: &egui::Painter, center: Pos2, label: &str, pressed: bool) {
    let rect = Rect::from_center_size(center, Vec2::new(50.0, 20.0));
    let rounding = CornerRadius::same(6);
    painter.rect_filled(
        rect,
        rounding,
        if pressed {
            theme::ACCENT_FOCUS
        } else {
            theme::BG_OVERLAY
        },
    );
    painter.rect_stroke(
        rect,
        rounding,
        Stroke::new(
            1.2,
            if pressed {
                theme::TEXT_PRIMARY
            } else {
                theme::BORDER_SUBTLE
            },
        ),
        StrokeKind::Inside,
    );
    painter.text(
        center,
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(10.5),
        if pressed {
            theme::TEXT_ON_ACCENT
        } else {
            theme::TEXT_SECONDARY
        },
    );
}

fn draw_dpad(painter: &egui::Painter, center: Pos2, live: ControllerLiveState) {
    let arm = 22.0;
    let thick = 18.0;
    let arms = [
        (
            Direction::Up,
            Rect::from_center_size(Pos2::new(center.x, center.y - arm), Vec2::new(thick, arm)),
        ),
        (
            Direction::Down,
            Rect::from_center_size(Pos2::new(center.x, center.y + arm), Vec2::new(thick, arm)),
        ),
        (
            Direction::Left,
            Rect::from_center_size(Pos2::new(center.x - arm, center.y), Vec2::new(arm, thick)),
        ),
        (
            Direction::Right,
            Rect::from_center_size(Pos2::new(center.x + arm, center.y), Vec2::new(arm, thick)),
        ),
    ];

    let hub = Rect::from_center_size(center, Vec2::splat(thick));
    painter.rect_filled(hub, CornerRadius::same(3), theme::BG_OVERLAY);

    for (dir, rect) in arms {
        let pressed = live.is_dpad_pressed(dir);
        painter.rect_filled(
            rect,
            CornerRadius::same(4),
            if pressed {
                theme::ACCENT_FOCUS
            } else {
                theme::BG_OVERLAY
            },
        );
        painter.rect_stroke(
            rect,
            CornerRadius::same(4),
            Stroke::new(
                1.4,
                if pressed {
                    theme::TEXT_PRIMARY
                } else {
                    theme::BORDER_SUBTLE
                },
            ),
            StrokeKind::Inside,
        );
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "draws all four PlayStation vector or Xbox letter face buttons with unified hit state"
)]
fn draw_face_cluster(
    painter: &egui::Painter,
    center: Pos2,
    is_playstation: bool,
    live: ControllerLiveState,
) {
    let offset = 27.0;
    let radius = 14.5;
    let buttons = [
        (
            ControllerButton::North,
            Pos2::new(center.x, center.y - offset),
            if is_playstation {
                theme::PS_TRIANGLE
            } else {
                theme::XBOX_Y
            },
            "Y",
        ),
        (
            ControllerButton::South,
            Pos2::new(center.x, center.y + offset),
            if is_playstation {
                theme::PS_CROSS
            } else {
                theme::XBOX_A
            },
            "A",
        ),
        (
            ControllerButton::West,
            Pos2::new(center.x - offset, center.y),
            if is_playstation {
                theme::PS_SQUARE
            } else {
                theme::XBOX_X
            },
            "X",
        ),
        (
            ControllerButton::East,
            Pos2::new(center.x + offset, center.y),
            if is_playstation {
                theme::PS_CIRCLE
            } else {
                theme::XBOX_B
            },
            "B",
        ),
    ];

    for (btn, pos, accent, xbox_letter) in buttons {
        let pressed = live.is_button_pressed(btn);
        let fill = if pressed { accent } else { theme::BG_OVERLAY };
        let fg = if pressed {
            theme::TEXT_ON_ACCENT
        } else {
            accent
        };
        painter.circle_filled(pos, radius, fill);
        painter.circle_stroke(
            pos,
            radius,
            Stroke::new(
                if pressed { 2.4 } else { 1.6 },
                if pressed { theme::TEXT_PRIMARY } else { accent },
            ),
        );

        if is_playstation {
            let r = 6.2;
            let st = Stroke::new(2.0, fg);
            match btn {
                ControllerButton::South => {
                    painter.line_segment(
                        [
                            Pos2::new(pos.x - r, pos.y - r),
                            Pos2::new(pos.x + r, pos.y + r),
                        ],
                        st,
                    );
                    painter.line_segment(
                        [
                            Pos2::new(pos.x + r, pos.y - r),
                            Pos2::new(pos.x - r, pos.y + r),
                        ],
                        st,
                    );
                }
                ControllerButton::East => {
                    painter.circle_stroke(pos, r, st);
                }
                ControllerButton::West => {
                    painter.rect_stroke(
                        Rect::from_center_size(pos, Vec2::splat(r * 1.9)),
                        CornerRadius::same(1),
                        st,
                        StrokeKind::Middle,
                    );
                }
                _ => {
                    let top = Pos2::new(pos.x, pos.y - r);
                    let bl = Pos2::new(pos.x - r, pos.y + r * 0.85);
                    let br = Pos2::new(pos.x + r, pos.y + r * 0.85);
                    painter.add(Shape::closed_line(vec![top, br, bl], st));
                }
            }
        } else {
            painter.text(
                pos,
                Align2::CENTER_CENTER,
                xbox_letter,
                FontId::proportional(14.5),
                fg,
            );
        }
    }
}

fn draw_analog_stick(
    painter: &egui::Painter,
    center: Pos2,
    label: &str,
    axis: (f32, f32),
    clicked: bool,
) {
    let outer_r = 28.0;
    let active = clicked || axis.0.abs() > 0.12 || axis.1.abs() > 0.12;
    painter.circle_filled(center, outer_r, theme::BG_OVERLAY);
    painter.circle_stroke(
        center,
        outer_r,
        Stroke::new(
            if clicked { 2.5 } else { 1.5 },
            if active {
                theme::ACCENT_FOCUS
            } else {
                theme::BORDER_SUBTLE
            },
        ),
    );

    // Subtle crosshair guides.
    let guide = Stroke::new(theme::STROKE_THIN, theme::BORDER_GUIDE);
    painter.line_segment(
        [
            Pos2::new(center.x - outer_r + 4.0, center.y),
            Pos2::new(center.x + outer_r - 4.0, center.y),
        ],
        guide,
    );
    painter.line_segment(
        [
            Pos2::new(center.x, center.y - outer_r + 4.0),
            Pos2::new(center.x, center.y + outer_r - 4.0),
        ],
        guide,
    );

    let max_travel = outer_r - 9.0;
    let dx = axis.0.clamp(-1.0, 1.0) * max_travel;
    let dy = -axis.1.clamp(-1.0, 1.0) * max_travel;
    let knob = Pos2::new(center.x + dx, center.y + dy);
    painter.circle_filled(
        knob,
        9.5,
        if clicked {
            theme::ACCENT_SUCCESS
        } else if active {
            theme::ACCENT_FOCUS
        } else {
            theme::TEXT_SECONDARY
        },
    );
    painter.text(
        Pos2::new(center.x, center.y + outer_r + 12.0),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(11.5),
        if clicked {
            theme::ACCENT_SUCCESS
        } else {
            theme::TEXT_SECONDARY
        },
    );
}

fn draw_pressed_readout(
    ui: &mut egui::Ui,
    model: ControllerModel,
    live: ControllerLiveState,
    readout_buf: &mut String,
) {
    format_pressed_readout_into(model, live, readout_buf);
    let is_idle = readout_buf.is_empty();
    let display = if is_idle {
        "Press any button, pull triggers, or move analog sticks to test..."
    } else {
        readout_buf.as_str()
    };

    egui::Frame::new()
        .fill(theme::BG_CARD)
        .stroke(Stroke::new(
            theme::STROKE_THIN,
            if is_idle {
                theme::BORDER_SUBTLE
            } else {
                theme::ACCENT_FOCUS
            },
        ))
        .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                egui::Label::new(
                    RichText::new(display)
                        .strong()
                        .size(theme::FONT_BODY)
                        .color(if is_idle {
                            theme::TEXT_SECONDARY
                        } else {
                            theme::ACCENT_FOCUS
                        }),
                )
                .truncate(),
            );
        });
}

fn format_pressed_readout_into(
    model: ControllerModel,
    live: ControllerLiveState,
    readout: &mut String,
) {
    readout.clear();
    let is_ps = model.is_playstation();

    let all_buttons = [
        (
            ControllerButton::South,
            if is_ps { "Cross (South)" } else { "A (South)" },
        ),
        (
            ControllerButton::East,
            if is_ps { "Circle (East)" } else { "B (East)" },
        ),
        (
            ControllerButton::West,
            if is_ps { "Square (West)" } else { "X (West)" },
        ),
        (
            ControllerButton::North,
            if is_ps {
                "Triangle (North)"
            } else {
                "Y (North)"
            },
        ),
        (
            ControllerButton::LeftBumper,
            if is_ps { "L1" } else { "LB" },
        ),
        (
            ControllerButton::RightBumper,
            if is_ps { "R1" } else { "RB" },
        ),
        (
            ControllerButton::LeftTrigger,
            if is_ps { "L2" } else { "LT" },
        ),
        (
            ControllerButton::RightTrigger,
            if is_ps { "R2" } else { "RT" },
        ),
        (ControllerButton::LeftThumb, "L3"),
        (ControllerButton::RightThumb, "R3"),
        (
            ControllerButton::Select,
            if is_ps { "Share / Create" } else { "View" },
        ),
        (
            ControllerButton::Start,
            if is_ps { "Options" } else { "Menu" },
        ),
    ];

    for (btn, name) in all_buttons {
        if live.is_button_pressed(btn) {
            append_sep(readout);
            readout.push_str(name);
        }
    }

    for (dir, name) in [
        (Direction::Up, "D-Pad Up"),
        (Direction::Down, "D-Pad Down"),
        (Direction::Left, "D-Pad Left"),
        (Direction::Right, "D-Pad Right"),
    ] {
        if live.is_dpad_pressed(dir) {
            append_sep(readout);
            readout.push_str(name);
        }
    }

    if live.left_stick.0.abs() > 0.15 || live.left_stick.1.abs() > 0.15 {
        append_sep(readout);
        let _ = write!(
            readout,
            "L-Stick ({:+.2}, {:+.2})",
            live.left_stick.0, live.left_stick.1
        );
    }
    if live.right_stick.0.abs() > 0.15 || live.right_stick.1.abs() > 0.15 {
        append_sep(readout);
        let _ = write!(
            readout,
            "R-Stick ({:+.2}, {:+.2})",
            live.right_stick.0, live.right_stick.1
        );
    }
}

fn append_sep(out: &mut String) {
    if !out.is_empty() {
        out.push_str("   •   ");
    }
}

fn draw_tester_footer(
    ui: &mut egui::Ui,
    active_glyphs: crate::input::ButtonGlyphs<'_>,
    hold_fraction: f32,
) -> bool {
    let mut exit_clicked = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        glyphs::action_badge(ui, active_glyphs, BindableAction::Back, 20.0);
        ui.label(
            RichText::new("Hold 1s or press Esc to exit")
                .size(14.0)
                .color(theme::TEXT_SECONDARY),
        );

        if hold_fraction > 0.01 {
            let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(90.0, 10.0), Sense::hover());
            let rounding = CornerRadius::same(5);
            ui.painter().rect_filled(bar_rect, rounding, theme::BG_BASE);
            let fill = Rect::from_min_size(
                bar_rect.min,
                Vec2::new(bar_rect.width() * hold_fraction, bar_rect.height()),
            );
            ui.painter()
                .rect_filled(fill, rounding, theme::ACCENT_WARNING);
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let exit_btn = egui::Button::new(
                RichText::new("Exit Tester")
                    .strong()
                    .size(14.5)
                    .color(theme::TEXT_PRIMARY),
            )
            .fill(theme::BG_CARD)
            .stroke(Stroke::new(1.2, theme::BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(7))
            .min_size(Vec2::new(112.0, 34.0));
            if ui.add(exit_btn).clicked() {
                exit_clicked = true;
            }
        });
    });
    exit_clicked
}
