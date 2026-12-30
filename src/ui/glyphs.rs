//! Styled console controller button badges (`PlayStation` vector shapes, Xbox pills, and
//! keyboard keycaps when no controller is connected).

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, RichText, Shape, Stroke, Vec2};

use crate::config::{BindableAction, ControllerButton};
use crate::input::{ButtonGlyphs, DetectedControllerType, PromptStyle};
use crate::ui::theme;

/// Paints a crisp console badge for a [`ControllerButton`] in the active `PlayStation`/Xbox style.
pub(crate) fn button_badge(
    ui: &mut egui::Ui,
    style: DetectedControllerType,
    button: ControllerButton,
    height: f32,
) {
    match button {
        ControllerButton::South
        | ControllerButton::East
        | ControllerButton::West
        | ControllerButton::North => draw_face_badge(ui, style, button, height),
        _ => draw_capsule_badge(ui, style, button, height),
    }
}

/// Paints a crisp console badge or keyboard keycap for a logical [`BindableAction`].
pub(crate) fn action_badge(
    ui: &mut egui::Ui,
    glyphs: ButtonGlyphs<'_>,
    action: BindableAction,
    height: f32,
) {
    if glyphs.prompt_style() == PromptStyle::Keyboard {
        keycap_pill(ui, ButtonGlyphs::keyboard_action_keycap(action), height);
    } else {
        button_badge(
            ui,
            glyphs.active_style(),
            glyphs.effective_button(action),
            height,
        );
    }
}

/// Renders a `[badge] Label` inline hint pair for footers, bars, and modals.
pub(crate) fn prompt_pair(
    ui: &mut egui::Ui,
    glyphs: ButtonGlyphs<'_>,
    action: BindableAction,
    label: &str,
    font_size: f32,
    text_color: Color32,
) {
    let badge_h = (font_size + 5.0).max(18.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        action_badge(ui, glyphs, action, badge_h);
        ui.label(RichText::new(label).size(font_size).color(text_color));
    });
}

/// Renders a `[button badge] Label` inline hint pair for fixed hardware buttons (e.g., `L2`, `R2`),
/// falling back to a keyboard keycap when no controller is connected.
pub(crate) fn button_or_key_prompt_pair(
    ui: &mut egui::Ui,
    glyphs: ButtonGlyphs<'_>,
    button: ControllerButton,
    keyboard_keycap: &str,
    label: &str,
    font_size: f32,
    text_color: Color32,
) {
    let badge_h = (font_size + 5.0).max(18.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if glyphs.is_keyboard() {
            keycap_pill(ui, keyboard_keycap, badge_h);
        } else {
            button_badge(ui, glyphs.active_style(), button, badge_h);
        }
        ui.label(RichText::new(label).size(font_size).color(text_color));
    });
}

/// Renders a neutral capsule badge for non-button controls (e.g. `"D-Pad"`, `"Arrows"`, `"◀/▶"`).
pub(crate) fn neutral_pill(ui: &mut egui::Ui, text: &str, height: f32) {
    let font_size = (height * 0.56).clamp(10.0, 14.0);
    #[expect(
        clippy::cast_precision_loss,
        reason = "pill text length is a tiny constant string"
    )]
    let width = (text.chars().count() as f32 * font_size * 0.66 + 14.0).max(height * 1.4);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::hover());
    let painter = ui.painter();
    let rounding = CornerRadius::same(5);
    painter.rect_filled(rect, rounding, theme::BG_CARD);
    painter.rect_stroke(
        rect,
        rounding,
        Stroke::new(1.0, theme::BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(font_size),
        theme::TEXT_SECONDARY,
    );
}

/// Renders a crisp keyboard keycap badge (e.g., `Enter`, `Esc`, `Tab`, `X`).
pub(crate) fn keycap_pill(ui: &mut egui::Ui, text: &str, height: f32) {
    let font_size = (height * 0.56).clamp(10.5, 14.0);
    #[expect(
        clippy::cast_precision_loss,
        reason = "keycap label is a short ASCII string"
    )]
    let width = (text.chars().count() as f32 * font_size * 0.66 + 14.0).max(height * 1.35);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::hover());
    let painter = ui.painter();
    let rounding = CornerRadius::same(5);

    painter.rect_filled(rect, rounding, Color32::from_rgb(18, 26, 36));
    painter.rect_stroke(
        rect,
        rounding,
        Stroke::new(1.3, theme::ACCENT_FOCUS),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(font_size),
        theme::TEXT_PRIMARY,
    );
}

fn draw_face_badge(
    ui: &mut egui::Ui,
    style: DetectedControllerType,
    button: ControllerButton,
    diameter: f32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(diameter), egui::Sense::hover());
    let painter = ui.painter();
    let center = rect.center();
    let radius = diameter * 0.5 - 0.5;

    let accent = match style {
        DetectedControllerType::PlayStation => match button {
            ControllerButton::South => theme::PS_CROSS,
            ControllerButton::East => theme::PS_CIRCLE,
            ControllerButton::West => theme::PS_SQUARE,
            _ => theme::PS_TRIANGLE,
        },
        DetectedControllerType::Xbox => match button {
            ControllerButton::South => theme::XBOX_A,
            ControllerButton::East => theme::XBOX_B,
            ControllerButton::West => theme::XBOX_X,
            _ => theme::XBOX_Y,
        },
    };

    painter.circle_filled(center, radius, Color32::from_rgb(16, 23, 32));
    painter.circle_stroke(center, radius, Stroke::new(1.6, accent));

    match style {
        DetectedControllerType::PlayStation => {
            let r = radius * 0.48;
            let stroke = Stroke::new((diameter * 0.09).clamp(1.4, 2.2), accent);
            match button {
                ControllerButton::South => {
                    painter.line_segment(
                        [
                            egui::pos2(center.x - r, center.y - r),
                            egui::pos2(center.x + r, center.y + r),
                        ],
                        stroke,
                    );
                    painter.line_segment(
                        [
                            egui::pos2(center.x + r, center.y - r),
                            egui::pos2(center.x - r, center.y + r),
                        ],
                        stroke,
                    );
                }
                ControllerButton::East => {
                    painter.circle_stroke(center, r * 1.05, stroke);
                }
                ControllerButton::West => {
                    let sq = egui::Rect::from_center_size(center, Vec2::splat(r * 1.9));
                    painter.rect_stroke(
                        sq,
                        CornerRadius::same(1),
                        stroke,
                        egui::StrokeKind::Middle,
                    );
                }
                _ => {
                    let top = egui::pos2(center.x, center.y - r * 1.1);
                    let bl = egui::pos2(center.x - r * 1.1, center.y + r * 0.85);
                    let br = egui::pos2(center.x + r * 1.1, center.y + r * 0.85);
                    painter.add(Shape::closed_line(vec![top, br, bl], stroke));
                }
            }
        }
        DetectedControllerType::Xbox => {
            let letter = match button {
                ControllerButton::South => "A",
                ControllerButton::East => "B",
                ControllerButton::West => "X",
                _ => "Y",
            };
            painter.text(
                center,
                Align2::CENTER_CENTER,
                letter,
                FontId::proportional((diameter * 0.62).clamp(10.0, 16.0)),
                accent,
            );
        }
    }
}

fn draw_capsule_badge(
    ui: &mut egui::Ui,
    style: DetectedControllerType,
    button: ControllerButton,
    height: f32,
) {
    let text = capsule_label(style, button);
    let font_size = (height * 0.56).clamp(10.0, 14.0);
    #[expect(
        clippy::cast_precision_loss,
        reason = "capsule label is at most 7 ASCII characters"
    )]
    let width = (text.len() as f32 * font_size * 0.66 + 14.0).max(height * 1.45);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::hover());
    let painter = ui.painter();
    let rounding = CornerRadius::same(5);

    painter.rect_filled(rect, rounding, Color32::from_rgb(16, 23, 32));
    painter.rect_stroke(
        rect,
        rounding,
        Stroke::new(1.3, theme::ACCENT_FOCUS),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(font_size),
        theme::TEXT_PRIMARY,
    );
}

const fn capsule_label(style: DetectedControllerType, button: ControllerButton) -> &'static str {
    match style {
        DetectedControllerType::PlayStation => match button {
            ControllerButton::LeftBumper => "L1",
            ControllerButton::RightBumper => "R1",
            ControllerButton::LeftTrigger => "L2",
            ControllerButton::RightTrigger => "R2",
            ControllerButton::Start => "Options",
            ControllerButton::Select => "Share",
            ControllerButton::LeftThumb => "L3",
            ControllerButton::RightThumb => "R3",
            _ => "",
        },
        DetectedControllerType::Xbox => match button {
            ControllerButton::LeftBumper => "LB",
            ControllerButton::RightBumper => "RB",
            ControllerButton::LeftTrigger => "LT",
            ControllerButton::RightTrigger => "RT",
            ControllerButton::Start => "Menu",
            ControllerButton::Select => "View",
            ControllerButton::LeftThumb => "L3",
            ControllerButton::RightThumb => "R3",
            _ => "",
        },
    }
}
