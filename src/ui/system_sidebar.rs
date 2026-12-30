//! Settings content panes for Display & Audio, Network, Controllers & Bluetooth, System, and Power.

use std::borrow::Cow;
use std::time::Instant;

use eframe::egui;

use crate::config::{
    HotkeyAction, HotkeyBinding, HotkeyGroup, format_controller_color, player_slot_color,
};
use crate::input::format_hotkey_binding;
use crate::state::navigation::{
    ControllerDetailItem, ControllerRemapItem, PowerMenuItem, SystemSettingRow,
};
use crate::state::{AppState, ConfirmAction, PendingConfirm};
use crate::system::ToolResult;
use crate::system::audio::DiagnosticSeverity;
use crate::system::power::PowerAction;
use crate::system::resources::{format_bytes_binary, format_freq_mhz, format_uptime};
use crate::ui::controls::{
    EmptyIcon, RowCtx, RowTone, action_row, color_stepper_row, compact_button_row, dropdown_row,
    empty_state_card, focusable_info_card, focusable_meter_card, nested_dropdown_container,
    section_header, slider_row, status_row, status_row_with_swatch, stepper_row, sub_item_row,
    toggle_row,
};
use crate::ui::theme;

const SUB_ROW_ESTIMATED_HEIGHT: f32 = 49.0;
const VIEWPORT_CULL_MARGIN: f32 = 140.0;
const LIST_CULL_THRESHOLD: usize = 10;

fn should_cull_sub_row(
    ui: &egui::Ui,
    ctx: RowCtx,
    row_idx: usize,
    total_items: usize,
    estimated_height: f32,
) -> bool {
    if total_items <= LIST_CULL_THRESHOLD || ctx.is_focused(row_idx) {
        return false;
    }
    let next_rect = egui::Rect::from_min_size(
        ui.cursor().min,
        egui::vec2(ui.available_width(), estimated_height),
    );
    !ui.clip_rect()
        .expand(VIEWPORT_CULL_MARGIN)
        .intersects(next_rect)
}

/// Renders `Settings -> Display & Audio`.
#[expect(
    clippy::too_many_lines,
    reason = "renders grouped Audio and Display controls in a single sequential pass"
)]
pub(crate) fn show_display_audio_pane(
    ui: &mut egui::Ui,
    state: &AppState,
    ctx: RowCtx,
) -> Option<usize> {
    let mut clicked = None;
    let mut idx = 0;

    section_header(ui, "AUDIO");
    match &state.system_ui.audio {
        ToolResult::Unavailable(msg) | ToolResult::Error(msg) => {
            if action_row(
                ui,
                ctx,
                idx,
                "Audio Controls Unavailable",
                msg,
                RowTone::Normal,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;

            if action_row(
                ui,
                ctx,
                idx,
                "Refresh Audio Devices",
                "Re-scan PipeWire / WirePlumber audio outputs",
                RowTone::Normal,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;

            if action_row(
                ui,
                ctx,
                idx,
                "Run Audio Diagnostics",
                "Inspect PipeWire, WirePlumber, ALSA/HDMI status, and recovery tools",
                RowTone::Normal,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;
        }
        ToolResult::Available(snap) => {
            let (vol_label, vol_frac): (Cow<'_, str>, f32) =
                snap.volume.map_or((Cow::Borrowed("Unknown"), 0.0), |v| {
                    let frac = f32::from(v.percent.min(100)) / 100.0;
                    if v.muted {
                        (Cow::Owned(format!("{}% (Muted)", v.percent)), frac)
                    } else {
                        (Cow::Owned(format!("{}%", v.percent)), frac)
                    }
                });
            if slider_row(ui, ctx, idx, "Volume", &vol_label, vol_frac) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;

            let is_muted = snap.volume.is_some_and(|v| v.muted);
            if toggle_row(
                ui,
                ctx,
                idx,
                "Mute",
                "Silence system audio output",
                is_muted,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;

            if action_row(
                ui,
                ctx,
                idx,
                "Test Audio",
                "Play a single tone to confirm the active audio output",
                RowTone::Normal,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;

            nested_dropdown_container(ui, 16.0, |ui| {
                ui.label(
                    egui::RichText::new("OUTPUT DEVICES")
                        .strong()
                        .size(11.0)
                        .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(4.0);
                if snap.sinks.is_empty() {
                    if focusable_info_card(
                        ui,
                        ctx,
                        idx,
                        "No Audio Output Devices Found",
                        &[(
                            "Hint",
                            "Use Refresh Audio Devices or Run Audio Diagnostics below",
                        )],
                    ) {
                        clicked = Some(idx);
                    }
                    idx += 1;
                } else {
                    for (sink_pos, sink) in snap.sinks.iter().enumerate() {
                        let (sub, badge) = if sink.is_default {
                            (
                                "Active audio output",
                                Some(("DEFAULT", theme::ACCENT_SUCCESS)),
                            )
                        } else {
                            ("Select as default audio output", None)
                        };
                        if sub_item_row(ui, ctx, idx, &sink.name, sub, badge, RowTone::Normal) {
                            clicked = Some(idx);
                        }
                        if sink_pos + 1 < snap.sinks.len() {
                            ui.add_space(5.0);
                        }
                        idx += 1;
                    }
                }
            });
            ui.add_space(8.0);

            if action_row(
                ui,
                ctx,
                idx,
                "Refresh Audio Devices",
                "Re-scan PipeWire / WirePlumber audio outputs",
                RowTone::Normal,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;

            if action_row(
                ui,
                ctx,
                idx,
                "Run Audio Diagnostics",
                "Check PipeWire, WirePlumber, ALSA/HDMI status, and recovery tools",
                RowTone::Normal,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;
        }
    }

    section_header(ui, "DISPLAY");
    if stepper_row(
        ui,
        ctx,
        idx,
        "UI Scale",
        "Adjust 10-foot interface size",
        state.config.ui_scale.label(),
    ) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    if let Some(brightness) = state.system_ui.brightness_percent {
        let label = format!("{brightness}%");
        let frac = f32::from(brightness) / 100.0;
        if slider_row(ui, ctx, idx, "Screen Brightness", &label, frac) {
            clicked = Some(idx);
        }
        ui.add_space(8.0);
        idx += 1;
    }

    match &state.system_ui.display_outputs {
        ToolResult::Unavailable(msg) | ToolResult::Error(msg) => {
            if action_row(
                ui,
                ctx,
                idx,
                "Display Modes Unavailable",
                msg,
                RowTone::Normal,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
        }
        ToolResult::Available(_) => {
            let enabled = state.enabled_display_outputs();
            if let Some(active_out) = state.active_display_output() {
                if enabled.len() > 1 {
                    let sub = if active_out.description.is_empty() {
                        "Choose which connected display to configure"
                    } else {
                        active_out.description.as_str()
                    };
                    if dropdown_row(ui, ctx, idx, "Display Output", sub, &active_out.name) {
                        clicked = Some(idx);
                    }
                    ui.add_space(8.0);
                    idx += 1;
                }

                let cur_mode = active_out.current_mode();
                let res_val = cur_mode.map_or_else(
                    || "Unknown".to_owned(),
                    |m| format!("{}x{}", m.width, m.height),
                );
                let rates = cur_mode
                    .map(|m| active_out.refresh_rates_for(m.width, m.height))
                    .unwrap_or_default();
                let show_dec =
                    cur_mode.is_some_and(|m| active_out.needs_decimal_hz(m.width, m.height));
                let res_sub: Cow<'_, str> = if rates.len() == 1
                    && let Some(only_rate) = rates.first()
                {
                    Cow::Owned(format!(
                        "{} • {}",
                        active_out.name,
                        only_rate.format_hz(show_dec)
                    ))
                } else {
                    Cow::Owned(format!(
                        "{} • Keeps closest matching refresh rate",
                        active_out.name
                    ))
                };
                if dropdown_row(ui, ctx, idx, "Resolution", &res_sub, &res_val) {
                    clicked = Some(idx);
                }
                ui.add_space(8.0);
                idx += 1;

                if rates.len() > 1
                    && let Some(cur) = cur_mode
                {
                    let hz_val = cur.format_hz(show_dec);
                    let hz_sub = format!("Supported rates for {}x{}", cur.width, cur.height);
                    if dropdown_row(ui, ctx, idx, "Refresh Rate", &hz_sub, &hz_val) {
                        clicked = Some(idx);
                    }
                    ui.add_space(8.0);
                }
            } else if action_row(
                ui,
                ctx,
                idx,
                "No Active Displays",
                "Press to refresh Wayland display outputs",
                RowTone::Normal,
            ) {
                clicked = Some(idx);
            }
        }
    }

    clicked
}

/// Renders `Settings -> Network` (status summary, Wi-Fi networks, and Wake-on-LAN toggles).
#[expect(
    clippy::too_many_lines,
    reason = "renders Network status, Wi-Fi list, and Wake-on-LAN host toggles in one pass"
)]
pub(crate) fn show_network_pane(ui: &mut egui::Ui, state: &AppState, ctx: RowCtx) -> Option<usize> {
    let glyphs = state.glyphs();
    let mut clicked = None;
    let mut idx = 0;

    section_header(ui, "CONNECTION STATUS");
    if focusable_info_card(
        ui,
        ctx,
        idx,
        "Active Network",
        &[("Status", state.status.network_label.as_str())],
    ) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    let dev_net_info = state.system_ui.device_network_info.as_ref();
    let primary_ip = dev_net_info.and_then(crate::system::wifi::DeviceNetworkInfo::primary_ipv4);
    let primary_mac = dev_net_info.and_then(crate::system::wifi::DeviceNetworkInfo::primary_mac);
    let dev_net_sub: Cow<'_, str> = match (primary_ip, primary_mac) {
        (Some(ip), Some(mac)) => {
            Cow::Owned(format!("IP: {ip} • MAC: {mac} • Select for all interfaces"))
        }
        (Some(ip), None) => Cow::Owned(format!("IP: {ip} • Select to view all interfaces")),
        (None, Some(mac)) => Cow::Owned(format!("MAC: {mac} • Select to view all interfaces")),
        (None, None) => Cow::Borrowed("View this device's IPv4, IPv6, and MAC addresses"),
    };
    let dev_net_badge = primary_ip.map(|ip| (ip, theme::ACCENT_FOCUS));
    if status_row(
        ui,
        ctx,
        idx,
        "Device IP & MAC Address",
        &dev_net_sub,
        dev_net_badge,
        RowTone::Normal,
    ) {
        clicked = Some(idx);
    }
    ui.add_space(10.0);
    idx += 1;

    section_header(ui, "NETWORK DIAGNOSTICS");
    let active_host = state.active_network_test_host();
    let (target_label, target_sub): (Cow<'_, str>, Cow<'_, str>) = match active_host {
        Some(h) => (
            Cow::Borrowed(h.name.as_str()),
            Cow::Owned(format!(
                "Paired PC ({}) • Measures latency, jitter, loss & Moonlight port RTT",
                h.address
            )),
        ),
        None => (
            Cow::Borrowed("Internet (Download & Upload)"),
            Cow::Borrowed("Pure internet download & upload speed + latency to 1.1.1.1"),
        ),
    };
    if dropdown_row(ui, ctx, idx, "Test Target", &target_sub, &target_label) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    let (test_sub, test_badge): (Cow<'_, str>, Option<(&str, eframe::egui::Color32)>) =
        if state.system_ui.network_testing {
            (
                Cow::Borrowed(
                    state
                        .system_ui
                        .network_test_progress
                        .as_deref()
                        .unwrap_or("Running diagnostics..."),
                ),
                Some(("TESTING", theme::ACCENT_FOCUS)),
            )
        } else {
            let sub = match active_host {
                Some(h) => format!(
                    "Test LAN latency, jitter, packet loss & port RTT to {}",
                    h.name
                ),
                None => "Test pure internet download & upload speed, latency & jitter".to_owned(),
            };
            (
                Cow::Owned(sub),
                state.system_ui.network_test_report.as_ref().map(|r| {
                    let color = match r.quality {
                        crate::system::nettest::NetworkQuality::Excellent
                        | crate::system::nettest::NetworkQuality::Good => theme::ACCENT_SUCCESS,
                        crate::system::nettest::NetworkQuality::Fair => theme::ACCENT_WARNING,
                        crate::system::nettest::NetworkQuality::Poor => theme::ACCENT_DANGER,
                    };
                    (r.quality.label(), color)
                }),
            )
        };
    if status_row(
        ui,
        ctx,
        idx,
        "Run Network Test",
        &test_sub,
        test_badge,
        RowTone::Normal,
    ) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    if let Some(report) = &state.system_ui.network_test_report {
        let latency_str = match (report.ping_avg_ms, report.ping_min_ms, report.ping_max_ms) {
            (Some(avg), Some(min), Some(max)) => {
                let suffix = if report.used_tcp_fallback {
                    " (TCP)"
                } else {
                    ""
                };
                format!("{avg:.1} ms ({min:.1}–{max:.1} ms){suffix}")
            }
            _ => "Unreachable".to_owned(),
        };
        let jitter_str = report
            .jitter_ms
            .map_or_else(|| "N/A".to_owned(), |j| format!("{j:.2} ms"));
        let loss_str = report
            .packet_loss_pct
            .map_or_else(|| "N/A".to_owned(), |l| format!("{l:.1}%"));
        let tcp_str = report
            .host_tcp_rtt_ms
            .map_or_else(|| "N/A".to_owned(), |r| format!("{r:.1} ms"));
        let dl_str = report
            .download_mbps
            .map_or_else(|| "N/A".to_owned(), |m| format!("{m:.1} Mbps"));
        let ul_str = report
            .upload_mbps
            .map_or_else(|| "N/A".to_owned(), |m| format!("{m:.1} Mbps"));

        // Always render the exact same 9 rows so the card size never jumps between modes.
        let lines: [(&str, &str); 9] = [
            ("Streaming Quality", report.quality.label()),
            ("Target", report.target_label.as_str()),
            ("Latency (Avg)", latency_str.as_str()),
            ("Jitter", jitter_str.as_str()),
            ("Packet Loss", loss_str.as_str()),
            ("Moonlight Port RTT", tcp_str.as_str()),
            ("Download Speed", dl_str.as_str()),
            ("Upload Speed", ul_str.as_str()),
            ("Summary", report.recommendation.as_str()),
        ];

        if focusable_info_card(ui, ctx, idx, "Latest Test Results", &lines) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;
    }

    section_header(ui, "WI-FI");
    match &state.system_ui.wifi {
        ToolResult::Unavailable(msg) | ToolResult::Error(msg) => {
            if action_row(ui, ctx, idx, "Wi-Fi Unavailable", msg, RowTone::Normal) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;
        }
        ToolResult::Available(snap) => {
            if toggle_row(
                ui,
                ctx,
                idx,
                "Wi-Fi",
                "Connect to wireless networks",
                snap.powered,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(6.0);
            idx += 1;

            let nets = &snap.networks;
            let expanded = state.system_ui.wifi_networks_expanded;
            let btn_label = if expanded {
                "Hide Networks ▾"
            } else {
                "Show Networks ▸"
            };
            let active_ssid = nets.iter().find(|n| n.in_use).map(|n| n.ssid.as_str());
            let meta = if !snap.powered {
                "Wi-Fi is off".to_owned()
            } else if state.system_ui.wifi_scanning {
                "Scanning...".to_owned()
            } else {
                match active_ssid {
                    Some(ssid) if nets.len() > 1 => {
                        format!("Connected: {ssid} • {} available", nets.len())
                    }
                    Some(ssid) => format!("Connected: {ssid}"),
                    None if nets.is_empty() => "No networks found".to_owned(),
                    None => format!("{} available", nets.len()),
                }
            };
            if compact_button_row(ui, ctx, idx, btn_label, Some(&meta), expanded, true) {
                clicked = Some(idx);
            }
            ui.add_space(if expanded { 4.0 } else { 8.0 });
            idx += 1;

            if expanded {
                nested_dropdown_container(ui, 22.0, |ui| {
                    let (scan_sub, scan_badge) = if !snap.powered {
                        ("Turn Wi-Fi on above to scan for networks", None)
                    } else if state.system_ui.wifi_scanning {
                        (
                            "Scanning for nearby Wi-Fi networks...",
                            Some(("SCANNING", theme::ACCENT_FOCUS)),
                        )
                    } else {
                        ("Refresh nearby Wi-Fi access points", None)
                    };
                    if sub_item_row(
                        ui,
                        ctx,
                        idx,
                        "Rescan Networks",
                        scan_sub,
                        scan_badge,
                        RowTone::Normal,
                    ) {
                        clicked = Some(idx);
                    }
                    ui.add_space(5.0);
                    idx += 1;

                    let disconnect_armed = state.pending_confirm
                        == Some(PendingConfirm::Inline(ConfirmAction::DisconnectWifi));
                    let disc_hit = if disconnect_armed {
                        sub_item_row(
                            ui,
                            ctx,
                            idx,
                            "Confirm Disconnect?",
                            &format!("Press {} again to drop Wi-Fi", glyphs.confirm()),
                            Some(("CONFIRM?", theme::ACCENT_WARNING)),
                            RowTone::ConfirmArmed,
                        )
                    } else {
                        sub_item_row(
                            ui,
                            ctx,
                            idx,
                            "Disconnect Wi-Fi",
                            "Drop active wireless connection",
                            None,
                            RowTone::Danger,
                        )
                    };
                    if disc_hit {
                        clicked = Some(idx);
                    }
                    idx += 1;

                    if nets.is_empty() {
                        ui.add_space(6.0);
                        let (empty_title, empty_sub) = if !snap.powered {
                            (
                                "Wi-Fi Is Turned Off",
                                "Toggle Wi-Fi on above to scan and connect to wireless networks.",
                            )
                        } else if state.system_ui.wifi_scanning {
                            (
                                "Scanning for Wi-Fi Networks",
                                "Searching nearby 2.4 GHz / 5 GHz / 6 GHz access points...",
                            )
                        } else {
                            (
                                "No Wi-Fi Networks Found",
                                "Select 'Rescan Networks' above to search for nearby access points.",
                            )
                        };
                        empty_state_card(
                            ui,
                            EmptyIcon::Wifi,
                            empty_title,
                            empty_sub,
                            theme::ACCENT_FOCUS,
                        );
                    } else {
                        let total_nets = nets.len();
                        let mut measured_row_h = SUB_ROW_ESTIMATED_HEIGHT;
                        for net in nets {
                            ui.add_space(theme::SUB_ROW_GAP);
                            if should_cull_sub_row(ui, ctx, idx, total_nets, measured_row_h) {
                                ui.allocate_space(egui::vec2(ui.available_width(), measured_row_h));
                                idx += 1;
                                continue;
                            }
                            let start_y = ui.cursor().min.y;
                            let lock = if net.is_secured() { "Secured" } else { "Open" };
                            let (sub, badge) = if net.in_use {
                                (
                                    format!("{}% • {} to forget", net.signal, glyphs.confirm()),
                                    Some(("CONNECTED", theme::ACCENT_SUCCESS)),
                                )
                            } else {
                                (
                                    format!(
                                        "{lock} • {}% • {} to connect",
                                        net.signal,
                                        glyphs.confirm()
                                    ),
                                    None,
                                )
                            };
                            if sub_item_row(ui, ctx, idx, &net.ssid, &sub, badge, RowTone::Normal) {
                                clicked = Some(idx);
                            }
                            let rendered_h = (ui.cursor().min.y - start_y).max(32.0);
                            measured_row_h = rendered_h;
                            idx += 1;
                        }
                    }
                });
                ui.add_space(10.0);
            }
        }
    }

    section_header(ui, "WAKE-ON-LAN (AUTO-WAKE ON BOOT)");
    if state.config.hosts.is_empty() {
        if action_row(
            ui,
            ctx,
            idx,
            "Add a Streaming PC",
            "Configure a Moonlight host to enable Wake-on-LAN",
            RowTone::Normal,
        ) {
            clicked = Some(idx);
        }
    } else {
        for host in &state.config.hosts {
            let sub: Cow<'_, str> = host.mac_address.as_deref().map_or(
                Cow::Borrowed("No MAC address configured — edit under Streaming"),
                |mac| Cow::Owned(format!("MAC: {mac} • Wake automatically on boot")),
            );
            if toggle_row(
                ui,
                ctx,
                idx,
                &format!("Auto-Wake: {}", host.name),
                &sub,
                host.auto_wol_on_boot,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;
        }
    }

    clicked
}

/// Renders `Settings -> Network -> Device IP & MAC Address` showing this device's hostname and
/// every non-loopback network interface's IPv4, IPv6, and MAC addresses.
pub(crate) fn show_device_network_info(
    ui: &mut egui::Ui,
    state: &AppState,
    ctx: RowCtx,
) -> Option<usize> {
    let mut clicked = None;
    let mut idx = 0;

    if let Some(info) = state.system_ui.device_network_info.as_ref() {
        let primary_ip = info.primary_ipv4().unwrap_or("Unavailable");
        let primary_mac = info.primary_mac().unwrap_or("Unavailable");
        let host = if info.hostname.is_empty() {
            "Unknown"
        } else {
            info.hostname.as_str()
        };

        section_header(ui, "THIS DEVICE");
        if focusable_info_card(
            ui,
            ctx,
            idx,
            "Network Identity",
            &[
                ("Hostname", host),
                ("Active Network", state.status.network_label.as_str()),
                ("Primary IPv4", primary_ip),
                ("Primary MAC", primary_mac),
            ],
        ) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;

        section_header(ui, "NETWORK INTERFACES");
        if info.interfaces.is_empty() {
            if focusable_info_card(
                ui,
                ctx,
                idx,
                "No Interfaces Detected",
                &[("Info", "Press Refresh below to query network interfaces")],
            ) {
                clicked = Some(idx);
            }
            ui.add_space(10.0);
            idx += 1;
        } else {
            for iface in &info.interfaces {
                let ipv4_str = if iface.ipv4.is_empty() {
                    "None".to_owned()
                } else {
                    iface.ipv4.join(", ")
                };
                let ipv6_str = if iface.ipv6.is_empty() {
                    "None".to_owned()
                } else {
                    iface.ipv6.join(", ")
                };
                let mac_str = iface.mac_address.as_deref().unwrap_or("Unavailable");
                let card_title = format!("{} ({})", iface.name, iface.kind);
                if focusable_info_card(
                    ui,
                    ctx,
                    idx,
                    &card_title,
                    &[
                        ("Link Status", iface.state.as_str()),
                        ("IPv4 Address", ipv4_str.as_str()),
                        ("MAC Address", mac_str),
                        ("IPv6 Address", ipv6_str.as_str()),
                    ],
                ) {
                    clicked = Some(idx);
                }
                ui.add_space(8.0);
                idx += 1;
            }
        }
    } else {
        if focusable_info_card(
            ui,
            ctx,
            idx,
            "Loading Device Network Info",
            &[("Status", "Querying local IP and MAC addresses...")],
        ) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;
    }

    if action_row(
        ui,
        ctx,
        idx,
        "Refresh Network Info",
        "Re-read IPv4, IPv6, and MAC addresses for all network adapters",
        RowTone::Normal,
    ) {
        clicked = Some(idx);
    }

    clicked
}

/// Renders `Settings -> System -> Resource Monitor` (CPU, RAM/Swap, GPU, Storage, and System).
/// Telemetry is only sampled while this screen is open — zero background polling.
#[expect(
    clippy::too_many_lines,
    reason = "renders CPU, RAM, GPU, storage mounts, system info, and refresh row sequentially"
)]
pub(crate) fn show_resource_monitor(
    ui: &mut egui::Ui,
    state: &AppState,
    ctx: RowCtx,
) -> Option<usize> {
    let mut clicked = None;
    let mut idx = 0;

    if let Some(snap) = state.system_ui.resources.as_ref() {
        section_header(ui, "PROCESSOR");
        let cpu_badge = snap
            .cpu_usage_percent
            .map_or_else(|| "Sampling...".to_owned(), |p| format!("{p:.0}%"));
        let cores_str = snap.cpu_cores.max(1).to_string();
        let freq_str = snap
            .cpu_freq_mhz
            .map_or_else(|| "Unavailable".to_owned(), format_freq_mhz);
        let temp_str = snap
            .cpu_temp_celsius
            .map_or_else(|| "Unavailable".to_owned(), |c| format!("{c:.1} °C"));
        let load_str = snap.load_avg.map_or_else(
            || "Unavailable".to_owned(),
            |(l1, l5, l15)| format!("{l1:.2} / {l5:.2} / {l15:.2}"),
        );
        if focusable_meter_card(
            ui,
            ctx,
            idx,
            "CPU",
            snap.cpu_usage_percent,
            Some(cpu_badge.as_str()),
            &[
                ("Logical Cores", cores_str.as_str()),
                ("Clock Speed", freq_str.as_str()),
                ("Temperature", temp_str.as_str()),
                ("Load Avg (1 / 5 / 15m)", load_str.as_str()),
            ],
        ) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;

        section_header(ui, "MEMORY");
        let ram_pct = (snap.ram_total_bytes > 0).then(|| snap.ram_used_percent());
        let ram_badge = ram_pct.map(|p| format!("{p:.0}%"));
        let ram_used_str = if snap.ram_total_bytes > 0 {
            format!(
                "{} / {}",
                format_bytes_binary(snap.ram_used_bytes),
                format_bytes_binary(snap.ram_total_bytes)
            )
        } else {
            "Unavailable".to_owned()
        };
        let ram_avail_str = if snap.ram_total_bytes > 0 {
            format_bytes_binary(snap.ram_total_bytes.saturating_sub(snap.ram_used_bytes))
        } else {
            "Unavailable".to_owned()
        };
        let swap_str = if snap.swap_total_bytes > 0 {
            format!(
                "{} / {} ({:.0}%)",
                format_bytes_binary(snap.swap_used_bytes),
                format_bytes_binary(snap.swap_total_bytes),
                snap.swap_used_percent()
            )
        } else {
            "None configured".to_owned()
        };
        if focusable_meter_card(
            ui,
            ctx,
            idx,
            "RAM & Swap",
            ram_pct,
            ram_badge.as_deref(),
            &[
                ("RAM Used", ram_used_str.as_str()),
                ("RAM Available", ram_avail_str.as_str()),
                ("Swap Used", swap_str.as_str()),
            ],
        ) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;

        section_header(ui, "GRAPHICS");
        let gpu = &snap.gpu;
        let gpu_badge = gpu
            .busy_percent
            .map(|p| format!("{p:.0}%"))
            .or_else(|| gpu.freq_mhz.map(format_freq_mhz));
        let driver_str = gpu.driver.as_deref().unwrap_or("Unavailable");
        let gpu_busy_str = gpu.busy_percent.map_or_else(
            || "Not exposed by driver".to_owned(),
            |p| format!("{p:.0}%"),
        );
        let gpu_clock_str = match (gpu.freq_mhz, gpu.max_freq_mhz) {
            (Some(cur), Some(max)) => {
                format!("{} / {}", format_freq_mhz(cur), format_freq_mhz(max))
            }
            (Some(cur), None) => format_freq_mhz(cur),
            _ => "Unavailable".to_owned(),
        };
        let gpu_vram_str = match (gpu.vram_used_bytes, gpu.vram_total_bytes) {
            (Some(used), Some(total)) if total > 0 => {
                format!(
                    "{} / {}",
                    format_bytes_binary(used),
                    format_bytes_binary(total)
                )
            }
            _ => "Shared system RAM".to_owned(),
        };
        let gpu_temp_str = gpu
            .temp_celsius
            .map_or_else(|| "Unavailable".to_owned(), |c| format!("{c:.1} °C"));
        if focusable_meter_card(
            ui,
            ctx,
            idx,
            "GPU",
            gpu.busy_percent,
            gpu_badge.as_deref(),
            &[
                ("Driver", driver_str),
                ("Utilization", gpu_busy_str.as_str()),
                ("Clock Speed", gpu_clock_str.as_str()),
                ("Memory", gpu_vram_str.as_str()),
                ("Temperature", gpu_temp_str.as_str()),
            ],
        ) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;

        section_header(ui, "STORAGE");
        if snap.storage.is_empty() {
            if focusable_info_card(
                ui,
                ctx,
                idx,
                "Storage",
                &[("Status", "Unavailable on this platform")],
            ) {
                clicked = Some(idx);
            }
            ui.add_space(10.0);
            idx += 1;
        } else {
            for mount in &snap.storage {
                let pct = mount.used_percent();
                let badge = format!("{pct:.0}%");
                let used_str = format!(
                    "{} / {}",
                    format_bytes_binary(mount.used_bytes),
                    format_bytes_binary(mount.total_bytes)
                );
                let avail_str = format_bytes_binary(mount.avail_bytes);
                let title = format!("Storage ({})", mount.mount_point);
                if focusable_meter_card(
                    ui,
                    ctx,
                    idx,
                    &title,
                    Some(pct),
                    Some(badge.as_str()),
                    &[("Used", used_str.as_str()), ("Free", avail_str.as_str())],
                ) {
                    clicked = Some(idx);
                }
                ui.add_space(8.0);
                idx += 1;
            }
            ui.add_space(2.0);
        }

        section_header(ui, "SYSTEM");
        let uptime_str = snap
            .uptime_secs
            .map_or_else(|| "Unavailable".to_owned(), format_uptime);
        let kernel_str = snap.kernel_release.as_deref().unwrap_or("Unavailable");
        let rss_str = snap
            .app_rss_bytes
            .map_or_else(|| "Unavailable".to_owned(), format_bytes_binary);
        if focusable_info_card(
            ui,
            ctx,
            idx,
            "System & Docked Process",
            &[
                ("Uptime", uptime_str.as_str()),
                ("Kernel", kernel_str),
                ("Docked Memory (RSS)", rss_str.as_str()),
                ("Polling Mode", "Active only while this page is open"),
            ],
        ) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;
    } else {
        if focusable_info_card(
            ui,
            ctx,
            idx,
            "Sampling System Resources",
            &[("Status", "Reading CPU, RAM, GPU, and storage metrics...")],
        ) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;
    }

    if action_row(
        ui,
        ctx,
        idx,
        "Refresh Now",
        "Re-sample CPU, RAM, GPU, temperature, and storage immediately",
        RowTone::Normal,
    ) {
        clicked = Some(idx);
    }

    clicked
}

/// Renders `Settings -> Display & Audio -> Audio Troubleshooting` showing read-only diagnostic
/// pass/warn/fail checks, saved log path, and safe non-root recovery actions.
#[expect(
    clippy::too_many_lines,
    reason = "renders summary/log card, diagnostic items, and 3 recovery/rerun action rows in one pass"
)]
pub(crate) fn show_audio_troubleshooting(
    ui: &mut egui::Ui,
    state: &AppState,
    ctx: RowCtx,
) -> Option<usize> {
    let mut clicked = None;
    let mut idx = 0;

    section_header(ui, "AUDIO DIAGNOSTICS");
    if let Some(report) = state.system_ui.audio_diagnostics_report.as_ref() {
        let (fails, warns, passes) = report.summary_counts();
        let status_summary = if state.system_ui.audio_diagnostics_running {
            "Re-running diagnostics...".to_owned()
        } else {
            format!("{passes} passed • {warns} warning(s) • {fails} failure(s)")
        };
        let log_display = report
            .log_path
            .as_deref()
            .unwrap_or("Could not write diagnostic log file");
        if focusable_info_card(
            ui,
            ctx,
            idx,
            "Diagnostics Summary",
            &[
                ("Result", status_summary.as_str()),
                ("Saved Report", log_display),
            ],
        ) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;

        for item in &report.items {
            let badge_color = match item.severity {
                DiagnosticSeverity::Pass => theme::ACCENT_SUCCESS,
                DiagnosticSeverity::Info => theme::ACCENT_MUTED,
                DiagnosticSeverity::Warn => theme::ACCENT_WARNING,
                DiagnosticSeverity::Fail => theme::ACCENT_DANGER,
            };
            let subtitle = match item.detail.as_deref() {
                Some(detail) if !detail.is_empty() => format!("{} — {detail}", item.summary),
                _ => item.summary.clone(),
            };
            if status_row(
                ui,
                ctx,
                idx,
                &item.check,
                &subtitle,
                Some((item.severity.badge_label(), badge_color)),
                RowTone::Normal,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;
        }
    } else {
        let status = if state.system_ui.audio_diagnostics_running {
            "Checking PipeWire, WirePlumber, ALSA cards, IEC958 switches, and HDMI ELD..."
        } else {
            "Select 'Re-run Audio Diagnostics' below to collect a report"
        };
        if focusable_info_card(ui, ctx, idx, "Audio Diagnostics", &[("Status", status)]) {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
        idx += 1;
    }

    section_header(ui, "SAFE RECOVERY");
    let rerun_badge = state
        .system_ui
        .audio_diagnostics_running
        .then_some(("RUNNING", theme::ACCENT_FOCUS));
    if status_row(
        ui,
        ctx,
        idx,
        "Re-run Audio Diagnostics",
        "Run read-only checks again and refresh the saved log file",
        rerun_badge,
        RowTone::Normal,
    ) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    let busy_badge = state
        .system_ui
        .audio_recovery_busy
        .then_some(("WORKING", theme::ACCENT_WARNING));
    if status_row(
        ui,
        ctx,
        idx,
        "Restart Audio Stack",
        "Restart PipeWire & WirePlumber (non-root) and refresh output devices",
        busy_badge,
        RowTone::Normal,
    ) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    if action_row(
        ui,
        ctx,
        idx,
        "Reset WirePlumber State",
        "Back up ~/.local/state/wireplumber to a timestamped folder and restart audio",
        RowTone::Danger,
    ) {
        clicked = Some(idx);
    }

    clicked
}

/// Renders `Settings -> Controllers & Bluetooth`.
#[expect(
    clippy::too_many_lines,
    reason = "renders Bluetooth controls, devices, and controller settings in one pass"
)]
pub(crate) fn show_controllers_bt_pane(
    ui: &mut egui::Ui,
    state: &AppState,
    ctx: RowCtx,
) -> Option<usize> {
    let glyphs = state.glyphs();
    let mut clicked = None;
    let mut idx = 0;

    section_header(ui, "BLUETOOTH");
    match &state.system_ui.bluetooth {
        ToolResult::Unavailable(msg) | ToolResult::Error(msg) => {
            if action_row(ui, ctx, idx, "Bluetooth Unavailable", msg, RowTone::Normal) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;
            if show_bt_auto_toggles(ui, state, ctx, &mut idx, &mut clicked) {}
        }
        ToolResult::Available(snap) => {
            if toggle_row(
                ui,
                ctx,
                idx,
                "Bluetooth",
                "Connect wireless controllers and audio devices",
                snap.powered,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(6.0);
            idx += 1;

            let expanded = state.system_ui.bluetooth_devices_expanded;
            let btn_label = if expanded {
                "Hide Devices ▾"
            } else {
                "Show Devices ▸"
            };
            let connected_count = snap.devices.iter().filter(|d| d.connected).count();
            let meta = if snap.devices.is_empty() {
                "No devices".to_owned()
            } else if connected_count > 0 {
                format!("{connected_count} connected • {} total", snap.devices.len())
            } else {
                format!("{} available", snap.devices.len())
            };
            if compact_button_row(ui, ctx, idx, btn_label, Some(&meta), expanded, true) {
                clicked = Some(idx);
            }
            ui.add_space(if expanded { 4.0 } else { 8.0 });
            idx += 1;

            if expanded {
                nested_dropdown_container(ui, 22.0, |ui| {
                    let (scan_sub, scan_badge) = if state.system_ui.bluetooth_scanning {
                        (
                            "Scanning live — press to stop",
                            Some(("SCANNING", theme::ACCENT_FOCUS)),
                        )
                    } else {
                        ("Search for nearby controllers and audio", None)
                    };
                    if sub_item_row(
                        ui,
                        ctx,
                        idx,
                        "Scan for Devices",
                        scan_sub,
                        scan_badge,
                        RowTone::Normal,
                    ) {
                        clicked = Some(idx);
                    }
                    idx += 1;

                    if snap.devices.is_empty() {
                        ui.add_space(6.0);
                        let (empty_title, empty_sub) = if state.system_ui.bluetooth_scanning {
                            (
                                "Scanning for Bluetooth Devices",
                                "Put your controller in pairing mode (e.g. hold Create+PS on DualSense).",
                            )
                        } else {
                            (
                                "No Bluetooth Devices Found",
                                "Select 'Scan for Devices' above to discover nearby controllers or headsets.",
                            )
                        };
                        empty_state_card(
                            ui,
                            EmptyIcon::Bluetooth,
                            empty_title,
                            empty_sub,
                            theme::ACCENT_FOCUS,
                        );
                    } else {
                        let total_devs = snap.devices.len();
                        let mut measured_row_h = SUB_ROW_ESTIMATED_HEIGHT;
                        for dev in &snap.devices {
                            ui.add_space(theme::SUB_ROW_GAP);
                            if should_cull_sub_row(ui, ctx, idx, total_devs, measured_row_h) {
                                ui.allocate_space(egui::vec2(ui.available_width(), measured_row_h));
                                idx += 1;
                                continue;
                            }
                            let start_y = ui.cursor().min.y;
                            if show_bluetooth_device_row(ui, state, ctx, idx, dev, glyphs) {
                                clicked = Some(idx);
                            }
                            let rendered_h = (ui.cursor().min.y - start_y).max(32.0);
                            measured_row_h = rendered_h;
                            idx += 1;
                        }
                    }
                });
                ui.add_space(10.0);
            }

            let _ = show_bt_auto_toggles(ui, state, ctx, &mut idx, &mut clicked);
        }
    }

    if state.system_ui.controllers_hw.is_empty() && state.status.connected_gamepads == 0 {
        section_header(ui, "CONNECTED CONTROLLERS");
        empty_state_card(
            ui,
            EmptyIcon::Gamepad,
            "No Controller Connected",
            "Connect via USB or pair a wireless gamepad above. Keyboard arrows and Enter remain active.",
            theme::ACCENT_MUTED,
        );
        ui.add_space(theme::ROW_GAP);
    } else if !state.system_ui.controllers_hw.is_empty() {
        section_header(ui, "CONNECTED CONTROLLERS");
        for ctrl in &state.system_ui.controllers_hw {
            let display_name = state
                .config
                .controller
                .display_name(ctrl.mac.as_deref(), &ctrl.name);
            let slot_num = ctrl.player_slot + 1;
            let mut sub_parts = vec![format!("Player {slot_num}")];
            if let Some(rgb) = ctrl.current_color_rgb {
                sub_parts.push(format!("LED: {}", format_controller_color(rgb)));
            }
            let pkey = ctrl.mac.as_deref().unwrap_or(ctrl.id.as_str());
            if state.config.controller.has_custom_mappings(pkey) {
                sub_parts.push("Custom mappings".to_owned());
            }
            if let Some(mac) = &ctrl.mac {
                sub_parts.push(mac.clone());
            }
            sub_parts.push("Select to edit name, color & mappings".to_owned());
            let sub = sub_parts.join(" • ");

            let (badge_text, badge_color) = match (ctrl.battery_percent, ctrl.charging) {
                (Some(pct), true) => (format!("{pct}% +"), theme::ACCENT_SUCCESS),
                (Some(pct), false) if pct <= 15 => (format!("{pct}%"), theme::ACCENT_DANGER),
                (Some(pct), false) if pct <= 30 => (format!("{pct}%"), theme::ACCENT_WARNING),
                (Some(pct), false) => (format!("{pct}%"), theme::ACCENT_SUCCESS),
                (None, _) => (format!("P{slot_num}"), theme::ACCENT_FOCUS),
            };
            let swatch_rgb = if ctrl.supports_led {
                Some(
                    ctrl.current_color_rgb
                        .unwrap_or_else(|| player_slot_color(ctrl.player_slot)),
                )
            } else {
                None
            };
            if status_row_with_swatch(
                ui,
                ctx,
                idx,
                display_name,
                &sub,
                Some((&badge_text, badge_color)),
                swatch_rgb,
                RowTone::Normal,
            ) {
                clicked = Some(idx);
            }
            ui.add_space(8.0);
            idx += 1;
        }
    }

    section_header(ui, "CONTROLLER");
    if action_row(
        ui,
        ctx,
        idx,
        "Test Controller",
        "Inspect buttons, triggers, and analog sticks live",
        RowTone::Normal,
    ) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    let prompt_sub = format!("Active: {}", glyphs.prompt_style().label());
    if stepper_row(
        ui,
        ctx,
        idx,
        "Button Prompts",
        &prompt_sub,
        state.config.controller.glyph_style.label(),
    ) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    let cec_sub: Cow<'_, str> = if !state.config.controller.hdmi_cec_enabled {
        Cow::Borrowed("TV remote control over HDMI-CEC is turned off")
    } else if let Some(status) = state.system_ui.hdmi_cec_status.as_deref() {
        Cow::Owned(format!("Control the UI with your TV remote • {status}"))
    } else {
        Cow::Borrowed("Control the UI with your TV remote over HDMI-CEC")
    };
    if toggle_row(
        ui,
        ctx,
        idx,
        "HDMI-CEC TV Remote",
        &cec_sub,
        state.config.controller.hdmi_cec_enabled,
    ) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    if toggle_row(
        ui,
        ctx,
        idx,
        "Auto-Hide Mouse Cursor",
        "Hide cursor on gamepad input; reappear on mouse or gamepad trackpad movement",
        state.config.controller.auto_hide_cursor,
    ) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    if stepper_row(
        ui,
        ctx,
        idx,
        "Trackpad Click Action",
        "Behavior when pressing the DualSense / DualShock touchpad click",
        state.config.controller.trackpad_click_action.label(),
    ) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    if stepper_row(
        ui,
        ctx,
        idx,
        "Lightbar Mode",
        state.config.controller.lightbar_mode.description(),
        state.config.controller.lightbar_mode.label(),
    ) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    let swap_sub = format!("Confirm: {}  •  Back: {}", glyphs.confirm(), glyphs.back());
    if toggle_row(
        ui,
        ctx,
        idx,
        "Swap Confirm & Back",
        &swap_sub,
        state.config.controller.swap_confirm_cancel,
    ) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    if action_row(
        ui,
        ctx,
        idx,
        "Hotkeys & Button Remapping",
        "Global & per-controller button mappings, combos, and hotkeys",
        RowTone::Normal,
    ) {
        clicked = Some(idx);
    }

    clicked
}

fn show_bt_auto_toggles(
    ui: &mut egui::Ui,
    state: &AppState,
    ctx: RowCtx,
    idx: &mut usize,
    clicked: &mut Option<usize>,
) -> bool {
    if toggle_row(
        ui,
        ctx,
        *idx,
        "Auto-Connect Known Controllers",
        "Reconnect previously paired controllers when no gamepad is active",
        state.config.bluetooth.auto_connect_controllers,
    ) {
        *clicked = Some(*idx);
    }
    ui.add_space(8.0);
    *idx += 1;

    let discovery_mode = state.config.bluetooth.auto_pair_discovery_mode;
    let discovery_sub: Cow<'_, str> =
        if let Some(rem) = state.bluetooth_pairing_window_remaining(Instant::now()) {
            Cow::Owned(format!(
                "{} • {}",
                crate::system::bluetooth::format_pairing_window_remaining(rem),
                discovery_mode.description()
            ))
        } else {
            Cow::Borrowed(discovery_mode.description())
        };
    if stepper_row(
        ui,
        ctx,
        *idx,
        "Auto-Pair Discovery Mode",
        &discovery_sub,
        discovery_mode.label(),
    ) {
        *clicked = Some(*idx);
    }
    ui.add_space(8.0);
    *idx += 1;
    true
}

fn show_bluetooth_device_row(
    ui: &mut egui::Ui,
    state: &AppState,
    ctx: RowCtx,
    row_idx: usize,
    dev: &crate::system::bluetooth::BluetoothDevice,
    glyphs: crate::input::ButtonGlyphs<'_>,
) -> bool {
    let disconnect_armed = matches!(
        &state.pending_confirm,
        Some(PendingConfirm::Inline(ConfirmAction::DisconnectBluetooth { mac, .. }))
            if *mac == dev.mac
    );
    let remove_armed = matches!(
        &state.pending_confirm,
        Some(PendingConfirm::Inline(ConfirmAction::RemoveBluetooth { mac, .. }))
            if *mac == dev.mac
    );
    let display_name = state
        .config
        .controller
        .display_name(Some(&dev.mac), &dev.name);
    let hw_bat = state
        .system_ui
        .controllers_hw
        .iter()
        .find(|c| {
            c.mac
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case(&dev.mac))
        })
        .and_then(|c| c.battery_percent);
    let bat_pct = hw_bat.or(dev.battery_percent);
    let kind_prefix = match (dev.is_controller, bat_pct) {
        (true, Some(pct)) => format!("Controller • {pct}% • "),
        (true, None) => "Controller • ".to_owned(),
        (false, Some(pct)) => format!("Battery {pct}% • "),
        (false, None) => String::new(),
    };

    let (status, badge, tone) = if remove_armed {
        (
            format!("Press {} again to unpair device", glyphs.context_menu()),
            Some(("UNPAIR?", theme::ACCENT_WARNING)),
            RowTone::ConfirmArmed,
        )
    } else if disconnect_armed {
        (
            format!("Press {} again to disconnect", glyphs.confirm()),
            Some(("DISCONNECT?", theme::ACCENT_WARNING)),
            RowTone::ConfirmArmed,
        )
    } else if dev.connected {
        (
            format!(
                "{kind_prefix}{} Disconnect  •  {} Unpair",
                glyphs.confirm(),
                glyphs.context_menu()
            ),
            Some(("CONNECTED", theme::ACCENT_SUCCESS)),
            RowTone::Normal,
        )
    } else if dev.paired {
        (
            format!(
                "{kind_prefix}{} Connect  •  {} Unpair",
                glyphs.confirm(),
                glyphs.context_menu()
            ),
            Some((
                if dev.is_controller {
                    "GAMEPAD"
                } else {
                    "PAIRED"
                },
                theme::ACCENT_FOCUS,
            )),
            RowTone::Normal,
        )
    } else {
        (
            format!(
                "{kind_prefix}{} • {} to pair & connect",
                dev.mac,
                glyphs.confirm()
            ),
            dev.is_controller
                .then_some(("GAMEPAD", theme::ACCENT_FOCUS)),
            RowTone::Normal,
        )
    };
    sub_item_row(ui, ctx, row_idx, display_name, &status, badge, tone)
}

/// Renders `Settings -> Controllers & Bluetooth -> Controller Detail` (rename, RGB lightbar color,
/// per-controller button mappings, battery info, and reset).
#[expect(
    clippy::too_many_lines,
    reason = "renders controller hardware summary card and all 4 detail actions in one sequential pass"
)]
pub(crate) fn show_controller_detail(
    ui: &mut egui::Ui,
    state: &AppState,
    ctx: RowCtx,
) -> Option<usize> {
    let mac_key = state.controller_detail_id.as_deref()?;
    let hw = state.system_ui.controllers_hw.iter().find(|c| {
        c.mac
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case(mac_key))
            || c.id.eq_ignore_ascii_case(mac_key)
    });
    let fallback_name = hw
        .map(|c| c.name.as_str())
        .or_else(|| {
            state
                .active_gamepad
                .as_ref()
                .filter(|gp| {
                    gp.profile_key
                        .as_deref()
                        .is_some_and(|k| k.eq_ignore_ascii_case(mac_key))
                })
                .map(|gp| gp.name.as_str())
        })
        .or_else(|| {
            if let ToolResult::Available(snap) = &state.system_ui.bluetooth {
                snap.devices
                    .iter()
                    .find(|d| d.mac.eq_ignore_ascii_case(mac_key))
                    .map(|d| d.name.as_str())
            } else {
                None
            }
        })
        .unwrap_or("Controller");
    let display_name = state
        .config
        .controller
        .display_name(Some(mac_key), fallback_name);
    let slot_idx = hw.map_or(0, |c| c.player_slot);
    let slot_label = format!("Player {}", slot_idx + 1);
    let bat_label = hw.and_then(|c| c.battery_percent).map_or_else(
        || "Unavailable".to_owned(),
        |pct| {
            if hw.is_some_and(|c| c.charging) {
                format!("{pct}% (Charging)")
            } else {
                format!("{pct}%")
            }
        },
    );
    let saved_color = state
        .config
        .controller
        .profile(mac_key)
        .and_then(|p| p.custom_color_rgb);
    let effective_rgb = saved_color.unwrap_or_else(|| player_slot_color(slot_idx));
    let color_label = saved_color.map_or_else(
        || {
            format!(
                "Auto ({} • P{})",
                format_controller_color(effective_rgb),
                slot_idx + 1
            )
        },
        format_controller_color,
    );

    let has_custom_mappings = state.config.controller.has_custom_mappings(mac_key);
    let mappings_status = if has_custom_mappings {
        "Custom (Remembered)"
    } else {
        "Global Default"
    };
    let ui_control_mode = state.controller_ui_control_mode(mac_key);
    let min_hw_slot = state
        .system_ui
        .controllers_hw
        .iter()
        .map(|c| c.player_slot)
        .min();
    let is_primary_slot = hw.is_some_and(|c| min_hw_slot == Some(c.player_slot));
    let ui_control_summary = if is_primary_slot {
        format!(
            "Primary (P{} • Saved: {})",
            slot_idx + 1,
            ui_control_mode.label()
        )
    } else {
        ui_control_mode.label().to_owned()
    };
    let has_bt_mac = hw.and_then(|c| c.mac.as_deref()).is_some()
        || crate::system::controller_hw::normalize_mac(mac_key).is_some();

    let mut clicked = None;
    for (idx, item) in ControllerDetailItem::ALL.iter().enumerate() {
        let hit = match item {
            ControllerDetailItem::Summary => focusable_info_card(
                ui,
                ctx,
                idx,
                display_name,
                &[
                    ("Hardware", fallback_name),
                    ("Player Slot", slot_label.as_str()),
                    ("Battery", bat_label.as_str()),
                    ("MAC / ID", mac_key),
                    ("Active Lightbar", color_label.as_str()),
                    ("Button Mappings", mappings_status),
                    ("Interface Control", ui_control_summary.as_str()),
                ],
            ),
            ControllerDetailItem::Rename => action_row(
                ui,
                ctx,
                idx,
                "Controller Name",
                &format!("Currently '{display_name}' • Select to rename"),
                RowTone::Normal,
            ),
            ControllerDetailItem::LightbarColor => {
                let sub = if !state.config.controller.lightbar_mode.manages_sysfs_leds() {
                    "Lightbar Mode is Off — switch it in Controllers & Bluetooth to apply"
                } else if hw.is_some_and(|c| !c.supports_led) {
                    "Remembered color (RGB LED requires DualSense / DualShock)"
                } else {
                    "Remembered by MAC address; overrides automatic player-slot color"
                };
                color_stepper_row(
                    ui,
                    ctx,
                    idx,
                    "Lightbar Color",
                    sub,
                    &color_label,
                    effective_rgb,
                )
            }
            ControllerDetailItem::ButtonMappings => {
                let (sub, badge) = if has_custom_mappings {
                    (
                        "Remembered button & hotkey overrides for this controller",
                        Some(("CUSTOM", theme::ACCENT_FOCUS)),
                    )
                } else {
                    (
                        "Using Global Default — select to customize for this controller",
                        Some(("GLOBAL", theme::ACCENT_MUTED)),
                    )
                };
                status_row(
                    ui,
                    ctx,
                    idx,
                    "Button Mappings & Hotkeys",
                    sub,
                    badge,
                    RowTone::Normal,
                )
            }
            ControllerDetailItem::UiControl => {
                let sub = if is_primary_slot {
                    "Player 1 always controls the UI • Setting applies when used as Player 2+"
                } else {
                    "Allow this controller to navigate Docked as Player 2+ (Off / Session / Always)"
                };
                stepper_row(
                    ui,
                    ctx,
                    idx,
                    "Interface Control",
                    sub,
                    ui_control_mode.label(),
                )
            }
            ControllerDetailItem::Disconnect => {
                let sub = if has_bt_mac {
                    "Disconnect this Bluetooth controller immediately"
                } else {
                    "USB controller — unplug cable to disconnect"
                };
                action_row(ui, ctx, idx, "Disconnect Controller", sub, RowTone::Danger)
            }
            ControllerDetailItem::ResetProfile => action_row(
                ui,
                ctx,
                idx,
                "Reset Name, Color & Mappings",
                "Restore hardware name, automatic lightbar color, UI control, and Global Default mappings",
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

/// Renders `Settings -> Controllers & Bluetooth -> Hotkeys & Button Remapping` (grouped, with
/// profile/device dropdown selector and per-controller restore-to-default).
#[expect(
    clippy::too_many_lines,
    reason = "renders profile selector, swap toggle, grouped hotkeys, and restore-defaults row in one pass"
)]
pub(crate) fn show_controller_remap(
    ui: &mut egui::Ui,
    state: &AppState,
    ctx: RowCtx,
) -> Option<usize> {
    let nav_glyphs = state.glyphs();
    let profile_key = state.remap_profile_id.as_deref();
    let profile_glyphs = state.glyphs_for_profile(profile_key);
    let mut clicked = None;
    let mut last_group: Option<HotkeyGroup> = None;

    for idx in 0..ControllerRemapItem::COUNT {
        let Some(item) = ControllerRemapItem::from_index(idx) else {
            continue;
        };
        match item {
            ControllerRemapItem::TargetProfile => section_header(ui, "MAPPING PROFILE"),
            ControllerRemapItem::SwapConfirmCancel => {}
            ControllerRemapItem::Action(action) => {
                let group = action.group();
                if last_group != Some(group) {
                    section_header(ui, group.header());
                    last_group = Some(group);
                }
            }
            ControllerRemapItem::ResetDefaults => section_header(ui, "RESET"),
        }

        let hit = match item {
            ControllerRemapItem::TargetProfile => {
                let (val_label, sub): (String, Cow<'_, str>) = match profile_key {
                    Some(key) => {
                        let name = state.remap_profile_display_name(key);
                        let status = if state.config.controller.has_custom_mappings(key) {
                            format!(
                                "Remembered custom mappings for {key} • Select or ◀/▶ to switch"
                            )
                        } else {
                            format!(
                                "Inheriting Global Default ({key}) — any edit saves for this controller"
                            )
                        };
                        (name, Cow::Owned(status))
                    }
                    None => (
                        "Global Default".to_owned(),
                        Cow::Borrowed(
                            "Applies to all controllers without custom mappings • Select or ◀/▶ to pick a device",
                        ),
                    ),
                };
                dropdown_row(
                    ui,
                    ctx,
                    idx,
                    "Target Controller / Profile",
                    &sub,
                    &val_label,
                )
            }
            ControllerRemapItem::SwapConfirmCancel => {
                let swapped = state
                    .config
                    .controller
                    .effective_swap_confirm_cancel(profile_key);
                let swap_sub = format!(
                    "Confirm: {}  •  Back: {}",
                    profile_glyphs.confirm(),
                    profile_glyphs.back()
                );
                toggle_row(ui, ctx, idx, "Swap Confirm & Back", &swap_sub, swapped)
            }
            ControllerRemapItem::Action(action) => {
                let summary =
                    format_action_bindings_summary(state, profile_key, action, profile_glyphs);
                action_row(ui, ctx, idx, action.label(), &summary, RowTone::Normal)
            }
            ControllerRemapItem::ResetDefaults => {
                if let Some(key) = profile_key {
                    let display_name = state.remap_profile_display_name(key);
                    let armed = matches!(
                        &state.pending_confirm,
                        Some(PendingConfirm::Inline(
                            ConfirmAction::ResetControllerProfileMappings { profile_key, .. }
                        )) if profile_key.eq_ignore_ascii_case(key)
                    );
                    if armed {
                        action_row(
                            ui,
                            ctx,
                            idx,
                            "Confirm Restore Defaults?",
                            &format!(
                                "Press {} again to restore '{}' to Global Default",
                                nav_glyphs.confirm(),
                                display_name
                            ),
                            RowTone::ConfirmArmed,
                        )
                    } else {
                        let sub = if state.config.controller.has_custom_mappings(key) {
                            format!(
                                "Clear custom mappings for '{display_name}' and inherit Global Default"
                            )
                        } else {
                            format!("'{display_name}' is already using Global Default mappings")
                        };
                        action_row(
                            ui,
                            ctx,
                            idx,
                            "Restore Default Mappings",
                            &sub,
                            RowTone::Danger,
                        )
                    }
                } else {
                    let armed = state.pending_confirm
                        == Some(PendingConfirm::Inline(
                            ConfirmAction::ResetControllerDefaults,
                        ));
                    if armed {
                        action_row(
                            ui,
                            ctx,
                            idx,
                            "Confirm Reset?",
                            &format!(
                                "Press {} again to reset all global hotkeys & bindings",
                                nav_glyphs.confirm()
                            ),
                            RowTone::ConfirmArmed,
                        )
                    } else {
                        action_row(
                            ui,
                            ctx,
                            idx,
                            "Reset All Hotkeys to Defaults",
                            "Restore default glyph style, cursor, trackpad, and global hotkeys",
                            RowTone::Danger,
                        )
                    }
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

/// Renders the multi-binding editor for a single [`HotkeyAction`] (supports adding multiple
/// gamepad buttons, gamepad combos, and keyboard/hardware keys to one function).
#[expect(
    clippy::too_many_lines,
    reason = "renders add-hotkey capture, optional primary button, bound list, and reset section in one pass"
)]
pub(crate) fn show_hotkey_detail(
    ui: &mut egui::Ui,
    state: &AppState,
    action: HotkeyAction,
    ctx: RowCtx,
) -> Option<usize> {
    let profile_key = state.remap_profile_id.as_deref();
    let glyphs = state.glyphs_for_profile(profile_key);
    let nav_glyphs = state.glyphs();
    let now = Instant::now();
    let mut clicked = None;
    let mut idx = 0;

    let capturing_add = state
        .remap_capture
        .filter(|cap| cap.action == action && !cap.replace_primary);
    let capturing_primary = state
        .remap_capture
        .filter(|cap| cap.action == action && cap.replace_primary);

    section_header(ui, "ADD HOTKEY");
    let (add_sub, add_tone): (Cow<'_, str>, RowTone) = if let Some(cap) = capturing_add {
        let secs = cap
            .expires_at
            .saturating_duration_since(now)
            .as_secs()
            .max(1);
        (
            Cow::Owned(format!(
                "Press gamepad button, hold+press combo, or keyboard/Fn key... ({secs}s — {}/Esc to cancel)",
                nav_glyphs.menu()
            )),
            RowTone::ConfirmArmed,
        )
    } else {
        (
            Cow::Borrowed(
                "Bind an additional gamepad button, combo (hold + press), or keyboard / Fn key",
            ),
            RowTone::Normal,
        )
    };
    if action_row(ui, ctx, idx, "+ Add Hotkey", &add_sub, add_tone) {
        clicked = Some(idx);
    }
    ui.add_space(8.0);
    idx += 1;

    if let HotkeyAction::Nav(nav) = action {
        section_header(ui, "PRIMARY CONTROLLER BUTTON");
        let (sub, tone): (Cow<'_, str>, RowTone) = if let Some(cap) = capturing_primary {
            let secs = cap
                .expires_at
                .saturating_duration_since(now)
                .as_secs()
                .max(1);
            (
                Cow::Owned(format!(
                    "Press new primary button... ({secs}s — {} to cancel)",
                    nav_glyphs.menu()
                )),
                RowTone::ConfirmArmed,
            )
        } else {
            (
                Cow::Owned(format!(
                    "Currently {} • Press {} to change primary button",
                    glyphs.action_label(nav),
                    nav_glyphs.confirm()
                )),
                RowTone::Normal,
            )
        };
        if action_row(ui, ctx, idx, "Primary Gamepad Button", &sub, tone) {
            clicked = Some(idx);
        }
        ui.add_space(8.0);
        idx += 1;
    }

    let bindings = state
        .config
        .controller
        .effective_hotkeys(profile_key)
        .list(action);
    section_header(ui, "ASSIGNED HOTKEYS");
    if bindings.is_empty() {
        if focusable_info_card(
            ui,
            ctx,
            idx,
            "No Additional Hotkeys",
            &[(
                "Tip",
                "Select '+ Add Hotkey' above to bind gamepad or keyboard keys",
            )],
        ) {
            clicked = Some(idx);
        }
        ui.add_space(8.0);
        idx += 1;
    } else {
        nested_dropdown_container(ui, 16.0, |ui| {
            for (pos, &binding) in bindings.iter().enumerate() {
                let kind_badge = match binding {
                    HotkeyBinding::Gamepad { .. } => ("GAMEPAD", theme::ACCENT_FOCUS),
                    HotkeyBinding::GamepadCombo { .. } => ("COMBO", theme::ACCENT_SUCCESS),
                    HotkeyBinding::Keyboard { .. } => ("KEYBOARD", theme::ACCENT_WARNING),
                };
                let title = format_hotkey_binding(glyphs, binding);
                let sub = format!("Press {} to remove this hotkey", nav_glyphs.confirm());
                if sub_item_row(
                    ui,
                    ctx,
                    idx,
                    &title,
                    &sub,
                    Some(kind_badge),
                    RowTone::Normal,
                ) {
                    clicked = Some(idx);
                }
                if pos + 1 < bindings.len() {
                    ui.add_space(5.0);
                }
                idx += 1;
            }
        });
        ui.add_space(8.0);
    }

    section_header(ui, "RESET");
    if action_row(
        ui,
        ctx,
        idx,
        "Reset This Action",
        "Restore default hotkeys for this function",
        RowTone::Danger,
    ) {
        clicked = Some(idx);
    }

    clicked
}

fn format_action_bindings_summary(
    state: &AppState,
    profile_key: Option<&str>,
    action: HotkeyAction,
    glyphs: crate::input::ButtonGlyphs<'_>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let HotkeyAction::Nav(nav) = action {
        parts.push(glyphs.action_label(nav).to_owned());
    }
    for &binding in state
        .config
        .controller
        .effective_hotkeys(profile_key)
        .list(action)
    {
        let label = format_hotkey_binding(glyphs, binding);
        if !parts.contains(&label) {
            parts.push(label);
        }
    }
    if parts.is_empty() {
        "Unbound — select to add hotkeys".to_owned()
    } else {
        format!("Bound: {}  •  Select to manage", parts.join("  +  "))
    }
}

/// Renders `Settings -> System` (Performance Mode, Perf Stats, Power & Sleep, Updates, and About).
#[expect(
    clippy::too_many_lines,
    reason = "renders Performance Mode, Perf Stats, Power & Sleep, Updates, and About card in one pass"
)]
pub(crate) fn show_system_pane(
    ui: &mut egui::Ui,
    state: &AppState,
    ctx: RowCtx,
    current_tag: &str,
) -> Option<usize> {
    let mut clicked = None;

    section_header(ui, "SYSTEM");
    let update_status: Cow<'_, str> = if let Some(release) = state.available_update.as_ref() {
        Cow::Owned(format!("{} available", release.tag))
    } else if state.checking_updates {
        Cow::Borrowed("Checking for updates...")
    } else {
        Cow::Borrowed("Up to date")
    };

    for (idx, &row) in SystemSettingRow::ALL.iter().enumerate() {
        match row {
            SystemSettingRow::PerformanceMode => section_header(ui, "PERFORMANCE"),
            SystemSettingRow::Language => section_header(ui, "LANGUAGE & REGION"),
            SystemSettingRow::AutoSleep => section_header(ui, "POWER & SLEEP"),
            SystemSettingRow::SshServer => section_header(ui, "REMOTE ACCESS"),
            SystemSettingRow::AutoUpdates => section_header(ui, "UPDATES"),
            SystemSettingRow::AboutDetails => section_header(ui, "ABOUT"),
            _ => {}
        }

        let hit = match row {
            SystemSettingRow::About => focusable_info_card(
                ui,
                ctx,
                idx,
                "Docked",
                &[("Version", current_tag), ("Status", update_status.as_ref())],
            ),
            SystemSettingRow::PerformanceMode => toggle_row(
                ui,
                ctx,
                idx,
                "Performance Mode",
                "Snap transitions to instant, use flat crisp borders, and lengthen background polling",
                state.config.performance_mode,
            ),
            SystemSettingRow::ShowPerfStats => toggle_row(
                ui,
                ctx,
                idx,
                "Show Performance Stats",
                "Show corner diagnostic HUD with FPS, frame time, activity state, gamepads, CPU, and RSS",
                state.config.show_perf_stats,
            ),
            SystemSettingRow::ResourceMonitor => action_row(
                ui,
                ctx,
                idx,
                "Resource Monitor",
                "View live CPU, RAM, GPU, temperature, and storage usage (active only while open)",
                RowTone::Normal,
            ),
            SystemSettingRow::Language => stepper_row(
                ui,
                ctx,
                idx,
                "Language",
                "System locale and Moonlight interface language",
                state.config.locale.language.label(),
            ),
            SystemSettingRow::Country => stepper_row(
                ui,
                ctx,
                idx,
                "Country / Region",
                "Timezone and Wi-Fi regulatory domain (5 GHz / 6 GHz channels)",
                state.config.locale.country.label(),
            ),
            SystemSettingRow::AutoSleep => stepper_row(
                ui,
                ctx,
                idx,
                "Auto-Sleep",
                "Automatically suspend after inactivity (suppressed during streams)",
                state.config.power.auto_sleep.label(),
            ),
            SystemSettingRow::ScreenOff => stepper_row(
                ui,
                ctx,
                idx,
                "Screen Off When Idle",
                "Dim or blank the display after inactivity (wakes on any input)",
                state.config.power.screen_off.label(),
            ),
            SystemSettingRow::LidClose => stepper_row(
                ui,
                ctx,
                idx,
                "When Lid Closes",
                "Stay awake docked to a TV or suspend when closing the laptop lid",
                state.config.power.lid_close.label(),
            ),
            SystemSettingRow::SshServer => {
                let (ssh_on, ssh_sub): (bool, Cow<'_, str>) = if state.system_ui.ssh_busy {
                    let cur_on = matches!(
                        state.system_ui.ssh_status,
                        ToolResult::Available(s) if s.active
                    );
                    (
                        cur_on,
                        Cow::Borrowed("Installing or updating OpenSSH server..."),
                    )
                } else {
                    match &state.system_ui.ssh_status {
                        ToolResult::Available(status) if status.active => {
                            let ip_hint = state
                                .system_ui
                                .device_network_info
                                .as_ref()
                                .and_then(crate::system::wifi::DeviceNetworkInfo::primary_ipv4);
                            let sub = match ip_hint {
                                Some(ip) => Cow::Owned(format!("Enabled on port 22 • ssh {ip}")),
                                None => Cow::Borrowed("Enabled on port 22 for remote access"),
                            };
                            (true, sub)
                        }
                        ToolResult::Available(status) if status.installed => (
                            false,
                            Cow::Borrowed(
                                "Installed and turned off — toggle ON to allow remote SSH access",
                            ),
                        ),
                        ToolResult::Available(_) => (
                            false,
                            Cow::Borrowed(
                                "Not installed — toggle ON to install & enable OpenSSH server",
                            ),
                        ),
                        ToolResult::Unavailable(msg) | ToolResult::Error(msg) => {
                            (false, Cow::Borrowed(msg.as_str()))
                        }
                    }
                };
                toggle_row(ui, ctx, idx, "SSH Server", &ssh_sub, ssh_on)
            }
            SystemSettingRow::AutoUpdates => toggle_row(
                ui,
                ctx,
                idx,
                "Automatic Updates",
                "Check GitHub Releases on startup for newer versions",
                state.config.check_updates_on_startup,
            ),
            SystemSettingRow::CheckForUpdates => {
                if let Some(release) = state.pending_restart_release.as_ref() {
                    let sub = format!("{} installed — select to restart", release.tag);
                    status_row(
                        ui,
                        ctx,
                        idx,
                        "Restart to Apply Update",
                        &sub,
                        Some(("RESTART", theme::ACCENT_SUCCESS)),
                        RowTone::Normal,
                    )
                } else if let Some(release) = state.available_update.as_ref() {
                    let sub = format!("Current {current_tag} → {} ready", release.tag);
                    status_row(
                        ui,
                        ctx,
                        idx,
                        "Update Available",
                        &sub,
                        Some(("INSTALL", theme::ACCENT_SUCCESS)),
                        RowTone::Normal,
                    )
                } else if state.checking_updates {
                    action_row(
                        ui,
                        ctx,
                        idx,
                        "Check for Updates",
                        "Checking GitHub Releases...",
                        RowTone::Normal,
                    )
                } else {
                    action_row(
                        ui,
                        ctx,
                        idx,
                        "Check for Updates",
                        &format!("Current version: {current_tag}"),
                        RowTone::Normal,
                    )
                }
            }
            SystemSettingRow::AboutDetails => {
                let pad_label = state
                    .active_gamepad
                    .as_ref()
                    .map_or("None (Keyboard fallback)", |gp| gp.name.as_str());
                focusable_info_card(
                    ui,
                    ctx,
                    idx,
                    "Docked",
                    &[
                        ("Version", current_tag),
                        ("Language", state.config.locale.language.label()),
                        ("Country / Region", state.config.locale.country.label()),
                        ("Moonlight", &state.resolved_moonlight_bin),
                        ("Controller", pad_label),
                    ],
                )
            }
        };

        if hit {
            clicked = Some(idx);
        }
        ui.add_space(8.0);
    }

    clicked
}

/// Renders `Settings -> Power` (Suspend, Restart, Shut Down, Exit to Terminal).
pub(crate) fn show_power_page(ui: &mut egui::Ui, state: &AppState, ctx: RowCtx) -> Option<usize> {
    let glyphs = state.glyphs();
    let mut clicked = None;

    section_header(ui, "POWER ACTIONS");
    for (idx, item) in PowerMenuItem::ALL.iter().enumerate() {
        let hit = match item {
            PowerMenuItem::Suspend => {
                let armed =
                    state.pending_confirm == Some(PendingConfirm::Inline(ConfirmAction::Suspend));
                if armed {
                    action_row(
                        ui,
                        ctx,
                        idx,
                        "Confirm Suspend?",
                        &format!("Press {} again to suspend", glyphs.confirm()),
                        RowTone::ConfirmArmed,
                    )
                } else {
                    action_row(
                        ui,
                        ctx,
                        idx,
                        PowerAction::Suspend.label(),
                        "Enter low-power sleep mode",
                        RowTone::Normal,
                    )
                }
            }
            PowerMenuItem::Reboot => action_row(
                ui,
                ctx,
                idx,
                "Restart",
                "Restart the console",
                RowTone::Danger,
            ),
            PowerMenuItem::PowerOff => action_row(
                ui,
                ctx,
                idx,
                "Shut Down",
                "Shut down the console",
                RowTone::Danger,
            ),
            PowerMenuItem::ExitToTerminal => action_row(
                ui,
                ctx,
                idx,
                "Exit to Terminal",
                "Close launcher and return to login terminal",
                RowTone::Normal,
            ),
        };
        if hit {
            clicked = Some(idx);
        }
        ui.add_space(10.0);
    }

    clicked
}
