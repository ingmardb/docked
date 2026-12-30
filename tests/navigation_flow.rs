//! End-to-end integration tests for fullscreen Settings, strict bindings, OSK, Moonlight, and BT.

use std::path::PathBuf;

use docked::addons::InstalledAddon;
use docked::addons::manifest::AddonManifest;
use docked::addons::service::AddonEvent;
use docked::config::{
    AppConfig, AppLanguage, AutoSleepTimeout, BindableAction, ControllerButton, CountryRegion,
    FrameRate, GlyphStyle, HostConfig, LidCloseAction, Resolution,
};
use docked::input::{
    ActiveGamepadInfo, ControllerLiveState, ControllerModel, DetectedControllerType, NavAction,
    PromptStyle,
};
use docked::moonlight::AppsLoadError;
use docked::moonlight::service::MoonlightEvent;
use docked::state::navigation::{
    AddonsPage, FocusRegion, LibraryView, SettingsCategory, SettingsPane, SettingsSubPage,
    SystemSettingRow, TopBarButton,
};
use docked::state::{
    AppCommand, AppState, ConfirmAction, PendingConfirm, TESTER_HOLD_EXIT_DURATION, TileKind,
    TileStatus,
};
use docked::system::ToolResult;
use docked::system::bluetooth::{BluetoothDevice, BluetoothSnapshot};
use docked::system::power::PowerAction;
use docked::system::service::SystemEvent;
use docked::system::updater::{ReleaseInfo, SemVer};
use docked::system::wifi::{WifiNetwork, WifiSnapshot};

#[test]
fn strict_bindings_enforce_options_for_settings_and_share_for_addons_only() {
    let mut state = AppState::default();
    assert_eq!(state.focus, FocusRegion::Library { index: 0 });

    // Bumpers (L1/R1) must NEVER open Settings or Addons from the Library.
    state.handle_controller_button(ControllerButton::LeftBumper);
    assert_eq!(state.focus, FocusRegion::Library { index: 0 });
    state.handle_controller_button(ControllerButton::RightBumper);
    assert_eq!(state.focus, FocusRegion::Library { index: 0 });

    // Options/Menu (Start) opens fullscreen Settings.
    state.handle_controller_button(ControllerButton::Start);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::Streaming,
            pane: SettingsPane::Categories,
        }
    );

    // Inside Settings, bumpers switch categories cleanly.
    state.handle_controller_button(ControllerButton::RightBumper);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::DisplayAndAudio,
            pane: SettingsPane::Categories,
        }
    );
    state.handle_controller_button(ControllerButton::LeftBumper);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::Streaming,
            pane: SettingsPane::Categories,
        }
    );

    // Options/Menu closes Settings back to Library.
    state.handle_controller_button(ControllerButton::Start);
    assert_eq!(state.focus, FocusRegion::Library { index: 0 });

    // Share/Create/View (Select) opens and toggles Settings -> Addons.
    state.handle_controller_button(ControllerButton::Select);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::Addons,
            pane: SettingsPane::Content { index: 0 },
        }
    );
    state.handle_controller_button(ControllerButton::Select);
    assert_eq!(state.focus, FocusRegion::Library { index: 0 });
}

#[test]
fn modals_and_osk_block_global_settings_and_addons_toggles() {
    let mut state = AppState::default();

    // Update modal blocks Options/Share.
    state.apply_system_event(SystemEvent::UpdateCheckFinished {
        manual: false,
        result: Ok(ReleaseInfo {
            tag: "v9.9.9".to_owned(),
            version: SemVer {
                major: 9,
                minor: 9,
                patch: 9,
            },
            notes: "Update".to_owned(),
        }),
    });
    assert!(state.update_modal.is_some());
    state.handle_controller_button(ControllerButton::Start);
    state.handle_controller_button(ControllerButton::Select);
    assert!(state.update_modal.is_some());
    assert_eq!(state.focus, FocusRegion::Library { index: 0 });
    state.dismiss_update_modal();

    // Confirm modal blocks Options/Share.
    state.open_confirm_modal(ConfirmAction::Reboot);
    state.handle_controller_button(ControllerButton::Start);
    state.handle_controller_button(ControllerButton::Select);
    assert!(state.pending_confirm.is_some());
    state.dismiss_confirm();

    // OSK keeps Start as Done/Submit without opening Settings.
    state.open_osk(docked::state::osk::OskTarget::DemoInput);
    state.handle_controller_button(ControllerButton::South); // 'q'
    state.handle_controller_button(ControllerButton::Start); // submit
    assert!(state.osk.is_none());
    assert_eq!(state.demo_input_text, "q");
    assert_eq!(state.focus, FocusRegion::Library { index: 0 });
}

#[test]
fn controller_can_navigate_system_performance_and_power_sleep_settings() {
    let mut state = AppState::default();
    assert!(!state.config.performance_mode);
    assert_eq!(state.config.power.auto_sleep, AutoSleepTimeout::Never);
    assert_eq!(state.config.power.lid_close, LidCloseAction::DoNothing);

    state.handle_action(NavAction::Up);
    assert_eq!(state.focus, FocusRegion::TopBar(TopBarButton::Settings));
    state.handle_action(NavAction::Confirm);

    // Move to System.
    for _ in 0..SettingsCategory::System.index() {
        state.handle_action(NavAction::Down);
    }
    state.handle_action(NavAction::Confirm); // enter System content (index 0 = About card)
    state.handle_action(NavAction::Confirm); // selectable no-op
    assert!(!state.config.performance_mode);
    state.handle_action(NavAction::Down); // index 1 = Performance Mode
    state.handle_action(NavAction::Confirm);
    assert!(state.config.performance_mode);

    // Index 2: Show Performance Stats toggle.
    state.handle_action(NavAction::Down);
    assert!(!state.config.show_perf_stats);
    state.handle_action(NavAction::Confirm);
    assert!(state.config.show_perf_stats);

    // Index 3: Resource Monitor row -> step past to Index 4 (Language).
    state.handle_action(NavAction::Down);
    state.handle_action(NavAction::Down);
    state.handle_action(NavAction::Right);
    assert_eq!(state.config.locale.language, AppLanguage::EnglishUs);

    // Index 3: Country / Region -> Right advances Auto -> United States (US).
    state.handle_action(NavAction::Down);
    state.handle_action(NavAction::Right);
    assert_eq!(state.config.locale.country, CountryRegion::UnitedStates);

    // Index 4: Auto-Sleep -> Right advances Never -> 15 min.
    state.handle_action(NavAction::Down);
    state.handle_action(NavAction::Right);
    assert_eq!(state.config.power.auto_sleep, AutoSleepTimeout::Min15);

    // Index 6: Lid Close -> Right toggles DoNothing -> Suspend.
    state.handle_action(NavAction::Down); // ScreenOff
    state.handle_action(NavAction::Down); // LidClose
    state.handle_action(NavAction::Right);
    assert_eq!(state.config.power.lid_close, LidCloseAction::Suspend);
    let cmds = state.drain_commands();
    assert!(cmds.contains(&AppCommand::SyncPerformanceMode(true)));
    assert!(cmds.contains(&AppCommand::UpdatePowerPolicy));
    assert!(cmds.contains(&AppCommand::ApplyLanguage(AppLanguage::EnglishUs)));
    assert!(cmds.contains(&AppCommand::ApplyCountry(CountryRegion::UnitedStates)));
    assert!(cmds.contains(&AppCommand::SyncMoonlightConf));
}

#[test]
fn controller_can_enter_addon_repo_url_via_osk_and_submit() {
    let mut state = AppState::default();

    state.handle_action(NavAction::ToggleAddons);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::Addons,
            pane: SettingsPane::Content { index: 0 },
        }
    );

    state.handle_action(NavAction::Confirm);
    assert!(state.osk.is_some());

    state.handle_action(NavAction::Confirm); // 'q'
    state.handle_action(NavAction::Down); // 'a'
    state.handle_action(NavAction::Confirm); // 'a'
    state.handle_action(NavAction::OskSubmit); // submit

    assert!(state.osk.is_none());
    assert_eq!(state.addon_repo_url, "qa");
}

#[test]
fn cancelling_osk_preserves_existing_text() {
    let mut state = AppState::new(AppConfig::default());
    state.addon_repo_url = "existing/repo".to_owned();

    state.handle_action(NavAction::ToggleAddons);
    state.handle_action(NavAction::Confirm);
    state.handle_action(NavAction::Confirm);
    state.handle_action(NavAction::Back);

    assert!(state.osk.is_none());
    assert_eq!(state.addon_repo_url, "existing/repo");
}

#[test]
fn controller_can_add_host_via_osk_and_emit_save_and_sync() {
    let mut state = AppState::default();

    // Home -> Moonlight -> Add Streaming PC -> Settings -> Streaming -> AddHost sub-page.
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.library_view, LibraryView::MoonlightHosts);
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::Streaming,
            pane: SettingsPane::Content { index: 0 },
        }
    );
    assert_eq!(state.settings_sub_page, SettingsSubPage::AddHost);
    assert!(
        state
            .drain_commands()
            .contains(&AppCommand::StartHostDiscovery)
    );

    // With no discovered hosts yet, row 0 is "Enter IP Address or Hostname Manually".
    state.handle_action(NavAction::Confirm);
    assert!(state.osk.is_some());

    if let Some(osk) = state.osk.as_mut() {
        for ch in "192.168.1.42".chars() {
            osk.push_char(ch);
        }
    }
    state.handle_action(NavAction::OskSubmit);

    assert_eq!(state.config.hosts.len(), 1);
    assert_eq!(state.config.hosts[0].address, "192.168.1.42");
    assert_eq!(
        state.settings_sub_page,
        SettingsSubPage::HostDetail { host_index: 0 }
    );

    let commands = state.drain_commands();
    assert!(commands.contains(&AppCommand::SaveConfig));
    assert!(commands.contains(&AppCommand::SyncConfig));
}

#[test]
fn online_host_apps_populate_library_and_launch_stream_command() {
    let config = AppConfig {
        hosts: vec![HostConfig::new("h1", "Gaming PC", "192.168.1.42")],
        ..AppConfig::default()
    };
    let mut state = AppState::new(config);

    state.apply_moonlight_event(MoonlightEvent::HostStatusChanged {
        host_id: "h1".to_owned(),
        online: true,
    });
    state.apply_moonlight_event(MoonlightEvent::AppsLoaded {
        host_id: "h1".to_owned(),
        apps: Ok(vec!["Desktop".to_owned(), "Cyberpunk 2077".to_owned()]),
    });

    // Home shows the Moonlight app tile (not individual games).
    assert_eq!(state.library_view, LibraryView::Home);
    assert_eq!(state.tiles.len(), 1);
    assert_eq!(state.tiles[0].title, "Moonlight");
    assert_eq!(state.tiles[0].status, TileStatus::Online);

    // Click Moonlight -> select Gaming PC -> see installed Moonlight apps.
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.library_view, LibraryView::MoonlightHosts);
    assert_eq!(state.tiles[0].title, "Gaming PC");

    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.library_view,
        LibraryView::MoonlightHostApps {
            host_id: "h1".to_owned(),
        }
    );
    assert_eq!(state.tiles[0].title, "Desktop");
    assert_eq!(state.tiles[0].status, TileStatus::Online);

    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::LaunchStream {
            host_id: "h1".to_owned(),
            app_name: "Desktop".to_owned(),
        }]
    );
}

#[test]
fn pairing_modal_displays_pin_and_cancels_on_back() {
    let config = AppConfig {
        hosts: vec![HostConfig::new("h1", "Gaming PC", "192.168.1.42")],
        ..AppConfig::default()
    };
    let mut state = AppState::new(config);

    // Open Settings -> Streaming -> enter content -> host 0 (index 1) -> Pair PC (index 0).
    state.handle_action(NavAction::Menu);
    state.handle_action(NavAction::Confirm); // Streaming content
    state.handle_action(NavAction::Down); // host 0
    state.handle_action(NavAction::Confirm); // HostDetail
    state.handle_action(NavAction::Confirm); // Pair PC

    assert!(state.pairing_modal.is_some());
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::StartPair {
            host_id: "h1".to_owned(),
        }]
    );

    state.apply_moonlight_event(MoonlightEvent::PairPin {
        host_id: "h1".to_owned(),
        pin: "4829".to_owned(),
    });
    assert_eq!(
        state.pairing_modal.as_ref().and_then(|m| m.pin.as_deref()),
        Some("4829")
    );

    state.handle_action(NavAction::Back);
    assert!(state.pairing_modal.is_none());
    assert_eq!(state.drain_commands(), vec![AppCommand::CancelPair]);
}

#[test]
fn stream_settings_adjust_via_controller_left_and_right_and_sync_conf() {
    let mut state = AppState::default();
    assert_eq!(state.config.stream.resolution, Resolution::P1080);
    assert_eq!(state.config.stream.fps, FrameRate::Fps60);

    state.handle_action(NavAction::Menu);
    state.handle_action(NavAction::Confirm); // Streaming content (0 = AddHost, 1 = Resolution, 2 = FrameRate)
    state.handle_action(NavAction::Down); // Resolution
    state.handle_action(NavAction::Right); // 1080p -> 1440p
    assert_eq!(state.config.stream.resolution, Resolution::P1440);

    state.handle_action(NavAction::Down); // FrameRate
    state.handle_action(NavAction::Left); // 60 -> 30
    assert_eq!(state.config.stream.fps, FrameRate::Fps30);
    assert!(
        state
            .drain_commands()
            .contains(&AppCommand::SyncMoonlightConf)
    );
}

#[test]
fn reference_steamlink_example_manifest_parses_and_validates() {
    let manifest_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("steamlink-addon");
    let manifest = AddonManifest::load_from_dir(&manifest_path).unwrap();
    assert_eq!(manifest.id, "steam-link");
    assert_eq!(manifest.name, "Steam Link");
    assert_eq!(manifest.schema_version, 1);
    assert!(manifest.install_cmd.is_some());
    assert!(manifest.uninstall_cmd.is_some());
}

#[test]
fn installed_addon_appears_in_library_and_supports_two_step_uninstall() {
    let mut state = AppState::default();
    let manifest = AddonManifest::parse_str(
        "id = \"retroarch\"\nname = \"RetroArch\"\nversion = \"1.19.1\"\nlaunch_cmd = \"retroarch\"\n",
    )
    .unwrap();
    let addon = InstalledAddon {
        manifest,
        dir: PathBuf::from("/tmp/retroarch"),
        icon_path: None,
    };

    state.apply_addon_event(AddonEvent::CatalogLoaded(vec![addon]));
    assert!(
        state
            .tiles
            .iter()
            .any(|t| t.kind == TileKind::Addon && t.title == "RetroArch")
    );

    state.handle_action(NavAction::ToggleAddons);
    state.handle_action(NavAction::Down);
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.addons_page, AddonsPage::Detail { addon_index: 0 });

    state.handle_action(NavAction::Down);
    state.handle_action(NavAction::Down);
    state.handle_action(NavAction::Confirm);
    assert!(matches!(
        state.pending_confirm,
        Some(PendingConfirm::Modal {
            action: ConfirmAction::UninstallAddon { .. },
            confirm_focused: false,
        })
    ));

    state.handle_action(NavAction::Right);
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::UninstallAddon {
            addon_id: "retroarch".to_owned(),
        }]
    );
}

#[test]
fn controller_auto_detection_and_remapping_update_glyphs_and_behavior() {
    let mut state = AppState::default();
    assert_eq!(state.glyphs().prompt_style(), PromptStyle::Keyboard);
    assert_eq!(state.glyphs().open_settings(), "[Esc]");
    assert_eq!(state.glyphs().open_addons(), "[F2]");

    state.status.connected_gamepads = 1;
    state.active_gamepad = Some(ActiveGamepadInfo {
        name: "DualSense Wireless Controller".to_owned(),
        detected_type: DetectedControllerType::PlayStation,
        model: ControllerModel::DualSense,
        vendor_id: Some(0x054C),
        product_id: Some(0x0CE6),
        profile_key: None,
    });
    assert_eq!(state.glyphs().prompt_style(), PromptStyle::PlayStation);
    assert_eq!(state.glyphs().confirm(), "[×]");
    assert_eq!(state.glyphs().open_settings(), "[Options]");
    assert_eq!(state.glyphs().open_addons(), "[Share]");

    // Navigate to Controllers & Bluetooth -> Hotkeys & Button Remapping -> Confirm -> Primary Button.
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 0 },
    );
    let remap_row_idx =
        state.settings_content_item_count(SettingsCategory::ControllersAndBluetooth) - 1;
    state.activate_settings_row(SettingsCategory::ControllersAndBluetooth, remap_row_idx);
    assert_eq!(state.settings_sub_page, SettingsSubPage::ControllerRemap);

    // Row 0 = Target Profile, Row 1 = Swap Confirm & Back, Row 2 = Confirm.
    state.handle_action(NavAction::Down);
    state.handle_action(NavAction::Down);
    state.handle_action(NavAction::Confirm); // Open HotkeyDetail for Confirm
    assert_eq!(
        state.settings_sub_page,
        SettingsSubPage::HotkeyDetail {
            action: docked::config::HotkeyAction::Nav(BindableAction::Confirm),
        }
    );

    state.handle_action(NavAction::Down); // Primary Gamepad Button (index 1)
    state.handle_action(NavAction::Confirm); // Enter primary capture for Confirm
    assert!(state.remap_capture.is_some());

    state.handle_controller_button(ControllerButton::North);
    state.handle_controller_button_released(ControllerButton::North);
    assert!(state.remap_capture.is_none());
    assert_eq!(
        state
            .config
            .controller
            .effective_button(BindableAction::Confirm),
        ControllerButton::North
    );
    assert_eq!(state.glyphs().confirm(), "[△]");

    state.config.controller.glyph_style = GlyphStyle::Xbox;
    assert_eq!(state.glyphs().confirm(), "[Y]");
}

#[test]
fn power_reboot_and_exit_to_terminal_work_from_top_bar_and_settings() {
    let mut state = AppState::default();

    state.handle_action(NavAction::Up);
    state.handle_action(NavAction::Right);
    assert_eq!(state.focus, FocusRegion::TopBar(TopBarButton::Power));
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::Power,
            pane: SettingsPane::Content { index: 0 },
        }
    );
    let _ = state.drain_commands();

    // Index 0: Exit to Terminal (top of Power actions) -> emits AppCommand::ExitToTerminal.
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.drain_commands(), vec![AppCommand::ExitToTerminal]);

    // Index 2: Restart (0=ExitToTerminal, 1=Suspend, 2=Reboot) -> opens modal confirm.
    state.handle_action(NavAction::Down); // Suspend
    state.handle_action(NavAction::Down); // Reboot
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.pending_confirm,
        Some(PendingConfirm::Modal {
            action: ConfirmAction::Reboot,
            confirm_focused: false,
        })
    );
    state.handle_action(NavAction::Right);
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::ExecutePowerAction(PowerAction::Reboot)]
    );
}

#[test]
fn async_wifi_shrink_clamps_settings_focus() {
    let mut state = AppState::default();
    state.apply_system_event(SystemEvent::WifiLoaded(ToolResult::Available(
        WifiSnapshot {
            powered: true,
            networks: vec![
                WifiNetwork {
                    in_use: false,
                    ssid: "Net1".to_owned(),
                    signal: 80,
                    security: "WPA2".to_owned(),
                },
                WifiNetwork {
                    in_use: false,
                    ssid: "Net2".to_owned(),
                    signal: 60,
                    security: "WPA2".to_owned(),
                },
            ],
        },
    )));

    // Expand Show Networks first: 0=Active Network card, 1=Device IP & MAC, 2=Test Target,
    // 3=Run Test, 4=Wi-Fi toggle, 5=Show/Hide Networks, 6=Rescan, 7=Disconnect, 8=Net1, 9=Net2, 10=WoL.
    state.open_settings_category(
        SettingsCategory::Network,
        SettingsPane::Content { index: 5 },
    );
    state.handle_action(NavAction::Confirm);
    assert!(state.system_ui.wifi_networks_expanded);

    state.open_settings_category(
        SettingsCategory::Network,
        SettingsPane::Content { index: 10 },
    );
    state.apply_system_event(SystemEvent::WifiLoaded(ToolResult::Available(
        WifiSnapshot {
            powered: true,
            networks: Vec::new(),
        },
    )));
    // Network rows when expanded with 0 nets:
    // 0=Active Network card, 1=Device IP & MAC, 2=Test Target, 3=Run Test, 4=Wi-Fi toggle,
    // 5=Hide Networks, 6=Rescan, 7=Disconnect, 8=Add Streaming PC (WoL).
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::Network,
            pane: SettingsPane::Content { index: 8 },
        }
    );
}

#[test]
fn controller_tester_requires_hold_on_back_to_exit() {
    let mut state = AppState::default();
    state.status.connected_gamepads = 1;
    state.active_gamepad = Some(ActiveGamepadInfo {
        name: "DualSense Wireless Controller".to_owned(),
        detected_type: DetectedControllerType::PlayStation,
        model: ControllerModel::DualSense,
        vendor_id: Some(0x054C),
        product_id: Some(0x0CE6),
        profile_key: None,
    });

    state.open_controller_tester();
    assert!(state.controller_tester.is_some());

    let t0 = std::time::Instant::now();
    let mut live = ControllerLiveState::default();
    live.set_button(ControllerButton::East, true);
    state.apply_live_controller_state(live, t0);
    assert!(state.controller_tester.is_some());

    state.tick_controller_tester(t0 + TESTER_HOLD_EXIT_DURATION);
    assert!(state.controller_tester.is_none());
}

#[test]
fn live_bluetooth_scan_stops_automatically_when_leaving_category_or_pairing() {
    let mut state = AppState::default();
    state.apply_system_event(SystemEvent::BluetoothLoaded(ToolResult::Available(
        BluetoothSnapshot {
            powered: true,
            devices: vec![BluetoothDevice {
                mac: "AA:BB:CC:DD:EE:FF".to_owned(),
                name: "DualSense Wireless Controller".to_owned(),
                paired: false,
                connected: false,
                is_controller: true,
                rssi: Some(-50),
                auto_pair_eligible: true,
                battery_percent: Some(80),
            }],
        },
    )));

    // Bluetooth starts collapsed: 0=Bluetooth, 1=Show Devices, 2=AutoConnect, 3=AutoPair.
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 1 }, // Show Devices
    );
    let _ = state.drain_commands();

    // Expanding Show Devices opens dropdown DIRECTLY beneath row 1:
    // 2=Scan for Devices, 3=controller device row, 4=AutoConnect, 5=AutoPair.
    state.handle_action(NavAction::Confirm);
    assert!(state.system_ui.bluetooth_devices_expanded);
    let _ = state.drain_commands();

    state.handle_action(NavAction::Down); // Scan for Devices (2)
    state.handle_action(NavAction::Confirm);
    assert!(state.system_ui.bluetooth_scanning);
    assert!(
        state
            .drain_commands()
            .contains(&AppCommand::StartBluetoothScan)
    );

    // Selecting row 3 (controller) stops scanning and pairs/connects.
    state.handle_action(NavAction::Down);
    state.handle_action(NavAction::Confirm);
    assert!(!state.system_ui.bluetooth_scanning);
    let cmds = state.drain_commands();
    assert!(cmds.contains(&AppCommand::StopBluetoothScan));
    assert!(cmds.contains(&AppCommand::PairConnectBluetooth {
        mac: "AA:BB:CC:DD:EE:FF".to_owned(),
    }));

    // Auto-Connect (4) and Auto-Pair (5) remain right below the expanded dropdown and toggle cleanly.
    state.handle_action(NavAction::Down); // AutoConnect (4)
    let before = state.config.bluetooth.auto_connect_controllers;
    state.handle_action(NavAction::Right);
    assert_eq!(state.config.bluetooth.auto_connect_controllers, !before);
}

#[test]
fn unpaired_host_shows_pair_tile_and_starts_pairing_while_exit_127_does_not() {
    let config = AppConfig {
        hosts: vec![HostConfig::new("h1", "Gaming PC", "192.0.2.10")],
        ..AppConfig::default()
    };
    let mut state = AppState::new(config);
    state.apply_moonlight_event(MoonlightEvent::HostStatusChanged {
        host_id: "h1".to_owned(),
        online: true,
    });

    state.apply_moonlight_event(MoonlightEvent::AppsLoaded {
        host_id: "h1".to_owned(),
        apps: Err(AppsLoadError::Failed(
            "exit Some(127): libXfixes.so.3: cannot open shared object file".to_owned(),
        )),
    });
    assert!(!state.unpaired_hosts.contains("h1"));

    state.apply_moonlight_event(MoonlightEvent::AppsLoaded {
        host_id: "h1".to_owned(),
        apps: Err(AppsLoadError::Unpaired(
            "Host 192.0.2.10 is not paired".to_owned(),
        )),
    });
    assert!(state.unpaired_hosts.contains("h1"));

    // Home -> Moonlight -> select unpaired Gaming PC -> starts pairing modal.
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.library_view, LibraryView::MoonlightHosts);
    state.handle_action(NavAction::Confirm);
    assert!(state.pairing_modal.is_some());
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::StartPair {
            host_id: "h1".to_owned(),
        }]
    );
}

#[test]
fn moonlight_running_session_marks_tile_running_for_resume_until_host_exits() {
    let config = AppConfig {
        hosts: vec![HostConfig::new("h1", "Gaming PC", "192.0.2.10")],
        ..AppConfig::default()
    };
    let mut state = AppState::new(config);
    state.apply_moonlight_event(MoonlightEvent::HostStatusChanged {
        host_id: "h1".to_owned(),
        online: true,
    });
    state.apply_moonlight_event(MoonlightEvent::AppsLoaded {
        host_id: "h1".to_owned(),
        apps: Ok(vec!["Desktop".to_owned(), "Steam Big Picture".to_owned()]),
    });

    // Navigate Home -> Moonlight -> Gaming PC to view its apps.
    state.handle_action(NavAction::Confirm);
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.tiles[0].status, TileStatus::Online);
    assert_eq!(state.tiles[1].status, TileStatus::Online);

    // Launching "Desktop" marks it Running so the UI displays Resume.
    state.activate_tile(0);
    assert_eq!(state.tiles[0].status, TileStatus::Running);
    assert_eq!(state.tiles[1].status, TileStatus::Online);

    // Moonlight exits, but Sunshine still reports the app running (busy / currentgame != 0).
    state.apply_moonlight_event(MoonlightEvent::HostSessionChanged {
        host_id: "h1".to_owned(),
        current_game_id: 881_448_767,
        is_busy: true,
    });
    state.apply_moonlight_event(MoonlightEvent::StreamFinished {
        host_id: "h1".to_owned(),
        app_name: "Desktop".to_owned(),
        error: None,
    });
    assert_eq!(state.tiles[0].status, TileStatus::Running);

    // Once the host reports idle (`currentgame == 0`, `!is_busy`), tile reverts to Online/Stream.
    state.apply_moonlight_event(MoonlightEvent::HostSessionChanged {
        host_id: "h1".to_owned(),
        current_game_id: 0,
        is_busy: false,
    });
    assert_eq!(state.tiles[0].status, TileStatus::Online);
}

#[test]
fn multi_binding_hotkeys_support_both_keyboard_and_gamepad_combo_on_same_action() {
    use docked::config::{HotkeyAction, KeyboardKey};

    let mut state = AppState::default();

    // Default hardware laptop keys work out of the box.
    assert!(state.handle_keyboard_hotkey(KeyboardKey::VolumeUp, true));
    assert!(state.handle_keyboard_hotkey(KeyboardKey::BrightnessDown, true));
    assert_eq!(
        state.drain_commands(),
        vec![
            AppCommand::StepAudioVolume(5),
            AppCommand::StepBrightness(-10),
        ]
    );

    // Open Settings -> Controllers & Bluetooth -> Hotkeys -> Volume Up.
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 0 },
    );
    let hotkeys_row =
        state.settings_content_item_count(SettingsCategory::ControllersAndBluetooth) - 1;
    state.activate_settings_row(SettingsCategory::ControllersAndBluetooth, hotkeys_row);
    let vol_up_idx =
        docked::state::navigation::ControllerRemapItem::action_index(HotkeyAction::VolumeUp);
    state.activate_settings_row(SettingsCategory::ControllersAndBluetooth, vol_up_idx);
    assert_eq!(
        state.settings_sub_page,
        SettingsSubPage::HotkeyDetail {
            action: HotkeyAction::VolumeUp,
        }
    );

    // Add a keyboard hotkey (F9) to Volume Up without removing Vol+.
    state.activate_settings_row(SettingsCategory::ControllersAndBluetooth, 0);
    assert!(state.handle_keyboard_hotkey(KeyboardKey::F9, false));

    // Add a gamepad combo (L3 + R1) to Volume Up as well.
    state.activate_settings_row(SettingsCategory::ControllersAndBluetooth, 0);
    state.handle_controller_button(ControllerButton::LeftThumb); // hold L3 (would single-bind if alone)
    state.handle_controller_button_released(ControllerButton::LeftThumb);
    // Re-enter capture cleanly with L3 held BEFORE pressing R1:
    state.activate_settings_row(SettingsCategory::ControllersAndBluetooth, 0);
    state.held_gamepad_buttons = ControllerLiveState::button_bit(ControllerButton::LeftThumb);
    state.handle_controller_button(ControllerButton::RightBumper);
    state.handle_controller_button_released(ControllerButton::RightBumper);
    state.handle_controller_button_released(ControllerButton::LeftThumb);
    let _ = state.drain_commands();

    // All three bindings (Vol+, F9, and L3+R1) trigger Volume Up!
    assert!(state.handle_keyboard_hotkey(KeyboardKey::VolumeUp, true));
    assert!(state.handle_keyboard_hotkey(KeyboardKey::F9, false));
    state.held_gamepad_buttons = ControllerLiveState::button_bit(ControllerButton::LeftThumb);
    state.handle_controller_button(ControllerButton::RightBumper);
    assert_eq!(
        state.drain_commands(),
        vec![
            AppCommand::StepAudioVolume(5),
            AppCommand::StepAudioVolume(5),
            AppCommand::StepAudioVolume(5),
        ]
    );
}

#[test]
fn display_dropdowns_dedupe_resolutions_and_hide_single_output_or_single_refresh() {
    use docked::system::display::parse_wlr_randr;

    let single_output = parse_wlr_randr(
        r#"HDMI-A-1 "LG TV"
  Enabled: yes
  Modes:
    3840x2160 px, 60.000000 Hz
    1920x1080 px, 120.000000 Hz (current)
    1920x1080 px, 60.000000 Hz
"#,
    );
    let mut state = AppState::default();
    state.apply_system_event(SystemEvent::DisplayLoaded {
        outputs: ToolResult::Available(single_output),
        brightness: None,
    });
    // Single output + 1080p has 2 refresh rates => Resolution + Refresh Rate (2 dropdown rows).
    assert_eq!(state.display_dropdown_row_count(), 2);

    // Open Display & Audio -> Resolution dropdown (audio=3 unavailable+refresh+diag, ui_scale=1 => idx 4).
    state.open_settings_category(
        SettingsCategory::DisplayAndAudio,
        SettingsPane::Content { index: 4 },
    );
    let _ = state.drain_commands();
    state.handle_action(NavAction::Confirm);
    let modal = state.dropdown_modal.as_ref().unwrap();
    assert_eq!(modal.options.len(), 2); // 3840x2160 and 1920x1080
    assert_eq!(modal.options[0].label, "3840x2160");
    assert_eq!(modal.options[1].label, "1920x1080");

    // Pick 3840x2160 (index 0) -> applies closest rate (60.000000) via wlr-randr.
    state.select_dropdown_option(0);
    assert!(state.dropdown_modal.is_none());
    assert_eq!(
        state.drain_commands(),
        vec![
            AppCommand::SaveConfig,
            AppCommand::ApplyDisplayMode {
                output: "HDMI-A-1".to_owned(),
                mode_arg: "3840x2160@60.000000".to_owned(),
            },
        ]
    );
}

#[test]
fn network_diagnostics_row_triggers_async_test_and_stores_report() {
    use docked::system::nettest::{NetworkQuality, NetworkTestReport};

    let mut config = AppConfig {
        hosts: vec![
            HostConfig::new("h1", "Gaming PC", "192.0.2.10"),
            HostConfig::new("h2", "Unpaired PC", "192.0.2.20"),
        ],
        ..AppConfig::default()
    };
    config.hosts[0].id = "h1".to_owned();
    let mut state = AppState::new(config);
    state.unpaired_hosts.insert("h2".to_owned());

    // Row 0=Active Network card, Row 1=Device IP & MAC, Row 2=Test Target dropdown, Row 3=Run Network Test.
    // Default target is pure Internet (Download & Upload).
    assert_eq!(state.active_network_test_host(), None);
    let choices = state.network_test_target_choices();
    assert_eq!(choices.len(), 2); // Internet + paired Gaming PC (excludes unpaired h2)
    assert_eq!(choices[0].label, "Internet (Download & Upload)");
    assert_eq!(choices[1].label, "Gaming PC");

    // Running test on default Internet target emits host_target: None.
    state.open_settings_category(
        SettingsCategory::Network,
        SettingsPane::Content { index: 3 },
    );
    let _ = state.drain_commands();
    state.handle_action(NavAction::Confirm);
    assert!(state.system_ui.network_testing);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::RunNetworkTest { host_target: None }]
    );
    state.apply_system_event(SystemEvent::NetworkTestFinished(NetworkTestReport {
        target_label: "1.1.1.1 (Internet)".to_owned(),
        ping_min_ms: Some(9.0),
        ping_avg_ms: Some(11.2),
        ping_max_ms: Some(14.0),
        jitter_ms: Some(1.1),
        packet_loss_pct: Some(0.0),
        used_tcp_fallback: false,
        host_tcp_rtt_ms: None,
        download_mbps: Some(300.0),
        upload_mbps: Some(120.0),
        quality: NetworkQuality::Good,
        recommendation: "Smooth 1080p 60 FPS".to_owned(),
    }));
    assert!(!state.system_ui.network_testing);

    // Select paired Gaming PC via Test Target dropdown (row 1) and run again.
    state.handle_action(NavAction::Up);
    state.handle_action(NavAction::Confirm);
    assert!(state.dropdown_modal.is_some());
    state.select_dropdown_option(1);
    assert_eq!(
        state.active_network_test_host().map(|h| h.id.as_str()),
        Some("h1")
    );

    state.handle_action(NavAction::Down);
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::RunNetworkTest {
            host_target: Some(("Gaming PC".to_owned(), "192.0.2.10".to_owned())),
        }]
    );

    state.apply_system_event(SystemEvent::NetworkTestFinished(NetworkTestReport {
        target_label: "Gaming PC (192.0.2.10)".to_owned(),
        ping_min_ms: Some(1.1),
        ping_avg_ms: Some(1.5),
        ping_max_ms: Some(2.2),
        jitter_ms: Some(0.3),
        packet_loss_pct: Some(0.0),
        used_tcp_fallback: false,
        host_tcp_rtt_ms: Some(1.8),
        download_mbps: None,
        upload_mbps: None,
        quality: NetworkQuality::Excellent,
        recommendation: "Ready for 4K 60 FPS".to_owned(),
    }));
    assert!(!state.system_ui.network_testing);
    assert!(state.system_ui.network_test_report.is_some());
}

#[test]
fn trackpad_click_action_routes_according_to_setting() {
    use docked::config::TrackpadClickAction;

    let mut state = AppState::default();
    state.config.controller.trackpad_click_action = TrackpadClickAction::ToggleCursor;
    assert!(state.handle_trackpad_click());

    state.config.controller.trackpad_click_action = TrackpadClickAction::Disabled;
    assert!(!state.handle_trackpad_click());

    state.config.controller.trackpad_click_action = TrackpadClickAction::Confirm;
    assert!(!state.handle_trackpad_click());
    // Default Moonlight app tile activated -> opens Moonlight PC selector.
    assert_eq!(state.library_view, LibraryView::MoonlightHosts);
    // Confirming again on empty Moonlight PCs hero -> opens Settings -> Streaming.
    assert!(!state.handle_trackpad_click());
    assert!(matches!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::Streaming,
            ..
        }
    ));
}

#[test]
fn hdmi_cec_is_enabled_by_default_and_toggles_cleanly_in_settings() {
    let mut state = AppState::default();
    assert!(state.config.controller.hdmi_cec_enabled);

    // Bluetooth is Unavailable by default => 3 BT rows; Controller rows start at index 3:
    // 3=Test Controller, 4=Button Prompts, 5=HDMI-CEC TV Remote.
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 5 },
    );
    let _ = state.drain_commands();

    state.handle_action(NavAction::Confirm);
    assert!(!state.config.controller.hdmi_cec_enabled);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::SaveConfig, AppCommand::SetHdmiCecEnabled(false)]
    );

    state.handle_action(NavAction::Right);
    assert!(state.config.controller.hdmi_cec_enabled);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::SaveConfig, AppCommand::SetHdmiCecEnabled(true)]
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end flow verifying multi-pad auto colors, remembered MAC profile, OSK rename, and reset"
)]
fn controller_profiles_remember_name_and_color_by_mac_and_auto_color_multiple_pads() {
    use docked::config::{CONTROLLER_COLOR_PRESETS, player_slot_color};
    use docked::system::controller_hw::ControllerHwInfo;

    let mut state = AppState::default();
    state.apply_system_event(SystemEvent::ControllersHwUpdated(vec![
        ControllerHwInfo {
            id: "AA:11:22:33:44:55".to_owned(),
            mac: Some("AA:11:22:33:44:55".to_owned()),
            name: "DualSense Wireless Controller".to_owned(),
            battery_percent: Some(78),
            charging: false,
            player_slot: 0,
            current_color_rgb: Some(player_slot_color(0)),
            supports_led: true,
            led_target: None,
        },
        ControllerHwInfo {
            id: "BB:11:22:33:44:55".to_owned(),
            mac: Some("BB:11:22:33:44:55".to_owned()),
            name: "DualSense Wireless Controller".to_owned(),
            battery_percent: Some(34),
            charging: true,
            player_slot: 1,
            current_color_rgb: Some(player_slot_color(1)),
            supports_led: true,
            led_target: None,
        },
    ]));

    // Auto colors: Player 1 = Blue, Player 2 = Red.
    assert_eq!(
        state
            .config
            .controller
            .effective_lightbar_color(Some("AA:11:22:33:44:55"), 0),
        [0, 80, 255]
    );
    assert_eq!(
        state
            .config
            .controller
            .effective_lightbar_color(Some("BB:11:22:33:44:55"), 1),
        [255, 25, 25]
    );

    // Bluetooth unavailable => 3 BT rows; first connected controller is row 3.
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 3 },
    );
    let _ = state.drain_commands();

    state.handle_action(NavAction::Confirm);
    assert_eq!(state.settings_sub_page, SettingsSubPage::ControllerDetail);
    assert_eq!(
        state.controller_detail_id.as_deref(),
        Some("AA:11:22:33:44:55")
    );

    // Row 0=Summary card (no-op); verify confirming does nothing.
    state.handle_action(NavAction::Confirm);
    assert!(state.osk.is_none());

    // Cycle Lightbar Color (index 2) -> selects first preset (Blue).
    state.handle_action(NavAction::Down); // index 1 = Rename
    state.handle_action(NavAction::Down); // index 2 = LightbarColor
    state.handle_action(NavAction::Confirm);
    let cmds = state.drain_commands();
    assert!(cmds.contains(&AppCommand::SaveConfig));
    assert!(cmds.contains(&AppCommand::SyncControllerProfiles));
    assert_eq!(
        state
            .config
            .controller
            .profile("aa:11:22:33:44:55")
            .and_then(|p| p.custom_color_rgb),
        Some(CONTROLLER_COLOR_PRESETS[0].1)
    );

    // Even if this MAC later moves to player slot 2, its remembered color stays active!
    assert_eq!(
        state
            .config
            .controller
            .effective_lightbar_color(Some("AA:11:22:33:44:55"), 2),
        CONTROLLER_COLOR_PRESETS[0].1
    );

    // Rename controller via OSK (row 0).
    state.handle_action(NavAction::Up);
    state.handle_action(NavAction::Confirm);
    assert!(state.osk.is_some());
    state.osk.as_mut().unwrap().push_char('P');
    state.osk.as_mut().unwrap().push_char('1');
    state.handle_action(NavAction::OskSubmit);
    assert_eq!(
        state
            .config
            .controller
            .display_name(Some("AA:11:22:33:44:55"), "fallback"),
        "P1"
    );

    // Reset profile (row 6: 0=Summary, 1=Rename, 2=LightbarColor, 3=ButtonMappings,
    // 4=UiControl, 5=Disconnect, 6=ResetProfile) restores default name & auto player color.
    state.handle_action(NavAction::Down); // 2=LightbarColor
    state.handle_action(NavAction::Down); // 3=ButtonMappings
    state.handle_action(NavAction::Down); // 4=UiControl
    state.handle_action(NavAction::Down); // 5=Disconnect
    state.handle_action(NavAction::Down); // 6=ResetProfile
    state.handle_action(NavAction::Confirm);
    assert!(
        state
            .config
            .controller
            .profile("AA:11:22:33:44:55")
            .is_none()
    );
    assert_eq!(
        state
            .config
            .controller
            .effective_lightbar_color(Some("AA:11:22:33:44:55"), 1),
        [255, 25, 25]
    );
}

#[test]
fn finished_update_prompts_restart_instead_of_exiting_immediately() {
    use docked::system::updater::{ReleaseInfo, SemVer};

    let mut state = AppState::default();
    let release = ReleaseInfo {
        tag: "v9.9.9".to_owned(),
        version: SemVer {
            major: 9,
            minor: 9,
            patch: 9,
        },
        notes: "Test release".to_owned(),
    };
    state.apply_system_event(SystemEvent::UpdateCheckFinished {
        manual: true,
        result: Ok(release),
    });
    assert!(state.update_modal.is_some());
    assert!(!state.update_modal.as_ref().unwrap().restart_ready);

    // Start installing update.
    state.handle_action(NavAction::Confirm);
    assert!(matches!(
        state.drain_commands().as_slice(),
        [AppCommand::InstallUpdate { tag }] if tag == "v9.9.9"
    ));

    // When install finishes, modal stays open asking to Restart Now (default focused) or Later.
    state.apply_system_event(SystemEvent::UpdateInstallFinished(Ok(())));
    let modal = state.update_modal.as_ref().unwrap();
    assert!(modal.restart_ready);
    assert!(modal.update_focused);
    assert!(modal.progress.is_none());
    assert_eq!(state.drain_commands(), vec![]);

    // Choosing Later dismisses the modal without restarting or exiting.
    state.handle_action(NavAction::Right);
    state.handle_action(NavAction::Confirm);
    assert!(state.update_modal.is_none());
    assert!(state.pending_restart_release.is_some());
    assert_eq!(state.drain_commands(), vec![]);

    // Reopening from Settings -> System -> Restart to Apply Update lets the user Restart Now.
    state.open_settings_category(
        SettingsCategory::System,
        SettingsPane::Content {
            index: SystemSettingRow::CheckForUpdates.index(),
        },
    );
    let _ = state.drain_commands();
    state.handle_action(NavAction::Confirm);
    assert!(state.update_modal.as_ref().unwrap().restart_ready);
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.drain_commands(), vec![AppCommand::RestartLauncher]);
}

#[test]
fn wifi_show_networks_dropdown_toggles_and_connects_cleanly() {
    let mut state = AppState::default();
    let sample_snap = || WifiSnapshot {
        powered: true,
        networks: vec![WifiNetwork {
            in_use: false,
            ssid: "LivingRoom5G".to_owned(),
            signal: 92,
            security: String::new(),
        }],
    };
    state.apply_system_event(SystemEvent::WifiLoaded(
        ToolResult::Available(sample_snap()),
    ));

    // Collapsed by default: 0=Active Network card, 1=Device IP & MAC, 2=Test Target, 3=Run Test, 4=Wi-Fi toggle, 5=Show Networks, 6=WoL.
    assert!(!state.system_ui.wifi_networks_expanded);
    assert_eq!(state.wifi_section_item_count(), 2);

    state.open_settings_category(
        SettingsCategory::Network,
        SettingsPane::Content { index: 5 },
    );
    let _ = state.drain_commands();

    // Expand Show Networks -> 6=Rescan, 7=Disconnect, 8=LivingRoom5G.
    state.handle_action(NavAction::Confirm);
    assert!(state.system_ui.wifi_networks_expanded);
    assert!(state.system_ui.wifi_scanning);
    assert_eq!(state.wifi_section_item_count(), 5);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::RefreshWifi { rescan: false }]
    );

    // Completing WifiLoaded clears `wifi_scanning` and updates status_banner instead of hanging.
    state.apply_system_event(SystemEvent::WifiLoaded(
        ToolResult::Available(sample_snap()),
    ));
    assert!(!state.system_ui.wifi_scanning);
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Found 1 Wi-Fi network")
    );

    // Pressing Rescan Networks forces `--rescan yes` and clears banner when results return.
    state.handle_action(NavAction::Down); // 4=Rescan
    state.handle_action(NavAction::Confirm);
    assert!(state.system_ui.wifi_scanning);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::RefreshWifi { rescan: true }]
    );
    state.apply_system_event(SystemEvent::WifiLoaded(
        ToolResult::Available(sample_snap()),
    ));
    assert!(!state.system_ui.wifi_scanning);

    // Move to LivingRoom5G (row 6) and connect.
    state.handle_action(NavAction::Down); // 5=Disconnect
    state.handle_action(NavAction::Down); // 6=LivingRoom5G
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::ConnectWifi {
            ssid: "LivingRoom5G".to_owned(),
            password: None,
        }]
    );
}

#[test]
fn osk_r2_submit_and_shortcuts_never_type_focused_key() {
    use docked::system::controller_hw::ControllerHwInfo;

    let mut state = AppState::default();
    state.apply_system_event(SystemEvent::ControllersHwUpdated(vec![ControllerHwInfo {
        id: "CC:11:22:33:44:55".to_owned(),
        mac: Some("CC:11:22:33:44:55".to_owned()),
        name: "DualSense Wireless Controller".to_owned(),
        battery_percent: Some(90),
        charging: false,
        player_slot: 0,
        current_color_rgb: Some([0, 80, 255]),
        supports_led: true,
        led_target: None,
    }]));

    // Open controller rename OSK.
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 3 },
    );
    state.handle_action(NavAction::Confirm); // ControllerDetail (index 0 = Summary card)
    state.handle_action(NavAction::Down); // index 1 = Rename
    state.handle_action(NavAction::Confirm); // Rename -> opens OSK
    assert!(state.osk.is_some());

    // Clear and type "Pad" while leaving OSK focus on a character key (row 1 col 0 = 'q').
    let _ = state
        .osk
        .as_mut()
        .unwrap()
        .activate_key(docked::state::osk::OskKey::Clear);
    state.osk.as_mut().unwrap().push_str("Pad");
    state.handle_action(NavAction::Down); // focus is on a letter key ('q' or 'a')

    // Pressing L2 (Shift), L1/R1 (cursor), then R2 (RightTrigger = Submit) must NOT append the focused key!
    state.handle_controller_button(ControllerButton::LeftTrigger);
    state.handle_controller_button_released(ControllerButton::LeftTrigger);
    state.handle_controller_button(ControllerButton::LeftBumper);
    state.handle_controller_button_released(ControllerButton::LeftBumper);
    state.handle_controller_button(ControllerButton::RightBumper);
    state.handle_controller_button_released(ControllerButton::RightBumper);
    state.handle_controller_button(ControllerButton::RightTrigger);
    state.handle_controller_button_released(ControllerButton::RightTrigger);

    assert!(state.osk.is_none());
    assert_eq!(
        state
            .config
            .controller
            .display_name(Some("CC:11:22:33:44:55"), "fallback"),
        "Pad"
    );
}

#[test]
fn device_network_info_menu_and_ssh_toggle_work_end_to_end() {
    use docked::system::ssh::SshStatus;
    use docked::system::wifi::{DeviceNetInterface, DeviceNetworkInfo};

    let mut state = AppState::default();

    // Opening Settings -> Network refreshes DeviceNetworkInfo and exposes row 1 = Device IP & MAC
    // (row 0 is the selectable no-op Active Network card).
    state.open_settings_category(
        SettingsCategory::Network,
        SettingsPane::Content { index: 0 },
    );
    assert!(
        state
            .drain_commands()
            .contains(&AppCommand::RefreshDeviceNetworkInfo)
    );
    // Confirming the Active Network card is a safe no-op.
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.settings_sub_page, SettingsSubPage::None);
    state.handle_action(NavAction::Down); // index 1 = Device IP & MAC

    state.apply_system_event(SystemEvent::DeviceNetworkInfoLoaded(DeviceNetworkInfo {
        hostname: "kiosk-tv".to_owned(),
        interfaces: vec![DeviceNetInterface {
            name: "wlp2s0".to_owned(),
            kind: "Wi-Fi".to_owned(),
            state: "Up".to_owned(),
            mac_address: Some("AA:BB:CC:DD:EE:FF".to_owned()),
            ipv4: vec!["192.0.2.55/24".to_owned()],
            ipv6: Vec::new(),
        }],
    }));

    // Activating row 0 opens DeviceNetworkInfo sub-page; Back returns cleanly to Network row 0.
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.settings_sub_page, SettingsSubPage::DeviceNetworkInfo);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::RefreshDeviceNetworkInfo]
    );
    state.handle_action(NavAction::Back);
    assert_eq!(state.settings_sub_page, SettingsSubPage::None);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::Network,
            pane: SettingsPane::Content { index: 0 },
        }
    );

    // Opening Settings -> System refreshes SSH status; toggling SSH when uninstalled requests enable/install.
    state.open_settings_category(
        SettingsCategory::System,
        SettingsPane::Content {
            index: SystemSettingRow::SshServer.index(),
        },
    );
    let init_cmds = state.drain_commands();
    assert!(init_cmds.contains(&AppCommand::RefreshSshStatus));

    state.apply_system_event(SystemEvent::SshStatusLoaded(ToolResult::Available(
        SshStatus {
            installed: false,
            active: false,
            enabled: false,
        },
    )));
    state.handle_action(NavAction::Confirm);
    assert!(state.system_ui.ssh_busy);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::SetSshEnabled(true)]
    );

    state.apply_system_event(SystemEvent::SshActionFinished(Ok(SshStatus {
        installed: true,
        active: true,
        enabled: true,
    })));
    assert!(!state.system_ui.ssh_busy);
    assert_eq!(
        state.system_ui.ssh_status,
        ToolResult::Available(SshStatus {
            installed: true,
            active: true,
            enabled: true,
        })
    );
}

#[test]
fn keyboard_escape_opens_settings_at_library_root_and_acts_as_back_elsewhere() {
    use docked::input::poll_keyboard_actions;
    use eframe::egui;

    let ctx = egui::Context::default();
    let esc_input = egui::RawInput {
        events: vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };

    let mut actions_at_root = Vec::new();
    let mut out1 = ctx.run_ui(esc_input.clone(), |ui| {
        actions_at_root = poll_keyboard_actions(ui.ctx(), false, true);
    });
    out1.textures_delta.clear();
    assert_eq!(actions_at_root, vec![NavAction::Menu]);

    let mut actions_in_settings = Vec::new();
    let mut out2 = ctx.run_ui(esc_input, |ui| {
        actions_in_settings = poll_keyboard_actions(ui.ctx(), false, false);
    });
    out2.textures_delta.clear();
    assert_eq!(actions_in_settings, vec![NavAction::Back]);
}

#[test]
fn focus_restoration_clamps_on_category_switch_bt_scan_finish_and_host_removal() {
    let mut state = AppState::default();

    // Switching to Power with an out-of-range content index clamps to the last valid item.
    state.open_settings_category(SettingsCategory::Power, SettingsPane::Content { index: 99 });
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::Power,
            pane: SettingsPane::Content { index: 3 },
        }
    );

    // Bluetooth scan finish with shrinking device list clamps focus cleanly.
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 20 },
    );
    state.apply_system_event(SystemEvent::BluetoothScanFinished(Ok(())));
    let bt_count = state.settings_content_item_count(SettingsCategory::ControllersAndBluetooth);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::ControllersAndBluetooth,
            pane: SettingsPane::Content {
                index: bt_count.saturating_sub(1),
            },
        }
    );

    // Orphaned ControllerDetail sub-page restores safely to root Settings content.
    state.settings_sub_page = SettingsSubPage::ControllerDetail;
    state.controller_detail_id = None;
    state.clamp_settings_and_addons_focus();
    assert_eq!(state.settings_sub_page, SettingsSubPage::None);

    // Closing a confirm modal never leaves focus out of bounds on Library.
    state.focus = FocusRegion::Library { index: 50 };
    state.dismiss_confirm();
    assert_eq!(state.focus, FocusRegion::Library { index: 0 });
}

#[test]
fn progress_status_banners_always_clear_or_complete() {
    use docked::system::updater::{ReleaseInfo, SemVer};
    use docked::system::wifi::DeviceNetworkInfo;

    let mut state = AppState::default();

    // 1. Device network info manual refresh transitions from "..." to completion toast.
    state.status_banner = Some("Refreshing device network info...".to_owned());
    state.apply_system_event(SystemEvent::DeviceNetworkInfoLoaded(
        DeviceNetworkInfo::default(),
    ));
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Device network info refreshed")
    );

    // 2. Manual update check clears "Checking for updates..." when a newer release opens the modal.
    state.checking_updates = true;
    state.status_banner = Some("Checking for updates...".to_owned());
    state.apply_system_event(SystemEvent::UpdateCheckFinished {
        manual: true,
        result: Ok(ReleaseInfo {
            version: SemVer::parse("99.0.0").unwrap(),
            tag: "v99.0.0".to_owned(),
            notes: "Test release".to_owned(),
        }),
    });
    assert!(state.update_modal.is_some());
    assert_eq!(state.status_banner, None);

    // 3. Bluetooth scanning banner clears when leaving the category or when scan finishes.
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 0 },
    );
    state.system_ui.bluetooth_scanning = true;
    state.status_banner = Some("Scanning for Bluetooth devices...".to_owned());
    state.return_to_library();
    assert!(!state.system_ui.bluetooth_scanning);
    assert_eq!(state.status_banner, None);

    state.system_ui.bluetooth_scanning = true;
    state.status_banner = Some("Scanning for Bluetooth devices...".to_owned());
    state.apply_system_event(SystemEvent::BluetoothScanFinished(Ok(())));
    assert_eq!(state.status_banner, None);

    // 4. Remap capture prompt clears if backing out of HotkeyDetail.
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 0 },
    );
    state.settings_sub_page = SettingsSubPage::HotkeyDetail {
        action: docked::config::HotkeyAction::Nav(BindableAction::Confirm),
    };
    state.remap_capture = Some(docked::state::RemapCapture {
        action: docked::config::HotkeyAction::Nav(BindableAction::Confirm),
        replace_primary: false,
        expires_at: std::time::Instant::now() + std::time::Duration::from_secs(10),
    });
    state.status_banner = Some(
        "Press gamepad button, combo, or key for 'Confirm' (Options/Esc to cancel)...".to_owned(),
    );
    state.settings_back();
    assert!(state.remap_capture.is_none());
    assert_eq!(state.status_banner, None);
}

#[test]
fn settings_and_addons_return_to_last_launcher_menu_and_preserve_focus() {
    let config = AppConfig {
        hosts: vec![
            HostConfig::new("h1", "Living Room PC", "192.168.1.10"),
            HostConfig::new("h2", "Office PC", "192.168.1.20"),
        ],
        ..AppConfig::default()
    };
    let mut state = AppState::new(config);
    let manifest = AddonManifest::parse_str(
        "id = \"retroarch\"\nname = \"RetroArch\"\nversion = \"1.19.1\"\nlaunch_cmd = \"retroarch\"\n",
    )
    .unwrap();
    state.apply_addon_event(AddonEvent::CatalogLoaded(vec![InstalledAddon {
        manifest,
        dir: PathBuf::from("/tmp/retroarch"),
        icon_path: None,
    }]));
    for id in ["h1", "h2"] {
        state.apply_moonlight_event(MoonlightEvent::HostStatusChanged {
            host_id: id.to_owned(),
            online: true,
        });
    }
    state.apply_moonlight_event(MoonlightEvent::AppsLoaded {
        host_id: "h2".to_owned(),
        apps: Ok(vec!["Desktop".to_owned(), "Steam".to_owned()]),
    });

    // Home displays Moonlight + RetroArch (one tile per app).
    assert_eq!(state.library_view, LibraryView::Home);
    assert!(state.is_at_library_root());
    assert_eq!(state.tiles.len(), 2);
    assert_eq!(state.tiles[0].title, "Moonlight");
    assert_eq!(state.tiles[1].title, "RetroArch");

    // Enter Moonlight -> PC picker (index 1 = Office PC).
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.library_view, LibraryView::MoonlightHosts);
    assert!(!state.is_at_library_root());
    state.handle_action(NavAction::Right);
    assert_eq!(state.focus, FocusRegion::Library { index: 1 });

    // Open Settings and close -> returns to MoonlightHosts at index 1.
    state.handle_action(NavAction::Menu);
    assert!(matches!(state.focus, FocusRegion::Settings { .. }));
    state.handle_action(NavAction::Menu);
    assert_eq!(state.library_view, LibraryView::MoonlightHosts);
    assert_eq!(state.focus, FocusRegion::Library { index: 1 });

    // Open Settings -> Addons and close (Back returns to Categories, then Library).
    state.handle_action(NavAction::ToggleAddons);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::Addons,
            pane: SettingsPane::Content { index: 0 },
        }
    );
    state.handle_action(NavAction::Back);
    state.handle_action(NavAction::Back);
    assert_eq!(state.library_view, LibraryView::MoonlightHosts);
    assert_eq!(state.focus, FocusRegion::Library { index: 1 });

    // Enter Office PC -> focus index 1 ("Steam").
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.library_view,
        LibraryView::MoonlightHostApps {
            host_id: "h2".to_owned(),
        }
    );
    state.handle_action(NavAction::Right);
    assert_eq!(state.focus, FocusRegion::Library { index: 1 });

    // Open Settings and close -> returns to Office PC apps at index 1 ("Steam").
    state.handle_action(NavAction::Menu);
    state.handle_action(NavAction::Back);
    assert_eq!(
        state.library_view,
        LibraryView::MoonlightHostApps {
            host_id: "h2".to_owned(),
        }
    );
    assert_eq!(state.focus, FocusRegion::Library { index: 1 });

    // Open Addons and close -> returns to Office PC apps at index 1 ("Steam").
    state.handle_action(NavAction::ToggleAddons);
    state.handle_action(NavAction::ToggleAddons);
    assert_eq!(
        state.library_view,
        LibraryView::MoonlightHostApps {
            host_id: "h2".to_owned(),
        }
    );
    assert_eq!(state.focus, FocusRegion::Library { index: 1 });

    // Back steps cleanly from PC apps -> MoonlightHosts (focused on Office PC, index 1) -> Home (Moonlight, index 0).
    state.handle_action(NavAction::Back);
    assert_eq!(state.library_view, LibraryView::MoonlightHosts);
    assert_eq!(state.focus, FocusRegion::Library { index: 1 });

    state.handle_action(NavAction::Back);
    assert_eq!(state.library_view, LibraryView::Home);
    assert_eq!(state.focus, FocusRegion::Library { index: 0 });
    assert!(state.is_at_library_root());
}

#[test]
fn test_audio_button_emits_play_test_tone_and_preserves_sink_indices() {
    use docked::system::audio::{AudioSink, AudioSnapshot, AudioVolume};

    let mut state = AppState::default();
    state.apply_system_event(SystemEvent::AudioLoaded(ToolResult::Available(
        AudioSnapshot {
            sinks: vec![
                AudioSink {
                    id: 48,
                    name: "HDMI Stereo".to_owned(),
                    is_default: true,
                },
                AudioSink {
                    id: 51,
                    name: "Analog Stereo".to_owned(),
                    is_default: false,
                },
            ],
            volume: Some(AudioVolume {
                percent: 65,
                muted: false,
            }),
        },
    )));

    // 0=Volume, 1=Mute, 2=Test Audio, 3=HDMI Stereo, 4=Analog Stereo.
    state.open_settings_category(
        SettingsCategory::DisplayAndAudio,
        SettingsPane::Content { index: 2 },
    );
    let _ = state.drain_commands();
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.drain_commands(), vec![AppCommand::PlayTestTone]);
    assert_eq!(state.status_banner.as_deref(), Some("Playing test tone..."));

    // Down selects the first sink (index 3 -> id 48).
    state.handle_action(NavAction::Down);
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::SetDefaultAudioSink(48)]
    );
}

#[test]
fn wifi_power_toggle_turns_radio_off_collapses_networks_and_supports_horizontal_toggle() {
    let mut state = AppState::default();
    state.apply_system_event(SystemEvent::WifiLoaded(ToolResult::Available(
        WifiSnapshot {
            powered: true,
            networks: vec![WifiNetwork {
                in_use: true,
                ssid: "Home5G".to_owned(),
                signal: 88,
                security: "WPA2".to_owned(),
            }],
        },
    )));

    // Expand networks first (index 5), then move up to Wi-Fi toggle (index 4) and turn it off.
    state.open_settings_category(
        SettingsCategory::Network,
        SettingsPane::Content { index: 5 },
    );
    let _ = state.drain_commands();
    state.handle_action(NavAction::Confirm);
    assert!(state.system_ui.wifi_networks_expanded);
    let _ = state.drain_commands();

    state.handle_action(NavAction::Up); // index 4 = Wi-Fi toggle
    state.handle_action(NavAction::Confirm);
    // Turning Wi-Fi OFF opens confirmation modal with Cancel focused by default.
    assert_eq!(
        state.pending_confirm,
        Some(PendingConfirm::Modal {
            action: ConfirmAction::DisableWifi,
            confirm_focused: false,
        })
    );
    assert!(state.system_ui.wifi_networks_expanded);
    assert_eq!(state.drain_commands(), Vec::<AppCommand>::new());

    // Confirming turns Wi-Fi off and collapses the networks drawer.
    state.handle_action(NavAction::Right);
    state.handle_action(NavAction::Confirm);
    assert!(state.pending_confirm.is_none());
    assert!(!state.system_ui.wifi_networks_expanded);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::SetWifiPower(false)]
    );

    // Simulate radio turned off event -> Wi-Fi section stays Available with powered = false.
    state.apply_system_event(SystemEvent::WifiLoaded(ToolResult::Available(
        WifiSnapshot {
            powered: false,
            networks: Vec::new(),
        },
    )));
    assert_eq!(state.wifi_section_item_count(), 2);

    // Turning Wi-Fi back on via horizontal Right arrow is immediate (no confirmation modal).
    state.handle_action(NavAction::Right);
    assert!(state.pending_confirm.is_none());
    assert_eq!(state.drain_commands(), vec![AppCommand::SetWifiPower(true)]);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "verifies per-controller mappings from Controller Detail, main dropdown selector, runtime routing, and restore defaults"
)]
fn per_controller_mappings_from_detail_and_dropdown_are_isolated_and_restorable() {
    use docked::config::HotkeyAction;
    use docked::state::navigation::ControllerRemapItem;
    use docked::system::controller_hw::ControllerHwInfo;

    let mac_a = "AA:11:22:33:44:01";
    let mac_b = "BB:11:22:33:44:02";

    let mut state = AppState::default();
    state.status.connected_gamepads = 2;
    state
        .config
        .controller
        .set_controller_name(mac_a, Some("Pad A".to_owned()));
    state
        .config
        .controller
        .set_controller_color(mac_a, Some([0, 220, 60]));
    state.apply_system_event(SystemEvent::ControllersHwUpdated(vec![
        ControllerHwInfo {
            id: mac_a.to_owned(),
            mac: Some(mac_a.to_owned()),
            name: "DualSense Wireless Controller".to_owned(),
            battery_percent: Some(80),
            charging: false,
            player_slot: 0,
            current_color_rgb: Some([0, 220, 60]),
            supports_led: true,
            led_target: None,
        },
        ControllerHwInfo {
            id: mac_b.to_owned(),
            mac: Some(mac_b.to_owned()),
            name: "DualSense Wireless Controller".to_owned(),
            battery_percent: Some(60),
            charging: false,
            player_slot: 1,
            current_color_rgb: Some([255, 25, 25]),
            supports_led: true,
            led_target: None,
        },
    ]));

    // Entry point 1: Open Pad A's Controller Detail -> Button Mappings & Hotkeys (row 2).
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 3 }, // 3 BT rows when Unavailable -> row 3 is Pad A
    );
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.settings_sub_page, SettingsSubPage::ControllerDetail);

    state.handle_action(NavAction::Down); // Rename (index 1)
    state.handle_action(NavAction::Down); // LightbarColor (index 2)
    state.handle_action(NavAction::Down); // ButtonMappings (index 3)
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.settings_sub_page, SettingsSubPage::ControllerRemap);
    assert_eq!(state.remap_profile_id.as_deref(), Some(mac_a));

    // Rebind Confirm on Pad A to North (Triangle) while leaving Global and Pad B unchanged.
    state.handle_action(NavAction::Down); // row 1 = Swap Confirm & Back
    state.handle_action(NavAction::Down); // row 2 = Confirm
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.settings_sub_page,
        SettingsSubPage::HotkeyDetail {
            action: HotkeyAction::Nav(BindableAction::Confirm),
        }
    );
    state.handle_action(NavAction::Down); // row 1 = Primary Gamepad Button
    state.handle_action(NavAction::Confirm);
    state.handle_controller_button(ControllerButton::North);
    state.handle_controller_button_released(ControllerButton::North);

    assert!(state.config.controller.has_custom_mappings(mac_a));
    assert!(!state.config.controller.has_custom_mappings(mac_b));
    assert_eq!(
        state
            .config
            .controller
            .effective_button_for(Some(mac_a), BindableAction::Confirm),
        ControllerButton::North
    );
    assert_eq!(
        state
            .config
            .controller
            .effective_button_for(Some(mac_b), BindableAction::Confirm),
        ControllerButton::South
    );

    // Back from HotkeyDetail -> ControllerRemap (Confirm row) -> ControllerDetail (row 3 = ButtonMappings).
    state.handle_action(NavAction::Back);
    assert_eq!(state.settings_sub_page, SettingsSubPage::ControllerRemap);
    state.handle_action(NavAction::Back);
    assert_eq!(state.settings_sub_page, SettingsSubPage::ControllerDetail);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::ControllersAndBluetooth,
            pane: SettingsPane::Content { index: 3 },
        }
    );

    // Runtime routing: Active Pad A uses Triangle for Confirm; Active Pad B uses Cross.
    state.return_to_library();
    state.active_gamepad = Some(ActiveGamepadInfo {
        name: "DualSense Wireless Controller".to_owned(),
        detected_type: DetectedControllerType::PlayStation,
        model: ControllerModel::DualSense,
        vendor_id: Some(0x054C),
        product_id: Some(0x0CE6),
        profile_key: Some(mac_a.to_owned()),
    });
    assert_eq!(state.glyphs().confirm(), "[△]");
    state.handle_controller_button(ControllerButton::North);
    state.handle_controller_button_released(ControllerButton::North);
    assert_eq!(state.library_view, LibraryView::MoonlightHosts);

    // Switch active gamepad to Pad B -> glyphs show [×] and South confirms.
    state.handle_action(NavAction::Back);
    assert_eq!(state.library_view, LibraryView::Home);
    state.active_gamepad.as_mut().unwrap().profile_key = Some(mac_b.to_owned());
    assert_eq!(state.glyphs().confirm(), "[×]");
    state.handle_controller_button(ControllerButton::South);
    state.handle_controller_button_released(ControllerButton::South);
    assert_eq!(state.library_view, LibraryView::MoonlightHosts);

    // Entry point 2: Main Hotkeys & Button Remapping menu -> Target Controller dropdown -> Pad A -> Restore Default Mappings.
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 0 },
    );
    let remap_idx =
        state.settings_content_item_count(SettingsCategory::ControllersAndBluetooth) - 1;
    state.activate_settings_row(SettingsCategory::ControllersAndBluetooth, remap_idx);
    assert_eq!(state.remap_profile_id, None);

    // Open Target Profile dropdown (row 0) and choose Pad A (option 1).
    state.handle_action(NavAction::Confirm);
    assert!(state.dropdown_modal.is_some());
    state.select_dropdown_option(1);
    assert_eq!(state.remap_profile_id.as_deref(), Some(mac_a));

    // Activate Restore Default Mappings (inline 2-step confirm) on Pad A.
    let reset_idx = ControllerRemapItem::COUNT - 1;
    state.activate_settings_row(SettingsCategory::ControllersAndBluetooth, reset_idx);
    assert!(state.config.controller.has_custom_mappings(mac_a)); // armed
    state.activate_settings_row(SettingsCategory::ControllersAndBluetooth, reset_idx);
    assert!(!state.config.controller.has_custom_mappings(mac_a)); // restored!
    // Name and lightbar color were preserved!
    assert_eq!(
        state
            .config
            .controller
            .display_name(Some(mac_a), "fallback"),
        "Pad A"
    );
    assert_eq!(
        state
            .config
            .controller
            .profile(mac_a)
            .and_then(|p| p.custom_color_rgb),
        Some([0, 220, 60])
    );
}

#[test]
fn remote_host_shutdown_configures_command_confirms_and_emits_command() {
    use docked::state::navigation::HostDetailItem;

    let config = AppConfig {
        hosts: vec![HostConfig::new("h1", "Gaming PC", "192.168.1.42")],
        ..AppConfig::default()
    };
    let mut state = AppState::new(config);
    state.settings_sub_page = SettingsSubPage::HostDetail { host_index: 0 };
    state.focus = FocusRegion::Settings {
        category: SettingsCategory::Streaming,
        pane: SettingsPane::Content { index: 0 },
    };

    let shutdown_idx = HostDetailItem::ALL
        .iter()
        .position(|&i| i == HostDetailItem::ShutdownHost)
        .unwrap();
    let edit_cmd_idx = HostDetailItem::ALL
        .iter()
        .position(|&i| i == HostDetailItem::EditShutdownCommand)
        .unwrap();

    // Without a command configured, ShutdownHost prompts the user instead of opening confirm modal.
    state.activate_settings_row(SettingsCategory::Streaming, shutdown_idx);
    assert!(state.pending_confirm.is_none());
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Set a Remote Shutdown Command below first")
    );
    assert_eq!(state.drain_commands(), Vec::<AppCommand>::new());

    // Configure the remote shutdown command via OSK.
    state.activate_settings_row(SettingsCategory::Streaming, edit_cmd_idx);
    assert!(state.osk.is_some());
    state
        .osk
        .as_mut()
        .unwrap()
        .push_str("ssh me@192.168.1.42 \"shutdown /s /t 0\"");
    state.handle_action(NavAction::OskSubmit);
    assert!(state.osk.is_none());
    assert_eq!(
        state.config.hosts[0].shutdown_command.as_deref(),
        Some("ssh me@192.168.1.42 \"shutdown /s /t 0\"")
    );
    let cmds = state.drain_commands();
    assert!(cmds.contains(&AppCommand::SaveConfig));
    assert!(cmds.contains(&AppCommand::SyncConfig));

    // Activate ShutdownHost -> opens confirmation modal with Cancel focused by default.
    state.activate_settings_row(SettingsCategory::Streaming, shutdown_idx);
    assert_eq!(
        state.pending_confirm,
        Some(PendingConfirm::Modal {
            action: ConfirmAction::ShutdownHost {
                host_id: "h1".to_owned(),
                host_name: "Gaming PC".to_owned(),
            },
            confirm_focused: false,
        })
    );

    // Move right to Confirm and press Confirm -> emits AppCommand::ShutdownHost.
    state.handle_action(NavAction::Right);
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::ShutdownHost {
            host_id: "h1".to_owned(),
        }]
    );
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Sending shutdown command to Gaming PC...")
    );

    // Completion event clears the progress banner.
    state.apply_moonlight_event(MoonlightEvent::HostShutdownFinished {
        host_id: "h1".to_owned(),
        host_name: "Gaming PC".to_owned(),
        result: Ok(()),
    });
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Shutdown command sent to Gaming PC")
    );
}

#[test]
fn top_bar_gamepad_selection_opens_settings_and_disconnects_controller() {
    use docked::state::DropdownKind;
    use docked::system::controller_hw::ControllerHwInfo;

    let mut state = AppState::default();
    state.status.connected_gamepads = 1;
    state.apply_system_event(SystemEvent::ControllersHwUpdated(vec![ControllerHwInfo {
        id: "AA:BB:CC:DD:EE:01".to_owned(),
        mac: Some("AA:BB:CC:DD:EE:01".to_owned()),
        name: "DualSense Wireless Controller".to_owned(),
        battery_percent: Some(85),
        charging: false,
        player_slot: 0,
        current_color_rgb: Some([0, 90, 255]),
        supports_led: true,
        led_target: None,
    }]));

    // Pressing Up from tile 0 lands on TopBarButton::Gamepad(0) when a gamepad is connected.
    state.handle_action(NavAction::Up);
    assert_eq!(state.focus, FocusRegion::TopBar(TopBarButton::Gamepad(0)));

    // Pressing Confirm opens the quick-action dropdown with Settings & Disconnect.
    state.handle_action(NavAction::Confirm);
    let modal = state.dropdown_modal.as_ref().expect("dropdown should open");
    assert_eq!(modal.kind, DropdownKind::GamepadActions);
    assert_eq!(modal.options.len(), 2);
    assert_eq!(modal.options[0].label, "Settings");
    assert_eq!(modal.options[1].label, "Disconnect");

    // Option 0 ("Settings") navigates straight to ControllerDetail for that controller.
    state.handle_action(NavAction::Confirm);
    assert!(state.dropdown_modal.is_none());
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::ControllersAndBluetooth,
            pane: SettingsPane::Content { index: 0 },
        }
    );
    assert_eq!(state.settings_sub_page, SettingsSubPage::ControllerDetail);
    assert_eq!(
        state.controller_detail_id.as_deref(),
        Some("AA:BB:CC:DD:EE:01")
    );
    let _ = state.drain_commands();

    // Return to home, select Gamepad(0) again, and choose Option 1 ("Disconnect").
    state.return_to_library();
    state.handle_action(NavAction::Up);
    assert_eq!(state.focus, FocusRegion::TopBar(TopBarButton::Gamepad(0)));
    state.handle_action(NavAction::Confirm);
    state.handle_action(NavAction::Down); // Disconnect
    state.handle_action(NavAction::Confirm);
    assert!(state.dropdown_modal.is_none());
    assert!(
        state
            .drain_commands()
            .contains(&AppCommand::DisconnectBluetooth {
                mac: "AA:BB:CC:DD:EE:01".to_owned(),
            })
    );
}

#[test]
fn auto_pair_discovery_mode_steps_cleanly_in_controllers_and_bluetooth() {
    use docked::config::AutoPairDiscoveryMode;

    let mut state = AppState::default();
    state.apply_system_event(SystemEvent::BluetoothLoaded(ToolResult::Available(
        BluetoothSnapshot {
            powered: true,
            devices: Vec::new(),
        },
    )));
    assert_eq!(
        state.config.bluetooth.auto_pair_discovery_mode,
        AutoPairDiscoveryMode::OnDisplayWake
    );

    // Collapsed BT rows: 0=Bluetooth, 1=Show Devices, 2=Auto-Connect, 3=Auto-Pair Discovery Mode.
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 3 },
    );
    let _ = state.drain_commands();

    state.handle_action(NavAction::Right);
    assert_eq!(
        state.config.bluetooth.auto_pair_discovery_mode,
        AutoPairDiscoveryMode::Periodic
    );
    assert!(state.config.bluetooth.auto_pair_controllers);

    state.handle_action(NavAction::Right);
    assert_eq!(
        state.config.bluetooth.auto_pair_discovery_mode,
        AutoPairDiscoveryMode::ManualOnly
    );
    assert!(!state.config.bluetooth.auto_pair_controllers);

    state.handle_action(NavAction::Left);
    assert_eq!(
        state.config.bluetooth.auto_pair_discovery_mode,
        AutoPairDiscoveryMode::Periodic
    );
    let cmds = state.drain_commands();
    assert!(cmds.contains(&AppCommand::SaveConfig));
    assert!(cmds.contains(&AppCommand::UpdateBluetoothContext));
}

#[test]
fn discovered_mdns_host_surfaces_on_home_and_add_host_and_starts_pairing_with_wol_mac() {
    use docked::moonlight::discovery::DiscoveredHost;
    use docked::state::TileKind;

    let mut state = AppState::default();

    let discovered = DiscoveredHost {
        hostname: "LivingRoomPC".to_owned(),
        address: "192.0.2.55".to_owned(),
        port: 47989,
        unique_id: Some("UUID-LIVINGROOM-1".to_owned()),
        mac_address: Some("AA:BB:CC:DD:EE:55".to_owned()),
    };
    state.apply_moonlight_event(MoonlightEvent::HostDiscovered(discovered));

    // When no hosts are configured yet, Home shows Moonlight + the discovered PC card + Add Manually.
    assert!(
        state
            .tiles
            .iter()
            .any(|t| t.kind == TileKind::Discovered && t.title == "LivingRoomPC"),
        "expected discovered PC card on empty Home, got: {:?}",
        state.tiles
    );
    assert!(
        state.tiles.iter().any(|t| t.title == "Add Manually"),
        "expected Add Manually fallback card on Home"
    );

    // Open Add Host screen -> Nearby PCs is row 0 -> selecting it adds host and opens PIN pairing.
    state.open_add_host_screen();
    assert_eq!(state.settings_sub_page, SettingsSubPage::AddHost);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::Streaming,
            pane: SettingsPane::Content { index: 0 },
        }
    );
    let _ = state.drain_commands();

    state.handle_action(NavAction::Confirm);
    assert_eq!(state.config.hosts.len(), 1);
    assert_eq!(state.config.hosts[0].name, "LivingRoomPC");
    assert_eq!(state.config.hosts[0].address, "192.0.2.55");
    assert_eq!(
        state.config.hosts[0].unique_id.as_deref(),
        Some("UUID-LIVINGROOM-1")
    );
    assert_eq!(
        state.config.hosts[0].mac_address.as_deref(),
        Some("AA:BB:CC:DD:EE:55")
    );
    assert_eq!(state.discovered_hosts, Vec::<DiscoveredHost>::new());
    assert!(state.pairing_modal.is_some());

    let cmds = state.drain_commands();
    assert!(cmds.contains(&AppCommand::SaveConfig));
    assert!(cmds.contains(&AppCommand::SyncConfig));
    assert!(
        cmds.iter()
            .any(|c| matches!(c, AppCommand::StartPair { host_id, .. } if host_id == &state.config.hosts[0].id))
    );

    // Later DHCP IP change for the same unique_id updates the saved host without duplicating or erasing MAC.
    state.apply_moonlight_event(MoonlightEvent::HostDiscovered(DiscoveredHost {
        hostname: "LivingRoomPC".to_owned(),
        address: "192.0.2.99".to_owned(),
        port: 47989,
        unique_id: Some("UUID-LIVINGROOM-1".to_owned()),
        mac_address: None,
    }));
    assert_eq!(state.config.hosts.len(), 1);
    assert_eq!(state.config.hosts[0].address, "192.0.2.99");
    assert_eq!(
        state.config.hosts[0].mac_address.as_deref(),
        Some("AA:BB:CC:DD:EE:55")
    );
    assert_eq!(state.discovered_hosts, Vec::<DiscoveredHost>::new());
    let dhcp_cmds = state.drain_commands();
    assert!(dhcp_cmds.contains(&AppCommand::SaveConfig));
    assert!(dhcp_cmds.contains(&AppCommand::SyncConfig));
}

#[test]
fn display_mode_persists_on_selection_and_restores_once_on_startup() {
    use docked::config::DisplayConfig;
    use docked::system::display::{DisplayMode, DisplayOutput};

    let sample_outputs = vec![DisplayOutput {
        name: "HDMI-A-1".to_owned(),
        description: "Living Room TV".to_owned(),
        enabled: true,
        modes: vec![
            DisplayMode {
                width: 3840,
                height: 2160,
                refresh_hz: "60.000000".to_owned(),
                current: true,
            },
            DisplayMode {
                width: 1920,
                height: 1080,
                refresh_hz: "120.000000".to_owned(),
                current: false,
            },
        ],
    }];

    // Startup with saved 1080p@120Hz automatically restores it once when DisplayLoaded reports 4K@60Hz.
    let cfg = AppConfig {
        display: DisplayConfig {
            output: Some("HDMI-A-1".to_owned()),
            mode: Some("1920x1080@120.000000".to_owned()),
        },
        ..AppConfig::default()
    };
    let mut state = AppState::new(cfg);
    state.apply_system_event(SystemEvent::DisplayLoaded {
        outputs: ToolResult::Available(sample_outputs.clone()),
        brightness: None,
    });
    assert!(
        state
            .drain_commands()
            .contains(&AppCommand::ApplyDisplayMode {
                output: "HDMI-A-1".to_owned(),
                mode_arg: "1920x1080@120.000000".to_owned(),
            })
    );

    // Subsequent DisplayLoaded events in the same session do not re-apply.
    state.apply_system_event(SystemEvent::DisplayLoaded {
        outputs: ToolResult::Available(sample_outputs),
        brightness: None,
    });
    assert!(
        !state
            .drain_commands()
            .iter()
            .any(|c| matches!(c, AppCommand::ApplyDisplayMode { .. }))
    );

    // Selecting a new resolution saves config.display and emits SaveConfig (idx 4: audio=3, ui_scale=1).
    state.open_settings_category(
        SettingsCategory::DisplayAndAudio,
        SettingsPane::Content { index: 4 },
    );
    state.handle_action(NavAction::Confirm); // Open resolution dropdown (4K is idx 0, 1080p is idx 1)
    let _ = state.drain_commands();
    state.select_dropdown_option(1);
    assert_eq!(state.config.display.output.as_deref(), Some("HDMI-A-1"));
    assert_eq!(
        state.config.display.mode.as_deref(),
        Some("1920x1080@120.000000")
    );
    let cmds = state.drain_commands();
    assert!(cmds.contains(&AppCommand::SaveConfig));
    assert!(
        cmds.iter()
            .any(|c| matches!(c, AppCommand::ApplyDisplayMode { .. }))
    );
}

#[test]
fn controller_detail_ui_control_permission_and_disconnect_work_cleanly() {
    use docked::config::ControllerUiControlMode;
    use docked::system::controller_hw::ControllerHwInfo;

    let mut state = AppState::default();
    state.status.connected_gamepads = 2;
    state.update_connected_gamepad_keys(vec![
        "AA:11:22:33:44:01".to_owned(),
        "BB:11:22:33:44:02".to_owned(),
    ]);
    state.apply_system_event(SystemEvent::ControllersHwUpdated(vec![
        ControllerHwInfo {
            id: "AA:11:22:33:44:01".to_owned(),
            mac: Some("AA:11:22:33:44:01".to_owned()),
            name: "DualSense Wireless Controller".to_owned(),
            battery_percent: Some(90),
            charging: false,
            player_slot: 0,
            current_color_rgb: Some([0, 90, 255]),
            supports_led: true,
            led_target: None,
        },
        ControllerHwInfo {
            id: "BB:11:22:33:44:02".to_owned(),
            mac: Some("BB:11:22:33:44:02".to_owned()),
            name: "DualShock 4 Wireless Controller".to_owned(),
            battery_percent: Some(75),
            charging: false,
            player_slot: 1,
            current_color_rgb: Some([255, 25, 25]),
            supports_led: true,
            led_target: None,
        },
    ]));

    // By default: Player 1 can control UI, Player 2 cannot.
    assert!(state.is_controller_permitted_for_ui(Some("AA:11:22:33:44:01"), true));
    assert!(!state.is_controller_permitted_for_ui(Some("BB:11:22:33:44:02"), false));

    // Open ControllerDetail for Player 2 (DualShock 4) at UiControl row (index 4).
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 4 },
    );
    state.settings_sub_page = SettingsSubPage::ControllerDetail;
    state.controller_detail_id = Some("BB:11:22:33:44:02".to_owned());
    let _ = state.drain_commands();

    // Off -> For This Session: permitted in memory, NOT saved to config.toml!
    state.handle_action(NavAction::Right);
    assert_eq!(
        state.controller_ui_control_mode("BB:11:22:33:44:02"),
        ControllerUiControlMode::ForThisSession
    );
    assert!(state.is_controller_permitted_for_ui(Some("BB:11:22:33:44:02"), false));
    assert!(
        !state
            .config
            .controller
            .ui_control_always("BB:11:22:33:44:02")
    );
    assert!(!state.drain_commands().contains(&AppCommand::SaveConfig));

    // For This Session -> Always: persisted to config.toml!
    state.handle_action(NavAction::Right);
    assert_eq!(
        state.controller_ui_control_mode("BB:11:22:33:44:02"),
        ControllerUiControlMode::Always
    );
    assert!(
        state
            .config
            .controller
            .ui_control_always("BB:11:22:33:44:02")
    );
    assert!(state.drain_commands().contains(&AppCommand::SaveConfig));

    // Back to For This Session, then disconnect -> DisconnectBluetooth emitted & session grant pruned!
    state.handle_action(NavAction::Left);
    assert_eq!(
        state.controller_ui_control_mode("BB:11:22:33:44:02"),
        ControllerUiControlMode::ForThisSession
    );
    let _ = state.drain_commands();

    state.handle_action(NavAction::Down); // index 5 = Disconnect
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.settings_sub_page, SettingsSubPage::None);
    let cmds = state.drain_commands();
    assert!(cmds.contains(&AppCommand::DisconnectBluetooth {
        mac: "BB:11:22:33:44:02".to_owned(),
    }));

    state.update_connected_gamepad_keys(vec!["AA:11:22:33:44:01".to_owned()]);
    state.apply_system_event(SystemEvent::ControllersHwUpdated(vec![ControllerHwInfo {
        id: "AA:11:22:33:44:01".to_owned(),
        mac: Some("AA:11:22:33:44:01".to_owned()),
        name: "DualSense Wireless Controller".to_owned(),
        battery_percent: Some(90),
        charging: false,
        player_slot: 0,
        current_color_rgb: Some([0, 90, 255]),
        supports_led: true,
        led_target: None,
    }]));
    assert_eq!(
        state.controller_ui_control_mode("BB:11:22:33:44:02"),
        ControllerUiControlMode::Off
    );
}

#[test]
fn turning_bluetooth_off_requires_confirmation_modal_while_turning_on_is_immediate() {
    let mut state = AppState::default();
    state.apply_system_event(SystemEvent::BluetoothLoaded(ToolResult::Available(
        BluetoothSnapshot {
            powered: true,
            devices: Vec::new(),
        },
    )));

    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 0 },
    );
    let _ = state.drain_commands();

    // Turning Bluetooth OFF opens a confirmation modal with Cancel focused by default.
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.pending_confirm,
        Some(PendingConfirm::Modal {
            action: ConfirmAction::DisableBluetooth,
            confirm_focused: false,
        })
    );
    assert_eq!(state.drain_commands(), Vec::<AppCommand>::new());

    // Pressing Confirm while Cancel is focused aborts safely without disabling Bluetooth.
    state.handle_action(NavAction::Confirm);
    assert!(state.pending_confirm.is_none());
    assert_eq!(state.drain_commands(), Vec::<AppCommand>::new());

    // Re-open, move to Turn Off Bluetooth, and confirm -> emits SetBluetoothPower(false).
    state.handle_action(NavAction::Confirm);
    state.handle_action(NavAction::Right);
    state.handle_action(NavAction::Confirm);
    assert!(state.pending_confirm.is_none());
    let cmds = state.drain_commands();
    assert!(cmds.contains(&AppCommand::SetBluetoothPower(false)));
    assert!(cmds.contains(&AppCommand::UpdateBluetoothContext));

    // When Bluetooth is OFF, toggling it ON happens immediately with no modal.
    state.apply_system_event(SystemEvent::BluetoothLoaded(ToolResult::Available(
        BluetoothSnapshot {
            powered: false,
            devices: Vec::new(),
        },
    )));
    let _ = state.drain_commands();
    state.handle_action(NavAction::Confirm);
    assert!(state.pending_confirm.is_none());
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::SetBluetoothPower(true)]
    );
}

#[test]
fn resource_monitor_opens_on_demand_refreshes_and_stops_when_closed() {
    use docked::system::resources::{GpuResourceInfo, StorageMountInfo, SystemResourcesSnapshot};

    let mut state = AppState::default();
    assert!(!state.is_resource_monitor_open());

    state.open_settings_category(
        SettingsCategory::System,
        SettingsPane::Content {
            index: SystemSettingRow::ResourceMonitor.index(),
        },
    );
    let _ = state.drain_commands();
    assert!(!state.is_resource_monitor_open());

    // Activating Resource Monitor opens the sub-page and triggers an on-demand sample.
    state.handle_action(NavAction::Confirm);
    assert!(state.is_resource_monitor_open());
    assert_eq!(state.settings_sub_page, SettingsSubPage::ResourceMonitor);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::RefreshResources {
            include_storage: true,
        }]
    );

    // Loading a snapshot populates 5 focusable cards (CPU, RAM, GPU, 1 mount, System) + Refresh.
    state.apply_system_event(SystemEvent::ResourcesLoaded(SystemResourcesSnapshot {
        cpu_usage_percent: Some(24.5),
        cpu_cores: 4,
        cpu_freq_mhz: Some(1800),
        cpu_temp_celsius: Some(49.0),
        load_avg: Some((0.45, 0.32, 0.28)),
        ram_used_bytes: 1_500_000_000,
        ram_total_bytes: 4_000_000_000,
        swap_used_bytes: 0,
        swap_total_bytes: 0,
        gpu: GpuResourceInfo {
            driver: Some("v3d".to_owned()),
            busy_percent: Some(18.0),
            freq_mhz: Some(500),
            max_freq_mhz: Some(800),
            vram_used_bytes: None,
            vram_total_bytes: None,
            temp_celsius: None,
        },
        storage: vec![StorageMountInfo {
            mount_point: "/".to_owned(),
            used_bytes: 12_000_000_000,
            total_bytes: 32_000_000_000,
            avail_bytes: 19_000_000_000,
        }],
        uptime_secs: Some(3720),
        kernel_release: Some("6.12.22".to_owned()),
        app_rss_bytes: Some(48_000_000),
    }));
    assert_eq!(state.resource_monitor_card_count(), 5);

    // Moving to Refresh Now (index 5) and pressing Confirm requests a full refresh.
    for _ in 0..5 {
        state.handle_action(NavAction::Down);
    }
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::RefreshResources {
            include_storage: true,
        }]
    );

    // Pressing Back closes Resource Monitor (stopping all foreground refresh scheduling)
    // and returns focus to SystemSettingRow::ResourceMonitor.
    state.handle_action(NavAction::Back);
    assert!(!state.is_resource_monitor_open());
    assert_eq!(state.settings_sub_page, SettingsSubPage::None);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::System,
            pane: SettingsPane::Content {
                index: SystemSettingRow::ResourceMonitor.index(),
            },
        }
    );
}

#[test]
fn audio_refresh_with_empty_sinks_emits_command_and_feedback() {
    use docked::system::audio::{AudioSnapshot, AudioVolume};

    let mut state = AppState::default();
    state.apply_system_event(SystemEvent::AudioLoaded(ToolResult::Available(
        AudioSnapshot {
            sinks: Vec::new(),
            volume: Some(AudioVolume {
                percent: 50,
                muted: false,
            }),
        },
    )));

    // Empty sinks still expose: 0=Volume, 1=Mute, 2=Test Audio, 3=Empty Notice,
    // 4=Refresh Audio Devices, 5=Run Audio Diagnostics.
    state.open_settings_category(
        SettingsCategory::DisplayAndAudio,
        SettingsPane::Content { index: 4 },
    );
    let _ = state.drain_commands();

    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Refreshing audio devices...")
    );
    assert_eq!(state.drain_commands(), vec![AppCommand::RefreshAudio]);
    state.apply_system_event(SystemEvent::AudioLoaded(ToolResult::Available(
        AudioSnapshot {
            sinks: Vec::new(),
            volume: None,
        },
    )));
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Audio refreshed — no output devices found")
    );
}

#[test]
fn audio_troubleshooting_diagnostics_and_recovery_actions() {
    use docked::system::audio::{
        AudioDiagnosticItem, AudioDiagnosticsReport, AudioSnapshot, DiagnosticSeverity,
    };

    let mut state = AppState::default();
    state.apply_system_event(SystemEvent::AudioLoaded(ToolResult::Available(
        AudioSnapshot {
            sinks: Vec::new(),
            volume: None,
        },
    )));
    state.open_settings_category(
        SettingsCategory::DisplayAndAudio,
        SettingsPane::Content { index: 5 },
    );
    let _ = state.drain_commands();

    // Index 5 (Run Audio Diagnostics) opens AudioTroubleshooting sub-page.
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.settings_sub_page,
        SettingsSubPage::AudioTroubleshooting
    );
    assert!(state.system_ui.audio_diagnostics_running);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::RunAudioDiagnostics]
    );

    // Diagnostics complete with 2 check items -> 3 cards (summary + 2 items), actions at 3/4/5.
    state.apply_system_event(SystemEvent::AudioDiagnosticsFinished(
        AudioDiagnosticsReport {
            items: vec![
                AudioDiagnosticItem {
                    check: "User Audio Services".to_owned(),
                    severity: DiagnosticSeverity::Pass,
                    summary: "pipewire=active • pipewire-pulse=active • wireplumber=active"
                        .to_owned(),
                    detail: None,
                },
                AudioDiagnosticItem {
                    check: "Hardware vs. PipeWire Sinks".to_owned(),
                    severity: DiagnosticSeverity::Fail,
                    summary: "1 ALSA card(s) found, but wpctl lists 0 output sinks".to_owned(),
                    detail: Some("Try Restart Audio Stack".to_owned()),
                },
            ],
            log_path: Some("/tmp/audio-diagnostics.log".to_owned()),
            raw_log: "sample".to_owned(),
        },
    ));
    assert!(!state.system_ui.audio_diagnostics_running);
    assert_eq!(state.audio_troubleshooting_card_count(), 3);

    // Index 4 = Restart Audio Stack.
    for _ in 0..4 {
        state.handle_action(NavAction::Down);
    }
    state.handle_action(NavAction::Confirm);
    assert!(state.system_ui.audio_recovery_busy);
    assert_eq!(state.drain_commands(), vec![AppCommand::RestartAudioStack]);
    state.apply_system_event(SystemEvent::AudioActionFinished(Ok(
        "Audio stack restarted".to_owned(),
    )));
    assert!(!state.system_ui.audio_recovery_busy);
    let _ = state.drain_commands();

    // Index 5 = Reset WirePlumber State -> opens confirmation modal (Cancel focused by default).
    state.handle_action(NavAction::Down);
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.pending_confirm,
        Some(PendingConfirm::Modal {
            action: ConfirmAction::ResetWirePlumberState,
            confirm_focused: false,
        })
    );
    assert_eq!(state.drain_commands(), Vec::<AppCommand>::new());

    // Confirming emits ResetWirePlumberState.
    state.handle_action(NavAction::Right);
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::ResetWirePlumberState]
    );

    // Back returns cleanly to Run Audio Diagnostics in Display & Audio.
    state.handle_action(NavAction::Back);
    assert_eq!(state.settings_sub_page, SettingsSubPage::None);
    assert_eq!(
        state.focus,
        FocusRegion::Settings {
            category: SettingsCategory::DisplayAndAudio,
            pane: SettingsPane::Content { index: 5 },
        }
    );
}

#[test]
fn lightbar_mode_steps_in_controllers_settings_and_syncs_profiles() {
    use docked::config::ControllerLightbarMode;

    let mut state = AppState::default();
    assert_eq!(
        state.config.controller.lightbar_mode,
        ControllerLightbarMode::KeepDockedColor
    );

    // Bluetooth is Unavailable by default => 3 BT rows; Controller rows start at index 3:
    // 3=Test, 4=ButtonPrompts, 5=HdmiCec, 6=AutoHideCursor, 7=TrackpadClick, 8=LightbarMode.
    state.open_settings_category(
        SettingsCategory::ControllersAndBluetooth,
        SettingsPane::Content { index: 8 },
    );
    let _ = state.drain_commands();

    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.config.controller.lightbar_mode,
        ControllerLightbarMode::GameControlled
    );
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::SaveConfig, AppCommand::SyncControllerProfiles]
    );

    state.handle_action(NavAction::Right);
    assert_eq!(
        state.config.controller.lightbar_mode,
        ControllerLightbarMode::Off
    );
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::SaveConfig, AppCommand::SyncControllerProfiles]
    );

    state.handle_action(NavAction::Left);
    assert_eq!(
        state.config.controller.lightbar_mode,
        ControllerLightbarMode::GameControlled
    );
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::SaveConfig, AppCommand::SyncControllerProfiles]
    );
}

#[test]
fn end_game_task_tile_appears_when_session_active_and_quits_via_confirmation() {
    let config = AppConfig {
        hosts: vec![HostConfig::new("h1", "Gaming PC", "192.0.2.10")],
        ..AppConfig::default()
    };
    let mut state = AppState::new(config);
    state.apply_moonlight_event(MoonlightEvent::HostStatusChanged {
        host_id: "h1".to_owned(),
        online: true,
    });
    state.apply_moonlight_event(MoonlightEvent::AppsLoaded {
        host_id: "h1".to_owned(),
        apps: Ok(vec!["Steam Big Picture".to_owned()]),
    });

    // Navigate Home -> Moonlight -> Gaming PC.
    state.handle_action(NavAction::Confirm);
    state.handle_action(NavAction::Confirm);
    assert_eq!(state.tiles.len(), 1);

    // Start Steam Big Picture -> End Game / Task tile appears at index 1.
    state.activate_tile(0);
    let _ = state.drain_commands();
    assert_eq!(state.tiles.len(), 2);
    assert_eq!(state.tiles[1].title, "End Game / Task");

    // Activating End Game / Task opens a confirmation modal defaulting to Cancel.
    state.activate_tile(1);
    assert_eq!(
        state.pending_confirm,
        Some(PendingConfirm::Modal {
            action: ConfirmAction::QuitHostApp {
                host_id: "h1".to_owned(),
                host_name: "Gaming PC".to_owned(),
                app_name: Some("Steam Big Picture".to_owned()),
            },
            confirm_focused: false,
        })
    );
    assert_eq!(state.drain_commands(), Vec::<AppCommand>::new());

    // Confirming emits AppCommand::QuitHostApp.
    state.handle_action(NavAction::Right);
    state.handle_action(NavAction::Confirm);
    assert_eq!(
        state.drain_commands(),
        vec![AppCommand::QuitHostApp {
            host_id: "h1".to_owned(),
        }]
    );

    // QuitFinished(Ok(())) clears running state and removes the End Game / Task tile.
    state.apply_moonlight_event(MoonlightEvent::QuitFinished {
        host_id: "h1".to_owned(),
        host_name: "Gaming PC".to_owned(),
        result: Ok(()),
    });
    assert_eq!(state.tiles.len(), 1);
    assert_eq!(state.tiles[0].status, TileStatus::Online);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "verifies Stream Health toggles, pre-launch warning modal, Match FPS & Launch, and post-stream alert end-to-end"
)]
fn stream_health_unified_settings_warning_modal_and_last_report_flow() {
    use docked::config::{FrameRate, VideoCodec};
    use docked::moonlight::health::{
        MoonlightLogWarnings, MoonlightSessionStats, diagnose_stream_session,
    };
    use docked::system::display::{DisplayMode, DisplayOutput};

    let config = AppConfig {
        hosts: vec![HostConfig::new("h1", "Gaming PC", "192.0.2.10")],
        ..AppConfig::default()
    };
    let mut state = AppState::new(config);
    state.apply_moonlight_event(MoonlightEvent::HostStatusChanged {
        host_id: "h1".to_owned(),
        online: true,
    });
    state.apply_moonlight_event(MoonlightEvent::AppsLoaded {
        host_id: "h1".to_owned(),
        apps: Ok(vec!["Hades".to_owned()]),
    });
    // Simulate a 4K 30 Hz TV output (60 FPS stream target -> critical mismatch!).
    state.apply_system_event(SystemEvent::DisplayLoaded {
        outputs: ToolResult::Available(vec![DisplayOutput {
            name: "HDMI-A-1".to_owned(),
            description: "Living Room TV".to_owned(),
            enabled: true,
            modes: vec![DisplayMode {
                width: 3840,
                height: 2160,
                refresh_hz: "30.000000".to_owned(),
                current: true,
            }],
        }]),
        brightness: None,
    });

    // 1. Unified Stream Health section inside Streaming settings collapses dependent toggles cleanly.
    let rows = state.streaming_rows();
    let pre_idx = rows
        .iter()
        .position(|&r| r == docked::state::navigation::StreamingSettingRow::StreamHealthPreChecks)
        .expect("StreamHealthPreChecks must appear in Streaming settings");
    assert!(
        rows.contains(&docked::state::navigation::StreamingSettingRow::StreamHealthPreWarnings)
    );
    assert!(rows.contains(&docked::state::navigation::StreamingSettingRow::StreamHealthPostAlerts));

    state.open_settings_category(
        SettingsCategory::Streaming,
        SettingsPane::Content { index: pre_idx },
    );
    let _ = state.drain_commands();
    state.handle_action(NavAction::Confirm);
    assert!(!state.config.stream_health.pre_stream_checks);
    assert!(
        !state
            .streaming_rows()
            .contains(&docked::state::navigation::StreamingSettingRow::StreamHealthPreWarnings)
    );

    // Re-enable Pre-Stream Checks so pre-launch critical warning prompt triggers.
    state.handle_action(NavAction::Confirm);
    assert!(state.config.stream_health.pre_stream_checks);
    let _ = state.drain_commands();

    // 2. Activating a Moonlight app with 60 FPS on 30 Hz immediately opens the warning modal.
    state.return_to_library();
    state.handle_action(NavAction::Confirm); // Moonlight
    state.handle_action(NavAction::Confirm); // Gaming PC
    state.activate_tile(0); // Hades
    assert!(state.stream_warning_modal.is_some());
    assert_eq!(
        state.stream_warning_modal.as_ref().unwrap().focused_button,
        2
    );
    assert_eq!(state.drain_commands(), Vec::<AppCommand>::new());

    // Confirming Match FPS & Launch updates config.stream.fps, saves, syncs, and launches Moonlight.
    state.handle_action(NavAction::Confirm);
    assert!(state.stream_warning_modal.is_none());
    assert_eq!(state.config.stream.fps, FrameRate::MatchDisplay);
    let cmds = state.drain_commands();
    assert!(cmds.contains(&AppCommand::SaveConfig));
    assert!(cmds.contains(&AppCommand::SyncMoonlightConf));
    assert!(cmds.contains(&AppCommand::LaunchStream {
        host_id: "h1".to_owned(),
        app_name: "Hades".to_owned(),
    }));

    // 3. Post-stream telemetry report triggers issue alert toast and populates Last Stream Report.
    let post = diagnose_stream_session(
        "Gaming PC".to_owned(),
        "Hades".to_owned(),
        60,
        Some(60.0),
        VideoCodec::Hevc,
        Some(MoonlightSessionStats {
            incoming_fps: Some(60.0),
            decoding_fps: Some(60.0),
            rendering_fps: Some(54.0),
            network_drops_pct: Some(0.0),
            ..MoonlightSessionStats::default()
        }),
        MoonlightLogWarnings {
            presentation_wait_timeouts: 6,
            ..MoonlightLogWarnings::default()
        },
        None,
    );
    state.apply_moonlight_event(MoonlightEvent::PostStreamReportReady(post));
    assert!(state.system_ui.last_stream_report.is_some());
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|s| s.contains("Stream Health"))
    );
}
