//! Fullscreen console Settings view (left 6-category rail + spacious right content pane).

use std::borrow::Cow;

use eframe::egui::{self, Align, CornerRadius, Margin, RichText, Sense, Stroke};

use crate::config::{BindableAction, ControllerButton, MAX_BITRATE_KBPS, MIN_BITRATE_KBPS};
use crate::input::ButtonGlyphs;
use crate::moonlight::health::HealthSeverity;
use crate::state::navigation::{
    FocusRegion, HostDetailItem, SettingsCategory, SettingsPane, SettingsSubPage,
    StreamingSettingRow,
};
use crate::state::{AppState, ConfirmAction, HostReachability, PendingConfirm};
use crate::ui::controls::{
    EmptyIcon, RowCtx, RowTone, action_row, empty_state_card, focusable_info_card, section_header,
    slider_row, status_row, stepper_row, toggle_row,
};
use crate::ui::{SettingsScrollKey, UiStringCache, glyphs, sidebar, system_sidebar, theme};

/// Renders the fullscreen console Settings view when [`FocusRegion::Settings`] is active.
#[expect(
    clippy::too_many_lines,
    reason = "lays out the 4 clipped fullscreen Settings regions (header, rail, content, footer) in one pass"
)]
pub(crate) fn show(ui: &mut egui::Ui, state: &mut AppState, ui_cache: &mut UiStringCache) {
    let FocusRegion::Settings { category, pane } = state.focus else {
        ui_cache.last_scrolled_settings = None;
        return;
    };

    let focused_content_idx = match pane {
        SettingsPane::Categories => None,
        SettingsPane::Content { index } => Some(index),
    };
    let scroll_key = SettingsScrollKey {
        category,
        sub_page: state.settings_sub_page,
        index: focused_content_idx,
    };
    let should_scroll = ui_cache.last_scrolled_settings != Some(scroll_key);
    ui_cache.last_scrolled_settings = Some(scroll_key);

    let row_ctx = RowCtx {
        focused_index: focused_content_idx,
        scroll_focused: should_scroll,
        performance_mode: state.config.performance_mode,
        confirm_pulse: ui_cache.confirm_pulse,
    };

    let screen_rect = ui.ctx().content_rect();
    let active_glyphs = state.glyphs();
    let right_stick_scroll_delta = ui_cache.right_stick_scroll_delta;
    let version_tag = ui_cache.version_tag();

    let mut select_category: Option<SettingsCategory> = None;
    let mut clicked_row: Option<usize> = None;
    let mut back_clicked = false;
    let mut close_clicked = false;

    egui::Area::new(egui::Id::unique("fullscreen_settings"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen_rect.min)
        .constrain_to(screen_rect)
        .show(ui.ctx(), |ui| {
            let (full_rect, _) = ui.allocate_exact_size(screen_rect.size(), Sense::hover());
            ui.painter()
                .rect_filled(full_rect, CornerRadius::ZERO, theme::BG_BASE);

            let header_h = theme::SETTINGS_HEADER_HEIGHT;
            let footer_h = theme::SETTINGS_FOOTER_HEIGHT;
            let rail_w = (full_rect.width() * 0.24).clamp(200.0, 280.0);

            let header_rect = egui::Rect::from_min_max(
                full_rect.min,
                egui::pos2(
                    full_rect.max.x,
                    (full_rect.min.y + header_h).min(full_rect.max.y),
                ),
            );
            let footer_rect = egui::Rect::from_min_max(
                egui::pos2(
                    full_rect.min.x,
                    (full_rect.max.y - footer_h).max(header_rect.max.y),
                ),
                full_rect.max,
            );
            let rail_rect = egui::Rect::from_min_max(
                egui::pos2(full_rect.min.x, header_rect.max.y),
                egui::pos2(
                    (full_rect.min.x + rail_w).min(full_rect.max.x),
                    footer_rect.min.y,
                ),
            );
            let content_rect = egui::Rect::from_min_max(
                egui::pos2(rail_rect.max.x, header_rect.max.y),
                egui::pos2(full_rect.max.x, footer_rect.min.y),
            );

            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(header_rect)
                    .layout(egui::Layout::top_down(Align::LEFT)),
                |ui| {
                    ui.set_clip_rect(header_rect);
                    if draw_settings_header(ui, category, active_glyphs) {
                        close_clicked = true;
                    }
                },
            );

            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(rail_rect)
                    .layout(egui::Layout::top_down(Align::LEFT)),
                |ui| {
                    ui.set_clip_rect(rail_rect);
                    if let Some(cat) = draw_category_rail(
                        ui,
                        rail_rect,
                        category,
                        pane == SettingsPane::Categories,
                        right_stick_scroll_delta,
                    ) {
                        select_category = Some(cat);
                    }
                },
            );

            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(content_rect)
                    .layout(egui::Layout::top_down(Align::LEFT)),
                |ui| {
                    ui.set_clip_rect(content_rect);
                    let (hit, back) = draw_content_pane(
                        ui,
                        content_rect,
                        category,
                        state,
                        row_ctx,
                        active_glyphs,
                        version_tag,
                        right_stick_scroll_delta,
                    );
                    if hit.is_some() {
                        clicked_row = hit;
                    }
                    if back {
                        back_clicked = true;
                    }
                },
            );

            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(footer_rect)
                    .layout(egui::Layout::top_down(Align::LEFT)),
                |ui| {
                    ui.set_clip_rect(footer_rect);
                    draw_settings_footer(ui, state, category, pane, active_glyphs);
                },
            );
        });

    if close_clicked {
        state.return_to_library();
    } else if back_clicked {
        state.settings_back();
    } else if let Some(next_cat) = select_category {
        state.open_settings_category(next_cat, SettingsPane::Content { index: 0 });
    } else if let Some(idx) = clicked_row {
        state.activate_settings_row(category, idx);
    }
}

fn draw_settings_header(
    ui: &mut egui::Ui,
    category: SettingsCategory,
    active_glyphs: ButtonGlyphs<'_>,
) -> bool {
    let mut close_clicked = false;
    egui::Frame::new()
        .fill(theme::BG_BAR)
        .stroke(Stroke::new(1.0, theme::BG_CARD))
        .inner_margin(Margin::symmetric(24, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Settings")
                        .strong()
                        .size(theme::FONT_HEADING)
                        .color(theme::TEXT_PRIMARY),
                );
                ui.add_space(10.0);
                ui.label(
                    RichText::new("•")
                        .strong()
                        .size(16.0)
                        .color(theme::ACCENT_FOCUS),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(category.label())
                        .strong()
                        .size(16.0)
                        .color(theme::ACCENT_FOCUS),
                );
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    // Parent layout is `right_to_left`, so items added first appear rightmost.
                    let close_resp = egui::Frame::new()
                        .fill(theme::BG_CARD)
                        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(12, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 7.0;
                                ui.label(
                                    RichText::new("Close")
                                        .strong()
                                        .size(14.0)
                                        .color(theme::TEXT_PRIMARY),
                                );
                                glyphs::action_badge(
                                    ui,
                                    active_glyphs,
                                    BindableAction::OpenSettings,
                                    19.0,
                                );
                            });
                        })
                        .response;
                    if close_resp.interact(Sense::click()).clicked() {
                        close_clicked = true;
                    }

                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        ui.label(
                            RichText::new("Category")
                                .size(13.5)
                                .color(theme::TEXT_SECONDARY),
                        );
                        if active_glyphs.is_keyboard() {
                            glyphs::keycap_pill(ui, "]", 18.0);
                            glyphs::keycap_pill(ui, "[", 18.0);
                        } else {
                            glyphs::button_badge(
                                ui,
                                active_glyphs.active_style(),
                                ControllerButton::RightBumper,
                                18.0,
                            );
                            glyphs::button_badge(
                                ui,
                                active_glyphs.active_style(),
                                ControllerButton::LeftBumper,
                                18.0,
                            );
                        }
                    });
                });
            });
        });
    close_clicked
}

fn draw_category_rail(
    ui: &mut egui::Ui,
    rail_rect: egui::Rect,
    active: SettingsCategory,
    rail_focused: bool,
    right_stick_scroll_delta: f32,
) -> Option<SettingsCategory> {
    let mut clicked = None;
    ui.painter()
        .rect_filled(rail_rect, CornerRadius::ZERO, theme::BG_OVERLAY);
    ui.painter().line_segment(
        [
            egui::pos2(rail_rect.max.x - 1.0, rail_rect.min.y),
            egui::pos2(rail_rect.max.x - 1.0, rail_rect.max.y),
        ],
        Stroke::new(1.0, theme::BG_CARD),
    );

    egui::Frame::new()
        .fill(egui::Color32::TRANSPARENT)
        .inner_margin(Margin::symmetric(12, 14))
        .show(ui, |ui| {
            let inner_w = (rail_rect.width() - 24.0).max(160.0);
            let inner_h = (rail_rect.height() - 28.0).max(120.0);
            ui.set_min_size(egui::vec2(inner_w, inner_h));
            ui.set_max_size(egui::vec2(inner_w, inner_h));

            egui::ScrollArea::vertical()
                .id_salt("settings_category_rail")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if rail_focused && right_stick_scroll_delta.abs() > 0.01 {
                        ui.scroll_with_delta(egui::vec2(0.0, right_stick_scroll_delta));
                    }
                    ui.vertical(|ui| {
                        ui.set_width((inner_w - 6.0).max(140.0));
                        for cat in SettingsCategory::ALL {
                            let is_active = cat == active;
                            let fill = if is_active && rail_focused {
                                theme::ACCENT_FOCUS
                            } else if is_active {
                                theme::BG_CARD_FOCUSED
                            } else {
                                theme::BG_CARD
                            };
                            let title_color = if is_active && rail_focused {
                                theme::TEXT_ON_ACCENT
                            } else if is_active {
                                theme::ACCENT_FOCUS
                            } else {
                                theme::TEXT_PRIMARY
                            };
                            let sub_color = if is_active && rail_focused {
                                theme::TEXT_ON_ACCENT
                            } else {
                                theme::TEXT_SECONDARY
                            };
                            let stroke = if is_active && rail_focused {
                                Stroke::new(2.0, theme::TEXT_PRIMARY)
                            } else if is_active {
                                Stroke::new(1.5, theme::ACCENT_FOCUS)
                            } else {
                                Stroke::new(1.0, theme::BORDER_SUBTLE)
                            };

                            let resp = crate::ui::controls::show_constant_frame(
                                ui,
                                fill,
                                stroke,
                                CornerRadius::same(8),
                                Margin::symmetric(12, 10),
                                |ui| {
                                    ui.vertical(|ui| {
                                        ui.set_width(ui.available_width());
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(cat.label())
                                                    .strong()
                                                    .size(15.5)
                                                    .color(title_color),
                                            )
                                            .truncate(),
                                        );
                                        ui.add_space(2.0);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(cat.description())
                                                    .size(12.5)
                                                    .color(sub_color),
                                            )
                                            .truncate(),
                                        );
                                    });
                                },
                            )
                            .response;
                            if resp.interact(Sense::click()).clicked() {
                                clicked = Some(cat);
                            }
                            ui.add_space(8.0);
                        }
                    });
                });
        });
    clicked
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal content-pane renderer passes immutable view context without wrapper allocations"
)]
fn draw_content_pane(
    ui: &mut egui::Ui,
    content_rect: egui::Rect,
    category: SettingsCategory,
    state: &AppState,
    row_ctx: RowCtx,
    active_glyphs: ButtonGlyphs<'_>,
    version_tag: &str,
    right_stick_scroll_delta: f32,
) -> (Option<usize>, bool) {
    let mut clicked = None;
    let mut back_clicked = false;

    egui::Frame::new()
        .fill(theme::BG_BASE)
        .inner_margin(Margin::symmetric(24, 16))
        .show(ui, |ui| {
            let inner_w = (content_rect.width() - 48.0).max(240.0);
            let inner_h = (content_rect.height() - 32.0).max(140.0);
            ui.set_min_size(egui::vec2(inner_w, inner_h));
            ui.set_max_size(egui::vec2(inner_w, inner_h));

            if let Some(sub_heading) = sub_page_heading(state) {
                if draw_sub_breadcrumb(ui, &sub_heading, active_glyphs) {
                    back_clicked = true;
                }
                ui.add_space(12.0);
            }

            let col_width = (inner_w - 14.0).clamp(220.0, 820.0);
            egui::ScrollArea::vertical()
                .id_salt(("settings_content_scroll", category, state.settings_sub_page))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if row_ctx.focused_index.is_some() && right_stick_scroll_delta.abs() > 0.01 {
                        ui.scroll_with_delta(egui::vec2(0.0, right_stick_scroll_delta));
                    }
                    ui.vertical(|ui| {
                        ui.set_width(col_width);
                        ui.set_max_width(col_width);

                        clicked = match state.settings_sub_page {
                            SettingsSubPage::AddHost => show_add_host_subpage(ui, state, row_ctx),
                            SettingsSubPage::HostDetail { host_index } => {
                                show_host_detail(ui, state, host_index, row_ctx)
                            }
                            SettingsSubPage::ControllerRemap => {
                                system_sidebar::show_controller_remap(ui, state, row_ctx)
                            }
                            SettingsSubPage::HotkeyDetail { action } => {
                                system_sidebar::show_hotkey_detail(ui, state, action, row_ctx)
                            }
                            SettingsSubPage::ControllerDetail => {
                                system_sidebar::show_controller_detail(ui, state, row_ctx)
                            }
                            SettingsSubPage::DeviceNetworkInfo => {
                                system_sidebar::show_device_network_info(ui, state, row_ctx)
                            }
                            SettingsSubPage::ResourceMonitor => {
                                system_sidebar::show_resource_monitor(ui, state, row_ctx)
                            }
                            SettingsSubPage::AudioTroubleshooting => {
                                system_sidebar::show_audio_troubleshooting(ui, state, row_ctx)
                            }
                            SettingsSubPage::StreamHealthCheck => {
                                show_stream_health_check_subpage(ui, state, row_ctx)
                            }
                            SettingsSubPage::LastStreamReport => {
                                show_last_stream_report_subpage(ui, state, row_ctx)
                            }
                            SettingsSubPage::AddonDetail { addon_index } => {
                                sidebar::show_addon_detail(ui, state, addon_index, row_ctx)
                            }
                            SettingsSubPage::None => match category {
                                SettingsCategory::Streaming => {
                                    show_streaming_pane(ui, state, row_ctx)
                                }
                                SettingsCategory::DisplayAndAudio => {
                                    system_sidebar::show_display_audio_pane(ui, state, row_ctx)
                                }
                                SettingsCategory::Network => {
                                    system_sidebar::show_network_pane(ui, state, row_ctx)
                                }
                                SettingsCategory::ControllersAndBluetooth => {
                                    system_sidebar::show_controllers_bt_pane(ui, state, row_ctx)
                                }
                                SettingsCategory::Addons => {
                                    sidebar::show_addons_root(ui, state, row_ctx)
                                }
                                SettingsCategory::System => system_sidebar::show_system_pane(
                                    ui,
                                    state,
                                    row_ctx,
                                    version_tag,
                                ),
                                SettingsCategory::Power => {
                                    system_sidebar::show_power_page(ui, state, row_ctx)
                                }
                            },
                        };
                        ui.add_space(12.0);
                    });
                });
        });

    (clicked, back_clicked)
}

fn sub_page_heading(state: &AppState) -> Option<Cow<'_, str>> {
    match state.settings_sub_page {
        SettingsSubPage::None => None,
        SettingsSubPage::AddHost => Some(Cow::Borrowed("Add Streaming PC")),
        SettingsSubPage::HostDetail { host_index } => Some(Cow::Borrowed(
            state
                .config
                .hosts
                .get(host_index)
                .map_or("Streaming Host", |h| h.name.as_str()),
        )),
        SettingsSubPage::ControllerRemap => match state.remap_profile_id.as_deref() {
            Some(key) => Some(Cow::Owned(format!(
                "Button Mappings • {}",
                state.remap_profile_display_name(key)
            ))),
            None => Some(Cow::Borrowed("Hotkeys & Button Remapping")),
        },
        SettingsSubPage::HotkeyDetail { action } => match state.remap_profile_id.as_deref() {
            Some(key) => Some(Cow::Owned(format!(
                "{} • {}",
                action.label(),
                state.remap_profile_display_name(key)
            ))),
            None => Some(Cow::Borrowed(action.label())),
        },
        SettingsSubPage::ControllerDetail => Some(Cow::Borrowed("Controller Settings")),
        SettingsSubPage::DeviceNetworkInfo => Some(Cow::Borrowed("Device IP & MAC Address")),
        SettingsSubPage::ResourceMonitor => Some(Cow::Borrowed("Resource Monitor")),
        SettingsSubPage::AudioTroubleshooting => Some(Cow::Borrowed("Audio Troubleshooting")),
        SettingsSubPage::StreamHealthCheck => Some(Cow::Borrowed("Stream Health Check")),
        SettingsSubPage::LastStreamReport => Some(Cow::Borrowed("Last Stream Report")),
        SettingsSubPage::AddonDetail { addon_index } => Some(Cow::Borrowed(
            state
                .installed_addons
                .get(addon_index)
                .map_or("Addon", |a| a.manifest.name.as_str()),
        )),
    }
}

fn draw_sub_breadcrumb(ui: &mut egui::Ui, heading: &str, active_glyphs: ButtonGlyphs<'_>) -> bool {
    let resp = egui::Frame::new()
        .fill(theme::BG_CARD)
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().min(820.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                glyphs::action_badge(ui, active_glyphs, BindableAction::Back, 20.0);
                ui.label(
                    RichText::new(heading)
                        .strong()
                        .size(16.5)
                        .color(theme::ACCENT_FOCUS),
                );
            });
        })
        .response;
    resp.interact(Sense::click()).clicked()
}

fn draw_settings_footer(
    ui: &mut egui::Ui,
    state: &AppState,
    category: SettingsCategory,
    pane: SettingsPane,
    active_glyphs: ButtonGlyphs<'_>,
) {
    let show_bt_unpair = category == SettingsCategory::ControllersAndBluetooth
        && state.settings_sub_page == SettingsSubPage::None
        && state.system_ui.bluetooth_devices_expanded
        && matches!(pane, SettingsPane::Content { .. });

    egui::Frame::new()
        .fill(theme::BG_BAR)
        .stroke(Stroke::new(theme::STROKE_THIN, theme::BG_CARD))
        .inner_margin(Margin::symmetric(theme::SAFE_MARGIN_X, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let nav = if active_glyphs.is_keyboard() {
                        "Arrows"
                    } else {
                        "D-Pad"
                    };
                    glyphs::neutral_pill(ui, nav, 19.0);
                    ui.label(
                        RichText::new("Navigate")
                            .size(theme::FONT_SMALL)
                            .color(theme::TEXT_SECONDARY),
                    );
                });
                if matches!(pane, SettingsPane::Content { .. }) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        glyphs::neutral_pill(ui, "◀/▶", 19.0);
                        ui.label(
                            RichText::new("Adjust")
                                .size(theme::FONT_SMALL)
                                .color(theme::TEXT_SECONDARY),
                        );
                    });
                }
                glyphs::prompt_pair(
                    ui,
                    active_glyphs,
                    BindableAction::Confirm,
                    "Select",
                    theme::FONT_SMALL,
                    theme::TEXT_SECONDARY,
                );
                if show_bt_unpair {
                    glyphs::prompt_pair(
                        ui,
                        active_glyphs,
                        BindableAction::ContextMenu,
                        "Unpair",
                        theme::FONT_SMALL,
                        theme::TEXT_SECONDARY,
                    );
                }
                glyphs::prompt_pair(
                    ui,
                    active_glyphs,
                    BindableAction::Back,
                    "Back",
                    theme::FONT_SMALL,
                    theme::TEXT_SECONDARY,
                );
                if !active_glyphs.is_keyboard() {
                    glyphs::prompt_pair(
                        ui,
                        active_glyphs,
                        BindableAction::OpenSettings,
                        "Close",
                        theme::FONT_SMALL,
                        theme::TEXT_SECONDARY,
                    );
                }
            });
        });
}

#[expect(
    clippy::too_many_lines,
    reason = "renders grouped Moonlight video, audio, input, and host rows cleanly in one pass"
)]
fn show_streaming_pane(ui: &mut egui::Ui, state: &AppState, ctx: RowCtx) -> Option<usize> {
    let rows = state.streaming_rows();
    let stream = state.config.stream;
    let display_mode = state.active_display_mode();
    let (res_w, res_h, res_fps) = stream.resolve_video_mode(display_mode);
    let mut clicked = None;

    for (idx, &row) in rows.iter().enumerate() {
        match row {
            StreamingSettingRow::AddHost => section_header(ui, "STREAMING PCS (HOSTS)"),
            StreamingSettingRow::Resolution => section_header(ui, "VIDEO"),
            StreamingSettingRow::AudioConfig => section_header(ui, "AUDIO"),
            StreamingSettingRow::QuitAppAfter => section_header(ui, "INPUT & SESSION"),
            StreamingSettingRow::StreamHealthPreChecks => section_header(ui, "STREAM HEALTH"),
            StreamingSettingRow::MoonlightBinary => section_header(ui, "ADVANCED"),
            _ => {}
        }

        let hit = match row {
            StreamingSettingRow::AddHost => {
                let sub: Cow<'_, str> = if state.discovered_hosts.is_empty() {
                    Cow::Borrowed("Choose a nearby PC automatically or enter an IP manually")
                } else {
                    let count = state.discovered_hosts.len();
                    let noun = if count == 1 { "PC" } else { "PCs" };
                    Cow::Owned(format!(
                        "{count} nearby {noun} found on LAN • Select to add & pair or enter manually"
                    ))
                };
                let hit = action_row(ui, ctx, idx, "+ Add Streaming PC", &sub, RowTone::Normal);
                if state.config.hosts.is_empty() {
                    ui.add_space(theme::ROW_GAP);
                    empty_state_card(
                        ui,
                        EmptyIcon::Host,
                        "No Streaming PCs Paired Yet",
                        "Select '+ Add Streaming PC' above to pick a nearby PC or enter an IP address.",
                        theme::ACCENT_FOCUS,
                    );
                }
                hit
            }
            StreamingSettingRow::Host(host_idx) => {
                let Some(host) = state.config.hosts.get(host_idx) else {
                    continue;
                };
                let reach = state
                    .host_status
                    .get(&host.id)
                    .copied()
                    .unwrap_or(HostReachability::Offline);
                let badge = match reach {
                    HostReachability::Online if state.unpaired_hosts.contains(&host.id) => {
                        Some(("UNPAIRED", theme::ACCENT_WARNING))
                    }
                    HostReachability::Online => Some(("ONLINE", theme::ACCENT_SUCCESS)),
                    HostReachability::Waking => Some(("WAKING", theme::ACCENT_WARNING)),
                    HostReachability::Unknown | HostReachability::Offline => {
                        Some(("OFFLINE", theme::ACCENT_MUTED))
                    }
                };
                status_row(
                    ui,
                    ctx,
                    idx,
                    &host.name,
                    &host.address,
                    badge,
                    RowTone::Normal,
                )
            }
            StreamingSettingRow::Resolution => {
                let sub = format!("Effective: {res_w}x{res_h}");
                stepper_row(ui, ctx, idx, "Resolution", &sub, stream.resolution.label())
            }
            StreamingSettingRow::CustomResolution => {
                let val = format!("{}x{}", stream.custom_width, stream.custom_height);
                action_row(
                    ui,
                    ctx,
                    idx,
                    "Custom Resolution",
                    &format!("Current: {val} — press Select to edit via keyboard"),
                    RowTone::Normal,
                )
            }
            StreamingSettingRow::FrameRate => {
                let sub = format!("Effective: {res_fps} FPS");
                stepper_row(ui, ctx, idx, "Frame Rate", &sub, stream.fps.label())
            }
            StreamingSettingRow::AutoBitrate => toggle_row(
                ui,
                ctx,
                idx,
                "Auto Bitrate",
                "Use Moonlight's recommended bitrate for current resolution & FPS",
                stream.auto_bitrate,
            ),
            StreamingSettingRow::Bitrate => {
                let kbps = stream.effective_bitrate_kbps_for(res_w, res_h, res_fps);
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "bitrate bounds fit cleanly in f32"
                )]
                let frac =
                    (kbps - MIN_BITRATE_KBPS) as f32 / (MAX_BITRATE_KBPS - MIN_BITRATE_KBPS) as f32;
                let label = if stream.auto_bitrate {
                    format!("{} Mbps (Auto)", kbps / 1000)
                } else {
                    format!("{} Mbps", kbps / 1000)
                };
                slider_row(ui, ctx, idx, "Video Bitrate", &label, frac)
            }
            StreamingSettingRow::VideoCodec => stepper_row(
                ui,
                ctx,
                idx,
                "Video Codec",
                "Preferred video compression format",
                stream.video_codec.label(),
            ),
            StreamingSettingRow::VideoDecoder => stepper_row(
                ui,
                ctx,
                idx,
                "Video Decoder",
                "Hardware VAAPI/NVDEC or software fallback",
                stream.video_decoder.label(),
            ),
            StreamingSettingRow::DisplayMode => stepper_row(
                ui,
                ctx,
                idx,
                "Display Mode",
                "Fullscreen, borderless desktop, or windowed",
                stream.display_mode.label(),
            ),
            StreamingSettingRow::Hdr => toggle_row(
                ui,
                ctx,
                idx,
                "HDR",
                "Stream 10-bit High Dynamic Range (requires HDR host & display)",
                stream.enable_hdr,
            ),
            StreamingSettingRow::Yuv444 => toggle_row(
                ui,
                ctx,
                idx,
                "YUV 4:4:4",
                "Full chroma color fidelity for crisp desktop text (higher bandwidth)",
                stream.enable_yuv444,
            ),
            StreamingSettingRow::Vsync => toggle_row(
                ui,
                ctx,
                idx,
                "V-Sync",
                "Prevent screen tearing at the cost of slight input latency",
                stream.enable_vsync,
            ),
            StreamingSettingRow::FramePacing => toggle_row(
                ui,
                ctx,
                idx,
                "Frame Pacing",
                "Smooth frame delivery timing to reduce micro-stutter",
                stream.frame_pacing,
            ),
            StreamingSettingRow::GameOptimizations => toggle_row(
                ui,
                ctx,
                idx,
                "Optimize Game Settings",
                "Let host adjust game resolution & graphics for streaming",
                stream.game_optimizations,
            ),
            StreamingSettingRow::PerformanceOverlay => toggle_row(
                ui,
                ctx,
                idx,
                "Performance Overlay",
                "Show real-time decode, network, and frame-drop statistics",
                stream.show_performance_overlay,
            ),
            StreamingSettingRow::AudioConfig => stepper_row(
                ui,
                ctx,
                idx,
                "Audio Channels",
                "Surround channel layout",
                stream.audio_config.label(),
            ),
            StreamingSettingRow::MuteHostSpeakers => toggle_row(
                ui,
                ctx,
                idx,
                "Mute Host PC Speakers",
                "Silence audio on the streaming PC while streaming",
                stream.mute_host_speakers,
            ),
            StreamingSettingRow::MuteOnFocusLoss => toggle_row(
                ui,
                ctx,
                idx,
                "Mute Audio on Focus Loss",
                "Mute stream audio when Moonlight is not the focused window",
                stream.mute_on_focus_loss,
            ),
            StreamingSettingRow::QuitAppAfter => toggle_row(
                ui,
                ctx,
                idx,
                "Quit App After Ending Stream",
                "Close the streamed app on the host PC when you disconnect",
                stream.quit_app_after,
            ),
            StreamingSettingRow::MultiController => toggle_row(
                ui,
                ctx,
                idx,
                "Multi-Controller Mode",
                "Allow multiple connected gamepads in co-op games",
                stream.multi_controller,
            ),
            StreamingSettingRow::SwapFaceButtons => toggle_row(
                ui,
                ctx,
                idx,
                "Swap A/B & X/Y Buttons",
                "Use Nintendo-style face button layout inside streams",
                stream.swap_face_buttons,
            ),
            StreamingSettingRow::CaptureSysKeys => stepper_row(
                ui,
                ctx,
                idx,
                "Capture System Shortcuts",
                "Send Alt+Tab and OS hotkeys to the host PC",
                stream.capture_sys_keys.label(),
            ),
            StreamingSettingRow::AbsoluteMouseMode => toggle_row(
                ui,
                ctx,
                idx,
                "Absolute Mouse Mode (Remote Desktop)",
                "Send absolute cursor coordinates instead of relative FPS mouse deltas",
                stream.absolute_mouse_mode,
            ),
            StreamingSettingRow::SwapMouseButtons => toggle_row(
                ui,
                ctx,
                idx,
                "Swap Mouse Buttons",
                "Swap left and right mouse click buttons",
                stream.swap_mouse_buttons,
            ),
            StreamingSettingRow::ReverseScrollDirection => toggle_row(
                ui,
                ctx,
                idx,
                "Reverse Scroll Direction",
                "Invert mouse wheel scrolling (natural scrolling)",
                stream.reverse_scroll_direction,
            ),
            StreamingSettingRow::TouchscreenTrackpad => toggle_row(
                ui,
                ctx,
                idx,
                "Touchscreen Trackpad Mode",
                "Treat touchscreen input as a relative laptop trackpad",
                stream.touchscreen_trackpad,
            ),
            StreamingSettingRow::BackgroundGamepad => toggle_row(
                ui,
                ctx,
                idx,
                "Background Gamepad Input",
                "Continue sending controller input when Moonlight loses focus",
                stream.background_gamepad,
            ),
            StreamingSettingRow::KeepAwake => toggle_row(
                ui,
                ctx,
                idx,
                "Keep Display Awake",
                "Prevent display sleep while a Moonlight stream is active",
                stream.keep_awake,
            ),
            StreamingSettingRow::StreamHealthPreChecks => toggle_row(
                ui,
                ctx,
                idx,
                "Pre-Stream Flight Checks",
                "Check display Hz vs. stream FPS, cached hardware decode, and compositor before launch",
                state.config.stream_health.pre_stream_checks,
            ),
            StreamingSettingRow::StreamHealthPreWarnings => toggle_row(
                ui,
                ctx,
                idx,
                "  ↳ Pre-Stream Warning Prompts",
                "Prompt before launching on critical mismatch (offers Match FPS & Launch or Launch Anyway)",
                state.config.stream_health.pre_stream_warning_prompts,
            ),
            StreamingSettingRow::StreamHealthPostAnalysis => toggle_row(
                ui,
                ctx,
                idx,
                "Post-Stream Telemetry Analysis",
                "Capture Moonlight logs via direct tmpfs fd (zero stream wakeups) and analyze after exit",
                state.config.stream_health.post_stream_analysis,
            ),
            StreamingSettingRow::StreamHealthPostAlerts => toggle_row(
                ui,
                ctx,
                idx,
                "  ↳ Post-Stream Issue Alerts",
                "Show a brief toast after exiting a stream if severe drops or pacing issues were detected",
                state.config.stream_health.post_stream_alerts,
            ),
            StreamingSettingRow::StreamHealthRunCheck => {
                let badge = if state.system_ui.stream_health_running {
                    Some(("RUNNING", theme::ACCENT_FOCUS))
                } else {
                    state.system_ui.last_flight_check.as_ref().map(|rep| {
                        let sev = rep.overall_severity();
                        (sev.badge_label(), health_severity_color(sev))
                    })
                };
                status_row(
                    ui,
                    ctx,
                    idx,
                    "Run Stream Health Check",
                    "Check display Hz, hardware decode, compositor health & short LAN jitter probe",
                    badge,
                    RowTone::Normal,
                )
            }
            StreamingSettingRow::StreamHealthViewLastReport => {
                let (sub, badge): (Cow<'_, str>, Option<(&str, egui::Color32)>) =
                    if let Some(rep) = state.system_ui.last_stream_report.as_ref() {
                        (
                            Cow::Owned(format!(
                                "Last session: {} on {} ({} FPS)",
                                rep.app_name, rep.host_name, rep.target_fps
                            )),
                            Some((
                                rep.overall.badge_label(),
                                health_severity_color(rep.overall),
                            )),
                        )
                    } else {
                        (
                            Cow::Borrowed("No stream session captured yet"),
                            Some(("EMPTY", theme::ACCENT_MUTED)),
                        )
                    };
                status_row(
                    ui,
                    ctx,
                    idx,
                    "View Last Stream Report",
                    &sub,
                    badge,
                    RowTone::Normal,
                )
            }
            StreamingSettingRow::MoonlightBinary => action_row(
                ui,
                ctx,
                idx,
                "Moonlight Executable",
                &state.resolved_moonlight_bin,
                RowTone::Normal,
            ),
            StreamingSettingRow::ResetDefaults => {
                let armed = state.pending_confirm
                    == Some(PendingConfirm::Inline(
                        ConfirmAction::ResetMoonlightDefaults,
                    ));
                if armed {
                    action_row(
                        ui,
                        ctx,
                        idx,
                        "Confirm Reset Moonlight Defaults?",
                        &format!(
                            "Press {} again to restore default Moonlight settings",
                            state.glyphs().confirm()
                        ),
                        RowTone::ConfirmArmed,
                    )
                } else {
                    action_row(
                        ui,
                        ctx,
                        idx,
                        "Reset Moonlight Defaults",
                        "Restore default video, audio, input, and executable settings",
                        RowTone::Danger,
                    )
                }
            }
        };

        if hit {
            clicked = Some(idx);
        }
        ui.add_space(8.0);
    }

    clicked
}

fn show_add_host_subpage(ui: &mut egui::Ui, state: &AppState, ctx: RowCtx) -> Option<usize> {
    let mut clicked = None;

    section_header(ui, "NEARBY PCS");
    if state.discovered_hosts.is_empty() {
        let (title, subtitle, accent) = if state.host_discovery_active {
            (
                "Searching for Nearby PCs...",
                "Listening for Sunshine / Moonlight hosts on your local network via mDNS",
                theme::ACCENT_FOCUS,
            )
        } else {
            (
                "No Nearby PCs Found",
                "Ensure Sunshine or Apollo is running on the same network, or enter an IP manually below",
                theme::TEXT_SECONDARY,
            )
        };
        empty_state_card(ui, EmptyIcon::Host, title, subtitle, accent);
        ui.add_space(10.0);
    } else {
        for (idx, host) in state.discovered_hosts.iter().enumerate() {
            let subtitle = host.mac_address.as_deref().map_or_else(
                || format!("{} • Select to add & pair", host.address),
                |mac| format!("{} • Wake-on-LAN ready ({mac})", host.address),
            );
            if status_row(
                ui,
                ctx,
                idx,
                &host.hostname,
                &subtitle,
                Some(("ADD & PAIR", theme::ACCENT_SUCCESS)),
                RowTone::Normal,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
        }
    }

    let manual_idx = state.discovered_hosts.len();
    section_header(ui, "MANUAL ENTRY");
    if action_row(
        ui,
        ctx,
        manual_idx,
        "Enter IP Address or Hostname Manually",
        "Type a LAN IP or hostname (for VLANs or networks where mDNS is blocked)",
        RowTone::Normal,
    ) {
        clicked = Some(manual_idx);
    }
    ui.add_space(8.0);

    let refresh_idx = manual_idx + 1;
    section_header(ui, "DISCOVERY");
    let refresh_sub = if state.host_discovery_active {
        "Scanning your local network for Moonlight / Sunshine hosts..."
    } else {
        "Scan local network again for Moonlight / Sunshine hosts"
    };
    let refresh_badge = state
        .host_discovery_active
        .then_some(("SCANNING", theme::ACCENT_FOCUS));
    if status_row(
        ui,
        ctx,
        refresh_idx,
        "Refresh Nearby PCs",
        refresh_sub,
        refresh_badge,
        RowTone::Normal,
    ) {
        clicked = Some(refresh_idx);
    }
    ui.add_space(8.0);

    clicked
}

fn show_host_detail(
    ui: &mut egui::Ui,
    state: &AppState,
    host_index: usize,
    ctx: RowCtx,
) -> Option<usize> {
    let host = state.config.hosts.get(host_index)?;
    let mut clicked = None;

    for (idx, item) in HostDetailItem::ALL.iter().enumerate() {
        let hit = match item {
            HostDetailItem::Pair => {
                let sub = if state.unpaired_hosts.contains(&host.id) {
                    format!("Not paired — show 4-digit PIN for {}", host.address)
                } else {
                    format!("Show 4-digit PIN to pair with {}", host.address)
                };
                action_row(ui, ctx, idx, "Pair PC", &sub, RowTone::Normal)
            }
            HostDetailItem::RefreshApps => action_row(
                ui,
                ctx,
                idx,
                "Refresh Apps",
                &format!("Fetch available games & apps from {}", host.name),
                RowTone::Normal,
            ),
            HostDetailItem::WakeWol => {
                let sub: Cow<'_, str> = host.mac_address.as_deref().map_or(
                    Cow::Borrowed("Set MAC address to enable remote wake"),
                    |m| Cow::Owned(format!("Send Wake-on-LAN signal to {m}")),
                );
                action_row(ui, ctx, idx, "Wake Host (WoL)", &sub, RowTone::Normal)
            }
            HostDetailItem::ShutdownHost => {
                let has_cmd = host
                    .shutdown_command
                    .as_deref()
                    .is_some_and(|c| !c.trim().is_empty());
                let sub = if has_cmd {
                    "Run remote shutdown command on this PC"
                } else {
                    "Configure a Remote Shutdown Command below to enable"
                };
                action_row(ui, ctx, idx, "Shut Down Host PC", sub, RowTone::Danger)
            }
            HostDetailItem::EditName => {
                action_row(ui, ctx, idx, "Host Name", &host.name, RowTone::Normal)
            }
            HostDetailItem::EditAddress => action_row(
                ui,
                ctx,
                idx,
                "IP / Hostname",
                &host.address,
                RowTone::Normal,
            ),
            HostDetailItem::EditMac => action_row(
                ui,
                ctx,
                idx,
                "MAC Address (WoL)",
                host.mac_address.as_deref().unwrap_or("Not configured"),
                RowTone::Normal,
            ),
            HostDetailItem::AutoWolOnBoot => toggle_row(
                ui,
                ctx,
                idx,
                "Auto-Wake on Boot",
                "Wake this PC automatically when the console starts",
                host.auto_wol_on_boot,
            ),
            HostDetailItem::EditShutdownCommand => action_row(
                ui,
                ctx,
                idx,
                "Remote Shutdown Command",
                host.shutdown_command
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Not set — e.g. ssh user@host \"shutdown /s /t 0\""),
                RowTone::Normal,
            ),
            HostDetailItem::RemoveHost => action_row(
                ui,
                ctx,
                idx,
                "Remove Host",
                "Delete this streaming PC from the launcher",
                RowTone::Danger,
            ),
        };

        if hit {
            clicked = Some(idx);
        }
        ui.add_space(8.0);
    }

    clicked
}

const fn health_severity_color(severity: HealthSeverity) -> egui::Color32 {
    match severity {
        HealthSeverity::Healthy => theme::ACCENT_SUCCESS,
        HealthSeverity::Info => theme::ACCENT_FOCUS,
        HealthSeverity::Warning => theme::ACCENT_WARNING,
        HealthSeverity::Critical => theme::ACCENT_DANGER,
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "renders Layer 1 summary card, diagnostic check cards, optional Match FPS button, and rerun button"
)]
fn show_stream_health_check_subpage(
    ui: &mut egui::Ui,
    state: &AppState,
    ctx: RowCtx,
) -> Option<usize> {
    let mut clicked = None;
    let mut idx = 0;

    section_header(ui, "PRE-STREAM FLIGHT CHECK (LAYER 1)");
    if let Some(report) = state.system_ui.last_flight_check.as_ref() {
        let (crit, warn, ok) = report.summary_counts();
        let status_summary = if state.system_ui.stream_health_running {
            "Re-running checks & LAN jitter probe...".to_owned()
        } else {
            format!("{ok} OK • {warn} warning(s) • {crit} critical")
        };
        let hz_label = report
            .display_hz
            .map_or_else(|| "Unknown".to_owned(), |hz| format!("{hz:.3} Hz"));
        let fps_label = format!("{} FPS", report.target_fps);
        if focusable_info_card(
            ui,
            ctx,
            idx,
            "Flight Check Summary",
            &[
                ("Overall", report.overall_severity().badge_label()),
                ("Status", status_summary.as_str()),
                ("Client Display", hz_label.as_str()),
                ("Moonlight Target", fps_label.as_str()),
                ("Codec", report.codec.label()),
            ],
        ) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;

        section_header(ui, "CHECK DETAILS");
        for finding in &report.findings {
            let sub = finding.suggestion.as_deref().map_or_else(
                || finding.summary.clone(),
                |sug| format!("{} — Fix: {sug}", finding.summary),
            );
            let badge = (
                finding.severity.badge_label(),
                health_severity_color(finding.severity),
            );
            if status_row(
                ui,
                ctx,
                idx,
                &finding.category,
                &sub,
                Some(badge),
                RowTone::Normal,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;
        }
    } else {
        let msg = if state.system_ui.stream_health_running {
            "Checking display Hz, VA-API decode, compositor outputs & LAN jitter..."
        } else {
            "Press Run Health Check below to inspect your streaming pipeline."
        };
        if focusable_info_card(ui, ctx, idx, "Stream Health Check", &[("Status", msg)]) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;
    }

    section_header(ui, "ACTIONS");
    if let Some(fps) = state
        .system_ui
        .last_flight_check
        .as_ref()
        .and_then(|r| r.suggested_match_fps)
    {
        if action_row(
            ui,
            ctx,
            idx,
            "Set Stream FPS to Match Display",
            &format!(
                "Updates Moonlight Frame Rate to {} and re-checks pacing",
                fps.label()
            ),
            RowTone::Normal,
        ) {
            clicked = Some(idx);
        }
        ui.add_space(8.0);
        idx += 1;
    }

    let rerun_sub = if state.system_ui.stream_health_running {
        "Check in progress — probing display, VA-API & LAN jitter..."
    } else {
        "Re-run display Hz, VA-API decode, compositor & ~25-sample LAN jitter checks"
    };
    if action_row(
        ui,
        ctx,
        idx,
        "Run Health Check Again",
        rerun_sub,
        RowTone::Normal,
    ) {
        clicked = Some(idx);
    }

    clicked
}

#[expect(
    clippy::too_many_lines,
    reason = "renders Layer 2 session summary, parsed Moonlight metrics, diagnosis cards, and action button in one pass"
)]
fn show_last_stream_report_subpage(
    ui: &mut egui::Ui,
    state: &AppState,
    ctx: RowCtx,
) -> Option<usize> {
    let mut clicked = None;
    let mut idx = 0;

    section_header(ui, "POST-STREAM TELEMETRY ANALYSIS (LAYER 2)");
    if let Some(report) = state.system_ui.last_stream_report.as_ref() {
        let hz_label = report
            .display_hz
            .map_or_else(|| "Unknown".to_owned(), |hz| format!("{hz:.3} Hz"));
        let fps_label = format!("{} FPS", report.target_fps);
        let report_path = report.report_path.as_deref().unwrap_or("Not saved to disk");
        if focusable_info_card(
            ui,
            ctx,
            idx,
            &format!("{} — {}", report.app_name, report.host_name),
            &[
                ("Overall", report.overall.badge_label()),
                ("Target FPS", fps_label.as_str()),
                ("Client Display", hz_label.as_str()),
                ("Codec", report.codec.label()),
                ("Saved Report", report_path),
            ],
        ) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;

        if let Some(s) = report.stats.as_ref() {
            let fps_line = format!(
                "In {} / Dec {} / Ren {} FPS",
                s.incoming_fps
                    .map_or_else(|| "--".to_owned(), |v| format!("{v:.1}")),
                s.decoding_fps
                    .map_or_else(|| "--".to_owned(), |v| format!("{v:.1}")),
                s.rendering_fps
                    .map_or_else(|| "--".to_owned(), |v| format!("{v:.1}")),
            );
            let net_line = format!(
                "{} (±{} ms) • Net drops {} • Jitter drops {}",
                s.avg_net_latency_ms
                    .map_or_else(|| "--".to_owned(), |v| format!("{v:.1} ms")),
                s.net_variance_ms
                    .map_or_else(|| "--".to_owned(), |v| format!("{v:.1}")),
                s.network_drops_pct
                    .map_or_else(|| "--".to_owned(), |v| format!("{v:.2}%")),
                s.jitter_drops_pct
                    .map_or_else(|| "--".to_owned(), |v| format!("{v:.2}%")),
            );
            let timing_line = format!(
                "Decode {} • Queue {} • Render {}",
                s.avg_decode_ms
                    .map_or_else(|| "--".to_owned(), |v| format!("{v:.2} ms")),
                s.avg_frame_queue_ms
                    .map_or_else(|| "--".to_owned(), |v| format!("{v:.2} ms")),
                s.avg_render_ms
                    .map_or_else(|| "--".to_owned(), |v| format!("{v:.2} ms")),
            );
            let host_line = match (
                s.host_latency_min_ms,
                s.host_latency_max_ms,
                s.host_latency_avg_ms,
            ) {
                (Some(min), Some(max), Some(avg)) => {
                    format!("{min:.1} / {max:.1} / {avg:.1} ms (min/max/avg)")
                }
                _ => "Unavailable".to_owned(),
            };
            let warn_line = format!(
                "Present timeouts: {} • Unrecoverable: {} • SW decode: {}",
                report.warnings.presentation_wait_timeouts,
                report.warnings.unrecoverable_frames,
                if report.warnings.software_decoder_detected {
                    "Yes"
                } else {
                    "No"
                },
            );
            if focusable_info_card(
                ui,
                ctx,
                idx,
                "Moonlight Session Metrics",
                &[
                    ("Frame Rates", fps_line.as_str()),
                    ("Network", net_line.as_str()),
                    ("Client Pipeline", timing_line.as_str()),
                    ("Host Processing", host_line.as_str()),
                    ("Session Warnings", warn_line.as_str()),
                ],
            ) {
                clicked = Some(idx);
            }
            ui.add_space(10.0);
            idx += 1;
        }

        section_header(ui, "DIAGNOSIS & SUGGESTED FIXES");
        for finding in &report.findings {
            let sub = finding.suggestion.as_deref().map_or_else(
                || finding.summary.clone(),
                |sug| format!("{} — Fix: {sug}", finding.summary),
            );
            let badge = (
                finding.severity.badge_label(),
                health_severity_color(finding.severity),
            );
            if status_row(
                ui,
                ctx,
                idx,
                &finding.category,
                &sub,
                Some(badge),
                RowTone::Normal,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;
        }
    } else {
        let hint = if state.config.stream_health.post_stream_analysis {
            "Launch and exit a Moonlight stream to capture and analyze session telemetry automatically."
        } else {
            "Post-Stream Telemetry Analysis is currently OFF — turn it ON under Stream Health to capture future sessions."
        };
        if focusable_info_card(
            ui,
            ctx,
            idx,
            "No Stream Session Captured Yet",
            &[("Status", hint)],
        ) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;
    }

    section_header(ui, "ACTIONS");
    if action_row(
        ui,
        ctx,
        idx,
        "Run Stream Health Check",
        "Run Layer 1 pre-stream flight check (display Hz, hardware decode & LAN jitter)",
        RowTone::Normal,
    ) {
        clicked = Some(idx);
    }

    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppConfig, GlyphStyle};
    use crate::system::updater;

    fn collect_text_positions(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Pos2)> {
        fn walk(shape: &egui::epaint::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::epaint::Shape::Text(t) => {
                    out.push((t.galley.text().to_owned(), t.pos));
                }
                egui::epaint::Shape::Vec(children) => {
                    for child in children {
                        walk(child, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn settings_system_shows_version_and_header_order_left_to_right() {
        let mut cfg = AppConfig::default();
        cfg.controller.glyph_style = GlyphStyle::PlayStation;
        let mut state = AppState::new(cfg);
        state.open_settings_category(SettingsCategory::System, SettingsPane::Content { index: 0 });
        let mut ui_cache = UiStringCache::default();

        let egui_ctx = egui::Context::default();
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };

        // Run two frames so ScrollArea and layout settle identically to live rendering.
        for _ in 0..2 {
            let mut out = egui_ctx.run_ui(raw_input.clone(), |ui| {
                show(ui, &mut state, &mut ui_cache);
            });
            out.textures_delta.clear();
        }

        let mut out = egui_ctx.run_ui(raw_input, |ui| {
            show(ui, &mut state, &mut ui_cache);
        });
        out.textures_delta.clear();

        let texts = collect_text_positions(&out.shapes);
        let version_tag = updater::current_version().to_tag();

        // Top header bar (y < 56.0) must render `[L1] [R1] Category` then `[Options] Close`.
        let header_pos = |needle: &str| {
            texts
                .iter()
                .find(|(s, p)| s == needle && p.y < 56.0)
                .map_or_else(
                    || panic!("missing header label {needle:?} in {texts:?}"),
                    |(_, p)| *p,
                )
        };
        let l1 = header_pos("L1");
        let r1 = header_pos("R1");
        let cat = header_pos("Category");
        let opts = header_pos("Options");
        let close = header_pos("Close");
        assert!(
            l1.x < r1.x && r1.x < cat.x && cat.x < opts.x && opts.x < close.x,
            "header order must be L1 < R1 < Category < Options < Close, got L1={l1:?} R1={r1:?} Cat={cat:?} Opts={opts:?} Close={close:?}"
        );

        // System pane must visibly render the Version card + Performance + Language + Country
        // on screen (all inside y in 56..676) without Giant stretched rows pushing them off.
        let content_pos = |needle: &str| {
            texts
                .iter()
                .find(|(s, p)| s == needle && p.x > 200.0 && p.y >= 56.0 && p.y <= 676.0)
                .map_or_else(
                    || panic!("missing visible System label {needle:?} in {texts:?}"),
                    |(_, p)| *p,
                )
        };
        let ver_y = content_pos(&version_tag).y;
        let perf_y = content_pos("Performance Mode").y;
        let lang_y = content_pos("Language").y;
        let country_y = content_pos("Country / Region").y;
        assert!(
            ver_y < perf_y && perf_y < lang_y && lang_y < country_y,
            "System rows must stack cleanly top-to-bottom: version={ver_y}, perf={perf_y}, lang={lang_y}, country={country_y}"
        );
    }
}
