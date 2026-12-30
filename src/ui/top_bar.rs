//! Top status bar displaying brand, selectable gamepad chips, icons, battery, clock, and buttons.

use std::time::Instant;

use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Sense, Stroke};

use crate::config::BindableAction;
use crate::input::ButtonGlyphs;
use crate::state::navigation::{FocusRegion, TopBarButton};
use crate::state::{AppState, TopBarControllerEntry};
use crate::system::power::BatteryInfo;
use crate::ui::controls::{badge_pill, show_constant_frame};
use crate::ui::status_icons::{NetworkIconKind, StatusIconKind, classify_network_label};
use crate::ui::{UiStringCache, glyphs, theme};

const STATUS_ICON_SIZE: f32 = 18.0;
const CHARGING_ICON_SIZE: f32 = 14.0;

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
    let controllers = state.top_bar_controllers();
    ui_cache.topbar_gamepad_rects.clear();
    let mut clicked_gamepad: Option<usize> = None;
    let mut settings_clicked = false;
    let mut power_clicked = false;

    egui::Panel::top("top_status_bar")
        .frame(bar_frame)
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                // Left: Brand + selectable connected gamepad chips.
                ui.label(
                    RichText::new("DOCKED")
                        .strong()
                        .size(theme::FONT_TILE_TITLE)
                        .color(theme::TEXT_PRIMARY),
                );
                ui.add_space(12.0);

                if controllers.is_empty() {
                    badge_pill(ui, "PAD: NONE", theme::ACCENT_MUTED, false);
                } else {
                    for (idx, ctrl) in controllers.iter().enumerate() {
                        if idx > 0 {
                            ui.add_space(6.0);
                        }
                        let focused =
                            state.focus == FocusRegion::TopBar(TopBarButton::Gamepad(idx));
                        let (clicked, rect) = gamepad_chip_button(ui, ctrl, focused, ui_cache);
                        ui_cache
                            .topbar_gamepad_rects
                            .push((ctrl.profile_key.clone(), rect));
                        if clicked {
                            clicked_gamepad = Some(idx);
                        }
                    }
                }

                // Right: Quick-access buttons + hardware icon indicators + clock on one baseline.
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
                    draw_status_indicators(ui, state, ui_cache);
                });
            });
        });

    if let Some(idx) = clicked_gamepad {
        state.open_topbar_gamepad_menu(idx);
    } else if power_clicked {
        state.open_power_menu();
    } else if settings_clicked {
        state.toggle_settings();
    }
}

fn gamepad_chip_button(
    ui: &mut egui::Ui,
    ctrl: &TopBarControllerEntry,
    focused: bool,
    ui_cache: &mut UiStringCache,
) -> (bool, egui::Rect) {
    let accent = gamepad_accent_color(ctrl);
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
        Stroke::new(theme::STROKE_THIN, accent)
    };
    let slot_num = ctrl.player_slot + 1;
    ui_cache.scratch_buf.clear();
    if let Some(pct) = ctrl.battery_percent {
        use std::fmt::Write as _;
        let _ = write!(&mut ui_cache.scratch_buf, "P{slot_num} • {pct}%");
    } else {
        use std::fmt::Write as _;
        let _ = write!(&mut ui_cache.scratch_buf, "P{slot_num}");
    }

    let response = show_constant_frame(
        ui,
        fill,
        stroke,
        CornerRadius::same(theme::RADIUS_MD),
        Margin::symmetric(10, 5),
        |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if let Some([r, g, b]) = ctrl.color_rgb {
                    let dot_color = Color32::from_rgb(r, g, b);
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), Sense::hover());
                    ui.painter().circle_filled(rect.center(), 4.0, dot_color);
                }
                ui.label(
                    RichText::new(ui_cache.scratch_buf.as_str())
                        .strong()
                        .size(theme::FONT_CAPTION)
                        .color(text_color),
                );
                if ctrl.charging {
                    let bolt_tint = if focused {
                        theme::TEXT_ON_ACCENT
                    } else {
                        theme::ACCENT_SUCCESS
                    };
                    ui_cache
                        .status_icons
                        .draw(ui, StatusIconKind::Charging, 13.0, bolt_tint);
                }
            });
        },
    )
    .response;

    let rect = response.rect;
    let clicked = response
        .interact(Sense::click())
        .on_hover_text(&ctrl.display_name)
        .clicked();
    (clicked, rect)
}

const fn gamepad_accent_color(ctrl: &TopBarControllerEntry) -> Color32 {
    if ctrl.charging {
        return theme::ACCENT_SUCCESS;
    }
    match ctrl.battery_percent {
        Some(p) if p <= 10 => theme::ACCENT_DANGER,
        Some(p) if p <= 25 => theme::ACCENT_WARNING,
        _ => theme::ACCENT_SUCCESS,
    }
}

fn draw_status_indicators(ui: &mut egui::Ui, state: &AppState, ui_cache: &mut UiStringCache) {
    let status_frame = egui::Frame::new()
        .fill(theme::BG_CARD)
        .stroke(Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(theme::RADIUS_MD))
        .inner_margin(Margin::symmetric(12, 6));

    status_frame.show(ui, |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;

            let clock = ui_cache.clock_text();
            ui.label(
                RichText::new(clock)
                    .strong()
                    .size(theme::FONT_BODY)
                    .color(theme::TEXT_PRIMARY),
            );

            // Subtle vertical divider separating clock from hardware status icons.
            ui.add_space(10.0);
            let (sep_rect, _) = ui.allocate_exact_size(egui::vec2(1.0, 16.0), Sense::hover());
            ui.painter()
                .rect_filled(sep_rect, CornerRadius::ZERO, theme::BORDER_SUBTLE);
            ui.add_space(10.0);

            // Laptop battery: percentage only, plus charging bolt icon only while charging.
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
                if battery.charging {
                    ui.add_space(2.0);
                    ui_cache
                        .status_icons
                        .draw(ui, StatusIconKind::Charging, CHARGING_ICON_SIZE, bat_color)
                        .on_hover_text("Charging");
                }
                ui.add_space(10.0);
            }

            // Bluetooth icon (never spelled out as "BT ON" / "BT OFF").
            if let Some(bt_on) = state.status.bluetooth_powered {
                let scanning_active = state.system_ui.bluetooth_scanning
                    || state
                        .bluetooth_pairing_window_remaining(Instant::now())
                        .is_some()
                    || (state.status.connected_gamepads == 0 && state.system_ui.bluetooth_hunting);
                let (icon_kind, bt_color, tooltip) = if scanning_active {
                    (
                        StatusIconKind::BluetoothScanning,
                        theme::ACCENT_FOCUS,
                        "Bluetooth: Discovering",
                    )
                } else if bt_on {
                    (
                        StatusIconKind::BluetoothOn,
                        theme::TEXT_SECONDARY,
                        "Bluetooth: On",
                    )
                } else {
                    (
                        StatusIconKind::BluetoothOff,
                        theme::ACCENT_MUTED,
                        "Bluetooth: Off",
                    )
                };
                ui_cache
                    .status_icons
                    .draw(ui, icon_kind, STATUS_ICON_SIZE, bt_color)
                    .on_hover_text(tooltip);
                ui.add_space(10.0);
            }

            // Network icon (Windows-style Wi-Fi / Ethernet / Offline icon instead of spelled-out text).
            let (net_icon, net_color) = match classify_network_label(&state.status.network_label) {
                NetworkIconKind::Wifi => (StatusIconKind::Wifi, theme::ACCENT_SUCCESS),
                NetworkIconKind::Ethernet => (StatusIconKind::Ethernet, theme::ACCENT_SUCCESS),
                NetworkIconKind::Offline => (StatusIconKind::Offline, theme::ACCENT_MUTED),
            };
            ui_cache
                .status_icons
                .draw(ui, net_icon, STATUS_ICON_SIZE, net_color)
                .on_hover_text(&state.status.network_label);
        });
    });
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
    let mut pts = [egui::Pos2::ZERO; SEGMENTS + 1];
    for (i, pt) in pts.iter_mut().enumerate() {
        #[expect(clippy::cast_precision_loss, reason = "SEGMENTS is 12")]
        let t = i as f32 / SEGMENTS as f32;
        let angle = start_angle + (end_angle - start_angle) * t;
        *pt = egui::pos2(center.x + r * angle.cos(), center.y + r * angle.sin());
    }
    for pair in pts.windows(2) {
        painter.line_segment([pair[0], pair[1]], stroke);
    }

    // Vertical stem at top center.
    painter.line_segment(
        [
            egui::pos2(center.x, center.y - r * 1.15),
            egui::pos2(center.x, center.y - r * 0.15),
        ],
        stroke,
    );
}
