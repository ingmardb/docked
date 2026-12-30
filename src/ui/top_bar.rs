//! Top status bar displaying clock, network, Bluetooth, battery, and quick-access buttons.

use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Sense, Stroke};

use crate::config::BindableAction;
use crate::input::ButtonGlyphs;
use crate::state::AppState;
use crate::state::navigation::{FocusRegion, TopBarButton};
use crate::system::power::BatteryInfo;
use crate::ui::controls::{badge_pill, show_constant_frame};
use crate::ui::{UiStringCache, glyphs, theme};

/// Renders the top console status bar along one clean optical baseline.
pub(crate) fn show(ui: &mut egui::Ui, state: &mut AppState, ui_cache: &mut UiStringCache) {
    let bar_frame = egui::Frame::new()
        .fill(theme::BG_BAR)
        .inner_margin(Margin::symmetric(
            theme::BAR_MARGIN_X,
            theme::TOP_BAR_MARGIN_Y,
        ))
        .stroke(Stroke::new(theme::STROKE_THIN, theme::BG_CARD));

    let active_glyphs = state.glyphs();
    let mut settings_clicked = false;
    let mut power_clicked = false;

    egui::Panel::top("top_status_bar")
        .frame(bar_frame)
        .show(ui, |ui| {
            let narrow = ui.available_width() < 980.0;

            ui.horizontal_centered(|ui| {
                // Left: Brand + gamepad + performance mode / BT hunt pills.
                let brand = "DOCKED";
                ui.label(
                    RichText::new(brand)
                        .strong()
                        .size(theme::FONT_TILE_TITLE)
                        .color(theme::TEXT_PRIMARY),
                );
                ui.add_space(12.0);

                let (pad_text, pad_color) = ui_cache.pad_badge(
                    state.status.connected_gamepads,
                    &state.system_ui.controllers_hw,
                );
                badge_pill(ui, pad_text, pad_color, false);

                if state.status.connected_gamepads == 0 && state.system_ui.bluetooth_hunting {
                    ui.add_space(6.0);
                    badge_pill(ui, "BT HUNT", theme::ACCENT_FOCUS, false);
                }

                if state.config.performance_mode {
                    ui.add_space(6.0);
                    badge_pill(ui, "PERF", theme::ACCENT_WARNING, false);
                }

                // Right: Quick-access buttons + hardware indicators + clock on a single baseline.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let power_focused = state.focus == FocusRegion::TopBar(TopBarButton::Power);
                    if power_button(ui, power_focused) {
                        power_clicked = true;
                    }

                    ui.add_space(8.0);

                    let settings_focused =
                        state.focus == FocusRegion::TopBar(TopBarButton::Settings);
                    if quick_button(
                        ui,
                        "Settings",
                        active_glyphs,
                        BindableAction::OpenSettings,
                        settings_focused,
                    ) {
                        settings_clicked = true;
                    }

                    ui.add_space(14.0);
                    draw_status_indicators(ui, state, ui_cache, narrow);
                });
            });
        });

    if power_clicked {
        state.open_power_menu();
    } else if settings_clicked {
        state.toggle_settings();
    }
}

fn draw_status_indicators(
    ui: &mut egui::Ui,
    state: &AppState,
    ui_cache: &mut UiStringCache,
    narrow: bool,
) {
    let clock = ui_cache.clock_text();
    ui.label(
        RichText::new(clock)
            .strong()
            .size(theme::FONT_SUBHEADING)
            .color(theme::TEXT_PRIMARY),
    );

    ui.add_space(12.0);

    if let Some(battery) = state.status.battery {
        let bat_color = battery_color(battery);
        let bat_text = ui_cache.battery_text(battery);
        let bat_rt = RichText::new(bat_text)
            .size(theme::FONT_SMALL)
            .color(bat_color);
        ui.label(if battery.percent <= 25 && !battery.charging {
            bat_rt.strong()
        } else {
            bat_rt
        });
        ui.add_space(10.0);
    }

    if !narrow && let Some(bt_on) = state.status.bluetooth_powered {
        let (bt_label, bt_color) = if state.system_ui.bluetooth_scanning {
            ("BT SCAN", theme::ACCENT_FOCUS)
        } else if bt_on {
            ("BT ON", theme::TEXT_SECONDARY)
        } else {
            ("BT OFF", theme::ACCENT_MUTED)
        };
        ui.label(
            RichText::new(bt_label)
                .size(theme::FONT_SMALL)
                .color(bt_color),
        );
        ui.add_space(10.0);
    }

    let net_color = if state.status.network_label == "Offline" {
        theme::ACCENT_MUTED
    } else {
        theme::ACCENT_SUCCESS
    };
    let max_net_width = if narrow { 116.0 } else { 184.0 };
    ui.allocate_ui_with_layout(
        egui::vec2(max_net_width, 24.0),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(&state.status.network_label)
                        .size(theme::FONT_SMALL)
                        .color(net_color),
                )
                .truncate(),
            );
        },
    );
}

const fn battery_color(battery: BatteryInfo) -> Color32 {
    if battery.charging {
        theme::ACCENT_SUCCESS
    } else if battery.percent <= 10 {
        theme::ACCENT_DANGER
    } else if battery.percent <= 25 {
        theme::ACCENT_WARNING
    } else {
        theme::TEXT_SECONDARY
    }
}

fn quick_button(
    ui: &mut egui::Ui,
    label: &str,
    active_glyphs: ButtonGlyphs<'_>,
    action: BindableAction,
    focused: bool,
) -> bool {
    let fill = if focused {
        theme::ACCENT_FOCUS
    } else {
        theme::BG_CARD
    };
    let text_color = if focused {
        theme::TEXT_ON_ACCENT
    } else {
        theme::TEXT_PRIMARY
    };
    let stroke = if focused {
        Stroke::new(theme::STROKE_FOCUS, theme::TEXT_PRIMARY)
    } else {
        Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE)
    };

    let response = show_constant_frame(
        ui,
        fill,
        stroke,
        CornerRadius::same(theme::RADIUS_MD),
        Margin::symmetric(12, 6),
        |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                glyphs::action_badge(ui, active_glyphs, action, 20.0);
                ui.label(
                    RichText::new(label)
                        .strong()
                        .size(theme::FONT_BODY)
                        .color(text_color),
                );
            });
        },
    )
    .response;

    response.interact(Sense::click()).clicked()
}

fn power_button(ui: &mut egui::Ui, focused: bool) -> bool {
    let fill = if focused {
        theme::ACCENT_DANGER
    } else {
        theme::BG_CARD
    };
    let text_color = if focused {
        theme::TEXT_ON_ACCENT
    } else {
        theme::TEXT_PRIMARY
    };
    let icon_color = if focused {
        theme::TEXT_ON_ACCENT
    } else {
        theme::ACCENT_DANGER
    };
    let stroke = if focused {
        Stroke::new(theme::STROKE_FOCUS, theme::TEXT_PRIMARY)
    } else {
        Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE)
    };

    let response = show_constant_frame(
        ui,
        fill,
        stroke,
        CornerRadius::same(theme::RADIUS_MD),
        Margin::symmetric(12, 6),
        |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                draw_power_icon(ui, 16.0, icon_color);
                ui.label(
                    RichText::new("Power")
                        .strong()
                        .size(theme::FONT_BODY)
                        .color(text_color),
                );
            });
        },
    )
    .response;

    response.interact(Sense::click()).clicked()
}

fn draw_power_icon(ui: &mut egui::Ui, size: f32, color: Color32) {
    const SEGMENTS: usize = 12;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), Sense::hover());
    let painter = ui.painter();
    let center = rect.center();
    let r = size * 0.38;
    let stroke = Stroke::new(1.8, color);

    // Draw open power ring (leaving a gap at the top for the vertical stem).
    let start_angle = -std::f32::consts::FRAC_PI_2 + 0.55;
    let end_angle = std::f32::consts::TAU - std::f32::consts::FRAC_PI_2 - 0.55;
    let mut pts = Vec::with_capacity(SEGMENTS + 1);
    for i in 0..=SEGMENTS {
        #[expect(clippy::cast_precision_loss, reason = "SEGMENTS is 12")]
        let t = i as f32 / SEGMENTS as f32;
        let angle = start_angle + (end_angle - start_angle) * t;
        pts.push(egui::pos2(
            center.x + r * angle.cos(),
            center.y + r * angle.sin(),
        ));
    }
    painter.add(egui::Shape::line(pts, stroke));

    // Vertical stem at top center.
    painter.line_segment(
        [
            egui::pos2(center.x, center.y - r * 1.15),
            egui::pos2(center.x, center.y - r * 0.15),
        ],
        stroke,
    );
}
