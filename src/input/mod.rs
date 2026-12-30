//! Controller and keyboard input abstractions, deadzone hysteresis, and key repeat.

use std::time::{Duration, Instant};

use eframe::egui;

use crate::config::{
    BindableAction, ControllerButton, ControllerConfig, GlyphStyle, HotkeyBinding, KeyboardKey,
};

pub mod cec;
pub mod gamepad;
pub mod hw_keys;

/// Deadzone threshold for right-stick menu scrolling.
pub const RIGHT_STICK_SCROLL_DEADZONE: f32 = 0.18;

/// Sony Interactive Entertainment USB/Bluetooth Vendor ID.
pub const SONY_VENDOR_ID: u16 = 0x054C;

/// Microsoft Corporation USB/Bluetooth Vendor ID.
pub const MICROSOFT_VENDOR_ID: u16 = 0x045E;

/// Sony `DualSense` USB/Bluetooth Product ID.
pub const SONY_DUALSENSE_PID: u16 = 0x0CE6;

/// Sony `DualSense` Edge USB/Bluetooth Product ID.
pub const SONY_DUALSENSE_EDGE_PID: u16 = 0x0DF2;

/// Sony `DualShock` 4 (v1) Product ID.
pub const SONY_DS4_V1_PID: u16 = 0x05C4;

/// Sony `DualShock` 4 (v2) Product ID.
pub const SONY_DS4_V2_PID: u16 = 0x09CC;

/// Sony `DualShock` 4 Wireless Adapter Product ID.
pub const SONY_DS4_DONGLE_PID: u16 = 0x0BA0;

/// Sony `DualShock` 3 Product ID.
pub const SONY_DS3_PID: u16 = 0x0268;

/// Stick deflection required to trigger a directional navigation event.
pub const STICK_ENGAGE_THRESHOLD: f32 = 0.55;

/// Stick deflection below which an active directional input is released.
pub const STICK_RELEASE_THRESHOLD: f32 = 0.35;

/// Analog trigger deflection required to emit a single debounced trigger press.
pub const TRIGGER_ENGAGE_THRESHOLD: f32 = 0.5;

/// Analog trigger deflection below which a held trigger resets for the next press.
pub const TRIGGER_RELEASE_THRESHOLD: f32 = 0.3;

/// Initial delay before a held directional input starts repeating.
pub const DEFAULT_REPEAT_DELAY: Duration = Duration::from_millis(350);

/// Interval between repeated directional events while held.
pub const DEFAULT_REPEAT_INTERVAL: Duration = Duration::from_millis(120);

/// High-level controller-driven navigation action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavAction {
    /// Move focus upward.
    Up,
    /// Move focus downward.
    Down,
    /// Move focus left.
    Left,
    /// Move focus right.
    Right,
    /// Activate the currently focused element (A / Cross / Enter).
    Confirm,
    /// Navigate back or close the active overlay (B / Circle / Escape).
    Back,
    /// Toggle the fullscreen Settings view (`Options` / `Menu` / `F1` / `O`).
    Menu,
    /// Toggle the Addons overlay (`Share` / `Create` / `View` / `F2`).
    ToggleAddons,
    /// Switch to previous category in Settings or cycle OSK layer (`LB` / `L1` / `[`).
    LeftShoulder,
    /// Switch to next category in Settings (`RB` / `R1` / `]`).
    RightShoulder,
    /// Insert a space when the OSK is active (Y / Triangle / Space).
    Space,
    /// Delete the previous character when the OSK is active (X / Square / Backspace).
    Backspace,
    /// Toggle uppercase/lowercase in the OSK.
    Shift,
    /// Immediately submit/confirm the active OSK input (`Enter`, `R2`/`RT`, `Options`/`Menu`).
    OskSubmit,
    /// Move the OSK text cursor one character left (`L1`/`LB`).
    OskCursorLeft,
    /// Move the OSK text cursor one character right (`R1`/`RB`).
    OskCursorRight,
}

/// Cardinal navigation direction for D-pad and analog stick repeaters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Upward direction.
    Up,
    /// Downward direction.
    Down,
    /// Leftward direction.
    Left,
    /// Rightward direction.
    Right,
}

impl Direction {
    /// Converts this cardinal direction into the corresponding [`NavAction`].
    #[must_use]
    pub const fn into_nav_action(self) -> NavAction {
        match self {
            Self::Up => NavAction::Up,
            Self::Down => NavAction::Down,
            Self::Left => NavAction::Left,
            Self::Right => NavAction::Right,
        }
    }
}

/// Detected controller family used for automatic button prompt glyphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DetectedControllerType {
    /// Xbox / `XInput` / generic fallback layout.
    #[default]
    Xbox,
    /// Sony `DualShock` / `DualSense` `PlayStation` layout.
    PlayStation,
}

impl DetectedControllerType {
    /// Human-readable label for the detected controller type.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Xbox => "Xbox",
            Self::PlayStation => "PlayStation",
        }
    }
}

/// Active prompt style rendered across UI controls and footers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PromptStyle {
    /// Xbox controller glyphs.
    #[default]
    Xbox,
    /// `PlayStation` controller glyphs.
    PlayStation,
    /// Keyboard fallback keycaps (shown automatically when no gamepad is connected in `Auto` mode).
    Keyboard,
}

impl PromptStyle {
    /// Human-readable label for the active prompt style.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Xbox => "Xbox",
            Self::PlayStation => "PlayStation",
            Self::Keyboard => "Keyboard",
        }
    }
}

/// Physical controller silhouette used by the interactive Controller Tester diagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ControllerModel {
    /// Sony `DualSense` (PS5).
    DualSense,
    /// Sony `DualShock` 4 (PS4).
    DualShock4,
    /// Sony `DualShock` 3 (PS3).
    DualShock3,
    /// Xbox / standard asymmetrical stick layout.
    #[default]
    Xbox,
}

impl ControllerModel {
    /// All supported controller tester silhouettes in cycle order.
    pub const ALL: [Self; 4] = [
        Self::DualSense,
        Self::DualShock4,
        Self::DualShock3,
        Self::Xbox,
    ];

    /// Advances to the next silhouette preview.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::DualSense => Self::DualShock4,
            Self::DualShock4 => Self::DualShock3,
            Self::DualShock3 => Self::Xbox,
            Self::Xbox => Self::DualSense,
        }
    }

    /// Moves to the previous silhouette preview.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::DualSense => Self::Xbox,
            Self::DualShock4 => Self::DualSense,
            Self::DualShock3 => Self::DualShock4,
            Self::Xbox => Self::DualShock3,
        }
    }

    /// Human-readable display name for this controller layout.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DualSense => "DualSense (PS5)",
            Self::DualShock4 => "DualShock 4 (PS4)",
            Self::DualShock3 => "DualShock 3 (PS3)",
            Self::Xbox => "Xbox",
        }
    }

    /// Returns whether this silhouette uses `PlayStation` button symbols (`×`, `○`, `□`, `△`).
    #[must_use]
    pub const fn is_playstation(self) -> bool {
        matches!(self, Self::DualSense | Self::DualShock4 | Self::DualShock3)
    }
}

/// Detects the specific [`ControllerModel`] from USB/Bluetooth VID, PID, and name strings.
#[must_use]
pub fn detect_controller_model(
    vendor_id: Option<u16>,
    product_id: Option<u16>,
    name: &str,
    os_name: &str,
) -> ControllerModel {
    if vendor_id == Some(SONY_VENDOR_ID) {
        match product_id {
            Some(SONY_DUALSENSE_PID | SONY_DUALSENSE_EDGE_PID) => {
                return ControllerModel::DualSense;
            }
            Some(SONY_DS4_V1_PID | SONY_DS4_V2_PID | SONY_DS4_DONGLE_PID) => {
                return ControllerModel::DualShock4;
            }
            Some(SONY_DS3_PID) => return ControllerModel::DualShock3,
            _ => {}
        }
    }

    let combined = format!(
        "{} {}",
        name.to_ascii_lowercase(),
        os_name.to_ascii_lowercase()
    );
    if combined.contains("dualsense") || combined.contains("ps5") {
        ControllerModel::DualSense
    } else if combined.contains("dualshock 3")
        || combined.contains("ps3")
        || combined.contains("playstation(r)3")
    {
        ControllerModel::DualShock3
    } else if combined.contains("dualshock")
        || combined.contains("ps4")
        || combined.contains("wireless controller")
        || vendor_id == Some(SONY_VENDOR_ID)
    {
        ControllerModel::DualShock4
    } else {
        ControllerModel::Xbox
    }
}

/// Detects whether a gamepad uses `PlayStation` or Xbox glyphs from its USB VID and name strings.
#[must_use]
pub fn detect_controller_type(
    vendor_id: Option<u16>,
    name: &str,
    os_name: &str,
) -> DetectedControllerType {
    const PS_MARKERS: [&str; 6] = [
        "dualsense",
        "dualshock",
        "ps4",
        "ps5",
        "playstation",
        "wireless controller",
    ];

    if vendor_id == Some(SONY_VENDOR_ID) {
        return DetectedControllerType::PlayStation;
    }
    if vendor_id == Some(MICROSOFT_VENDOR_ID) {
        return DetectedControllerType::Xbox;
    }

    let combined = format!(
        "{} {}",
        name.to_ascii_lowercase(),
        os_name.to_ascii_lowercase()
    );
    if combined.contains("xbox") || combined.contains("xinput") {
        return DetectedControllerType::Xbox;
    }
    if PS_MARKERS.iter().any(|marker| combined.contains(marker)) {
        DetectedControllerType::PlayStation
    } else {
        DetectedControllerType::Xbox
    }
}

/// Metadata for the currently active connected gamepad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveGamepadInfo {
    /// Display name reported by `gilrs`.
    pub name: String,
    /// Auto-detected controller family.
    pub detected_type: DetectedControllerType,
    /// Auto-detected physical controller silhouette for the Controller Tester.
    pub model: ControllerModel,
    /// Optional USB/Bluetooth vendor ID.
    pub vendor_id: Option<u16>,
    /// Optional USB/Bluetooth product ID.
    pub product_id: Option<u16>,
    /// Stable per-controller profile key (normalized MAC, HID bus ID, or `DEV-VID-PID`) used
    /// to resolve remembered per-controller button mappings.
    pub profile_key: Option<String>,
}

/// Compact live snapshot of all controller inputs for the interactive Controller Tester.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ControllerLiveState {
    /// Bitmask of pressed [`ControllerButton`]s (bits 0..12) and D-pad directions (bits 12..16).
    pub pressed_mask: u16,
    /// Left analog stick `(x, y)` in `-1.0..=1.0` (`+y` is up).
    pub left_stick: (f32, f32),
    /// Right analog stick `(x, y)` in `-1.0..=1.0` (`+y` is up).
    pub right_stick: (f32, f32),
    /// Left analog trigger `L2`/`LT` deflection in `0.0..=1.0`.
    pub left_trigger: f32,
    /// Right analog trigger `R2`/`RT` deflection in `0.0..=1.0`.
    pub right_trigger: f32,
}

impl ControllerLiveState {
    /// Bit index for D-pad Up.
    pub const DPAD_UP_BIT: u16 = 1 << 12;
    /// Bit index for D-pad Down.
    pub const DPAD_DOWN_BIT: u16 = 1 << 13;
    /// Bit index for D-pad Left.
    pub const DPAD_LEFT_BIT: u16 = 1 << 14;
    /// Bit index for D-pad Right.
    pub const DPAD_RIGHT_BIT: u16 = 1 << 15;

    /// Returns the bit mask corresponding to `button`.
    #[must_use]
    pub const fn button_bit(button: ControllerButton) -> u16 {
        match button {
            ControllerButton::South => 1 << 0,
            ControllerButton::East => 1 << 1,
            ControllerButton::West => 1 << 2,
            ControllerButton::North => 1 << 3,
            ControllerButton::LeftBumper => 1 << 4,
            ControllerButton::RightBumper => 1 << 5,
            ControllerButton::LeftTrigger => 1 << 6,
            ControllerButton::RightTrigger => 1 << 7,
            ControllerButton::Start => 1 << 8,
            ControllerButton::Select => 1 << 9,
            ControllerButton::LeftThumb => 1 << 10,
            ControllerButton::RightThumb => 1 << 11,
        }
    }

    /// Returns the bit mask corresponding to a D-pad [`Direction`].
    #[must_use]
    pub const fn dpad_bit(dir: Direction) -> u16 {
        match dir {
            Direction::Up => Self::DPAD_UP_BIT,
            Direction::Down => Self::DPAD_DOWN_BIT,
            Direction::Left => Self::DPAD_LEFT_BIT,
            Direction::Right => Self::DPAD_RIGHT_BIT,
        }
    }

    /// Marks `button` as pressed or released.
    pub const fn set_button(&mut self, button: ControllerButton, pressed: bool) {
        let bit = Self::button_bit(button);
        if pressed {
            self.pressed_mask |= bit;
        } else {
            self.pressed_mask &= !bit;
        }
    }

    /// Marks a D-pad direction as pressed or released.
    pub const fn set_dpad(&mut self, dir: Direction, pressed: bool) {
        let bit = Self::dpad_bit(dir);
        if pressed {
            self.pressed_mask |= bit;
        } else {
            self.pressed_mask &= !bit;
        }
    }

    /// Returns whether `button` is currently pressed.
    #[must_use]
    pub const fn is_button_pressed(&self, button: ControllerButton) -> bool {
        (self.pressed_mask & Self::button_bit(button)) != 0
    }

    /// Returns whether a D-pad direction is currently pressed.
    #[must_use]
    pub const fn is_dpad_pressed(&self, dir: Direction) -> bool {
        (self.pressed_mask & Self::dpad_bit(dir)) != 0
    }
}

/// Dynamic button prompt resolver combining [`ControllerConfig`] with the active controller type,
/// optional per-controller profile key, and connection count (falling back to keyboard prompts
/// when no gamepad is connected in `Auto` mode).
#[derive(Debug, Clone, Copy)]
pub struct ButtonGlyphs<'a> {
    config: &'a ControllerConfig,
    style: DetectedControllerType,
    prompt_style: PromptStyle,
    profile_key: Option<&'a str>,
}

impl<'a> ButtonGlyphs<'a> {
    /// Resolves effective button glyphs assuming a controller is active using Global Default.
    #[must_use]
    pub const fn resolve(config: &'a ControllerConfig, detected: DetectedControllerType) -> Self {
        Self::resolve_for_controller(config, detected, 1, None)
    }

    /// Resolves effective button glyphs, switching automatically to [`PromptStyle::Keyboard`]
    /// when `connected_gamepads == 0` and `config.glyph_style == GlyphStyle::Auto`.
    #[must_use]
    pub const fn resolve_for_connection(
        config: &'a ControllerConfig,
        detected: DetectedControllerType,
        connected_gamepads: usize,
    ) -> Self {
        Self::resolve_for_controller(config, detected, connected_gamepads, None)
    }

    /// Resolves effective button glyphs for a specific controller `profile_key` (or `None` for
    /// Global Default).
    #[must_use]
    pub const fn resolve_for_controller(
        config: &'a ControllerConfig,
        detected: DetectedControllerType,
        connected_gamepads: usize,
        profile_key: Option<&'a str>,
    ) -> Self {
        let (style, prompt_style) = match config.glyph_style {
            GlyphStyle::Auto if connected_gamepads == 0 => (detected, PromptStyle::Keyboard),
            GlyphStyle::Auto => (
                detected,
                match detected {
                    DetectedControllerType::PlayStation => PromptStyle::PlayStation,
                    DetectedControllerType::Xbox => PromptStyle::Xbox,
                },
            ),
            GlyphStyle::PlayStation => (
                DetectedControllerType::PlayStation,
                PromptStyle::PlayStation,
            ),
            GlyphStyle::Xbox => (DetectedControllerType::Xbox, PromptStyle::Xbox),
            GlyphStyle::Keyboard => (detected, PromptStyle::Keyboard),
        };
        Self {
            config,
            style,
            prompt_style,
            profile_key,
        }
    }

    /// Returns the resolved controller glyph family (Xbox or `PlayStation`).
    #[must_use]
    pub const fn active_style(&self) -> DetectedControllerType {
        self.style
    }

    /// Returns the active prompt style including automatic [`PromptStyle::Keyboard`] fallback.
    #[must_use]
    pub const fn prompt_style(&self) -> PromptStyle {
        self.prompt_style
    }

    /// Returns `true` when keyboard fallback prompts are active.
    #[must_use]
    pub const fn is_keyboard(&self) -> bool {
        matches!(self.prompt_style, PromptStyle::Keyboard)
    }

    /// Returns the effective [`ControllerButton`] bound to `action`.
    #[must_use]
    pub fn effective_button(&self, action: BindableAction) -> ControllerButton {
        self.config.effective_button_for(self.profile_key, action)
    }

    /// Returns the formatted glyph label for any [`ControllerButton`].
    #[must_use]
    pub const fn button_label(&self, button: ControllerButton) -> &'static str {
        match self.style {
            DetectedControllerType::PlayStation => match button {
                ControllerButton::South => "[×]",
                ControllerButton::East => "[○]",
                ControllerButton::West => "[□]",
                ControllerButton::North => "[△]",
                ControllerButton::LeftBumper => "[L1]",
                ControllerButton::RightBumper => "[R1]",
                ControllerButton::LeftTrigger => "[L2]",
                ControllerButton::RightTrigger => "[R2]",
                ControllerButton::Start => "[Options]",
                ControllerButton::Select => "[Share]",
                ControllerButton::LeftThumb => "[L3]",
                ControllerButton::RightThumb => "[R3]",
            },
            DetectedControllerType::Xbox => match button {
                ControllerButton::South => "[A]",
                ControllerButton::East => "[B]",
                ControllerButton::West => "[X]",
                ControllerButton::North => "[Y]",
                ControllerButton::LeftBumper => "[LB]",
                ControllerButton::RightBumper => "[RB]",
                ControllerButton::LeftTrigger => "[LT]",
                ControllerButton::RightTrigger => "[RT]",
                ControllerButton::Start => "[Menu]",
                ControllerButton::Select => "[View]",
                ControllerButton::LeftThumb => "[L3]",
                ControllerButton::RightThumb => "[R3]",
            },
        }
    }

    /// Returns the keyboard keycap label matching `poll_keyboard_actions` for `action`.
    #[must_use]
    pub const fn keyboard_action_keycap(action: BindableAction) -> &'static str {
        match action {
            BindableAction::Confirm | BindableAction::OskSubmit => "Enter",
            BindableAction::Back | BindableAction::OpenSettings => "Esc",
            BindableAction::ContextMenu => "X",
            BindableAction::OpenAddons => "F2",
            BindableAction::OskNextLayer => "Tab",
            BindableAction::OskBackspace => "Bksp",
            BindableAction::OskSpace => "Space",
        }
    }

    /// Returns the formatted glyph label for a logical [`BindableAction`], honoring automatic
    /// keyboard fallback when no controller is connected.
    #[must_use]
    pub fn action_label(&self, action: BindableAction) -> &'static str {
        if self.is_keyboard() {
            return match action {
                BindableAction::Confirm | BindableAction::OskSubmit => "[Enter]",
                BindableAction::Back | BindableAction::OpenSettings => "[Esc]",
                BindableAction::ContextMenu => "[X]",
                BindableAction::OpenAddons => "[F2]",
                BindableAction::OskNextLayer => "[Tab]",
                BindableAction::OskBackspace => "[Bksp]",
                BindableAction::OskSpace => "[Space]",
            };
        }
        self.button_label(self.effective_button(action))
    }

    /// Glyph for Confirm / Select.
    #[must_use]
    pub fn confirm(&self) -> &'static str {
        self.action_label(BindableAction::Confirm)
    }

    /// Glyph for Back / Cancel.
    #[must_use]
    pub fn back(&self) -> &'static str {
        self.action_label(BindableAction::Back)
    }

    /// Glyph for Tile Settings / Manage context action.
    #[must_use]
    pub fn context_menu(&self) -> &'static str {
        self.action_label(BindableAction::ContextMenu)
    }

    /// Glyph for opening Addons sidebar.
    #[must_use]
    pub fn open_addons(&self) -> &'static str {
        self.action_label(BindableAction::OpenAddons)
    }

    /// Glyph for opening Settings sidebar.
    #[must_use]
    pub fn open_settings(&self) -> &'static str {
        self.action_label(BindableAction::OpenSettings)
    }

    /// Glyph for OSK Backspace.
    #[must_use]
    pub fn osk_backspace(&self) -> &'static str {
        self.action_label(BindableAction::OskBackspace)
    }

    /// Glyph for OSK Space.
    #[must_use]
    pub fn osk_space(&self) -> &'static str {
        self.action_label(BindableAction::OskSpace)
    }

    /// Glyph for OSK Next Layer.
    #[must_use]
    pub fn osk_next_layer(&self) -> &'static str {
        self.action_label(BindableAction::OskNextLayer)
    }

    /// Glyph for OSK Submit.
    #[must_use]
    pub fn osk_submit(&self) -> &'static str {
        self.action_label(BindableAction::OskSubmit)
    }

    /// Glyph for OSK one-shot Shift / Caps Lock (`[L2]` / `[LT]` / `[Shift]`).
    #[must_use]
    pub const fn osk_shift(&self) -> &'static str {
        if self.is_keyboard() {
            "[Shift]"
        } else {
            self.button_label(ControllerButton::LeftTrigger)
        }
    }

    /// Glyph for OSK masked password reveal toggle (`[R3]` / `[F1]`).
    #[must_use]
    pub const fn osk_reveal(&self) -> &'static str {
        if self.is_keyboard() {
            "[F1]"
        } else {
            self.button_label(ControllerButton::RightThumb)
        }
    }

    /// Glyph for the Start / Options / Menu button.
    #[must_use]
    pub const fn menu(&self) -> &'static str {
        if self.is_keyboard() {
            "[Esc]"
        } else {
            self.button_label(ControllerButton::Start)
        }
    }
}

/// Identifies the gamepad that generated a [`GamepadEvent`], used to enforce per-controller
/// UI navigation permissions (`Off` / `For This Session` / `Always`) and dynamic button glyphs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamepadInputSource {
    /// Connected controller metadata (name, model, VID/PID, resolved profile key / MAC).
    pub info: ActiveGamepadInfo,
    /// `true` when this gamepad is the first-connected active `gilrs` gamepad.
    pub is_primary: bool,
}

/// Events emitted from the background gamepad listener thread.
#[derive(Debug, Clone, PartialEq)]
pub enum GamepadEvent {
    /// A translated directional navigation action.
    Action {
        /// Navigation action.
        action: NavAction,
        /// Source controller that generated this action.
        source: GamepadInputSource,
    },
    /// A raw controller button press (mapped or captured by `AppState`).
    ButtonPressed {
        /// Pressed button.
        button: ControllerButton,
        /// Source controller that generated this press.
        source: GamepadInputSource,
    },
    /// A raw controller button release (used for multi-button combo modifiers).
    ButtonReleased {
        /// Released button.
        button: ControllerButton,
        /// Source controller that generated this release.
        source: GamepadInputSource,
    },
    /// Right analog stick vertical scroll deflection in `-1.0..=1.0` (`+1.0` = up, `0.0` = centered).
    RightStickScroll {
        /// Vertical scroll deflection.
        value: f32,
        /// Source controller (`None` when synthetically reset to `0.0` on suspend/disconnect).
        source: Option<GamepadInputSource>,
    },
    /// `DualSense` / `DualShock` touchpad click event received from the gamepad interface.
    TrackpadClick {
        /// Source controller that clicked its touchpad.
        source: GamepadInputSource,
    },
    /// Live input state emitted while the interactive Controller Tester is open.
    LiveState(ControllerLiveState),
    /// Updated count of currently connected gamepads.
    ConnectedCount(usize),
    /// Normalized profile keys of all currently connected `gilrs` gamepads (used to prune
    /// temporary `For This Session` UI control permissions upon disconnect).
    ConnectedKeys(Vec<String>),
    /// Primary/fallback active gamepad metadata changed (e.g. initial connect or disconnect).
    ActiveController(Option<ActiveGamepadInfo>),
}

/// Formats a [`HotkeyBinding`] into a concise console-readable string using `glyphs`.
#[must_use]
pub fn format_hotkey_binding(glyphs: ButtonGlyphs<'_>, binding: HotkeyBinding) -> String {
    match binding {
        HotkeyBinding::Gamepad { button } => glyphs.button_label(button).to_owned(),
        HotkeyBinding::GamepadCombo { modifier, button } => {
            format!(
                "{} + {}",
                glyphs.button_label(modifier),
                glyphs.button_label(button)
            )
        }
        HotkeyBinding::Keyboard { key } => format!("[{}]", key.label()),
    }
}

/// Polls all newly pressed bindable [`KeyboardKey`]s from `egui` this frame.
#[must_use]
pub fn poll_pressed_keyboard_keys(ctx: &egui::Context) -> Vec<KeyboardKey> {
    ctx.input(|input| {
        let mut keys = Vec::new();
        for key in KeyboardKey::EGUI_POLLABLE {
            if let Some(egui_key) = key.to_egui()
                && input.key_pressed(egui_key)
            {
                keys.push(key);
            }
        }
        keys
    })
}

/// Tracks analog stick coordinates with deadzone hysteresis to prevent jitter.
#[derive(Debug, Clone, Copy, Default)]
pub struct StickState {
    x: f32,
    y: f32,
    active: Option<Direction>,
}

impl StickState {
    /// Updates the horizontal axis value (`-1.0..=1.0`) and returns the active direction.
    #[must_use]
    pub fn set_x(&mut self, value: f32) -> Option<Direction> {
        self.x = value;
        self.recompute()
    }

    /// Updates the vertical axis value (`-1.0..=1.0`, positive is up) and returns the active direction.
    #[must_use]
    pub fn set_y(&mut self, value: f32) -> Option<Direction> {
        self.y = value;
        self.recompute()
    }

    /// Updates both axes at once and returns the active direction.
    #[must_use]
    pub fn update_axis(&mut self, x: f32, y: f32) -> Option<Direction> {
        self.x = x;
        self.y = y;
        self.recompute()
    }

    fn recompute(&mut self) -> Option<Direction> {
        let abs_x = self.x.abs();
        let abs_y = self.y.abs();

        // Keep the current direction until the stick returns inside the release threshold.
        if let Some(current) = self.active {
            let still_held = match current {
                Direction::Left => self.x <= -STICK_RELEASE_THRESHOLD,
                Direction::Right => self.x >= STICK_RELEASE_THRESHOLD,
                Direction::Up => self.y >= STICK_RELEASE_THRESHOLD,
                Direction::Down => self.y <= -STICK_RELEASE_THRESHOLD,
            };
            if still_held {
                return Some(current);
            }
            self.active = None;
        }

        if abs_x < STICK_ENGAGE_THRESHOLD && abs_y < STICK_ENGAGE_THRESHOLD {
            return None;
        }

        let dir = if abs_x >= abs_y {
            if self.x > 0.0 {
                Direction::Right
            } else {
                Direction::Left
            }
        } else if self.y > 0.0 {
            Direction::Up
        } else {
            Direction::Down
        };

        self.active = Some(dir);
        Some(dir)
    }
}

/// Debounces analog and digital `L2`/`LT` and `R2`/`RT` trigger inputs with hysteresis so a
/// single squeeze emits exactly one [`ControllerButton`] press.
#[derive(Debug, Clone, Copy, Default)]
pub struct TriggerDebounce {
    left_pressed: bool,
    right_pressed: bool,
}

impl TriggerDebounce {
    /// Updates an analog trigger (`0.0..=1.0`) and returns `Some(button)` on a fresh press crossing
    /// [`TRIGGER_ENGAGE_THRESHOLD`].
    pub fn update_analog(&mut self, is_right: bool, value: f32) -> Option<ControllerButton> {
        let clamped = value.clamp(0.0, 1.0);
        let slot = if is_right {
            &mut self.right_pressed
        } else {
            &mut self.left_pressed
        };

        if !*slot && clamped >= TRIGGER_ENGAGE_THRESHOLD {
            *slot = true;
            Some(if is_right {
                ControllerButton::RightTrigger
            } else {
                ControllerButton::LeftTrigger
            })
        } else {
            if *slot && clamped <= TRIGGER_RELEASE_THRESHOLD {
                *slot = false;
            }
            None
        }
    }

    /// Updates a digital trigger press/release, deduplicating against analog state.
    pub fn update_digital(&mut self, is_right: bool, pressed: bool) -> Option<ControllerButton> {
        let slot = if is_right {
            &mut self.right_pressed
        } else {
            &mut self.left_pressed
        };
        if pressed {
            if !*slot {
                *slot = true;
                return Some(if is_right {
                    ControllerButton::RightTrigger
                } else {
                    ControllerButton::LeftTrigger
                });
            }
        } else {
            *slot = false;
        }
        None
    }

    /// Clears both trigger states (e.g. on stream suspension or controller disconnect).
    pub const fn reset(&mut self) {
        self.left_pressed = false;
        self.right_pressed = false;
    }
}

/// Deterministic key-repeat state machine for held D-pad or analog stick directions.
#[derive(Debug, Clone, Copy)]
pub struct DirectionalRepeater {
    held: Option<Direction>,
    initial_delay: Duration,
    repeat_interval: Duration,
    next_repeat_at: Option<Instant>,
}

impl Default for DirectionalRepeater {
    fn default() -> Self {
        Self::new(DEFAULT_REPEAT_DELAY, DEFAULT_REPEAT_INTERVAL)
    }
}

impl DirectionalRepeater {
    /// Creates a new repeater with custom initial delay and repeat interval.
    #[must_use]
    pub const fn new(initial_delay: Duration, repeat_interval: Duration) -> Self {
        Self {
            held: None,
            initial_delay,
            repeat_interval,
            next_repeat_at: None,
        }
    }

    /// Updates the currently held direction.
    ///
    /// Returns `Some(NavAction)` immediately when a new direction is pressed,
    /// or `None` when the direction is unchanged or released.
    pub fn set_direction(&mut self, dir: Option<Direction>, now: Instant) -> Option<NavAction> {
        if dir == self.held {
            return None;
        }

        self.held = dir;
        if let Some(new_dir) = dir {
            self.next_repeat_at = Some(now + self.initial_delay);
            Some(new_dir.into_nav_action())
        } else {
            self.next_repeat_at = None;
            None
        }
    }

    /// Emits a repeated [`NavAction`] if the held direction's repeat timer has elapsed.
    pub fn poll_repeat(&mut self, now: Instant) -> Option<NavAction> {
        let dir = self.held?;
        let deadline = self.next_repeat_at?;
        if now >= deadline {
            self.next_repeat_at = Some(now + self.repeat_interval);
            Some(dir.into_nav_action())
        } else {
            None
        }
    }

    /// Returns how long until the next repeat event should fire, if any direction is held.
    #[must_use]
    pub fn time_until_next_repeat(&self, now: Instant) -> Option<Duration> {
        let deadline = self.next_repeat_at?;
        Some(deadline.saturating_duration_since(now))
    }
}

/// Reads fallback keyboard navigation actions from the `egui` context.
///
/// When `at_library_root` is `true`, pressing `Esc` opens Settings (`NavAction::Menu`);
/// everywhere else (overlays, modals, OSK, sub-pages), `Esc` steps back or cancels (`NavAction::Back`).
#[must_use]
pub fn poll_keyboard_actions(
    ctx: &egui::Context,
    osk_open: bool,
    at_library_root: bool,
) -> Vec<NavAction> {
    ctx.input(|input| {
        let mut actions = Vec::new();

        if input.key_pressed(egui::Key::ArrowUp) || (!osk_open && input.key_pressed(egui::Key::W)) {
            actions.push(NavAction::Up);
        }
        if input.key_pressed(egui::Key::ArrowDown) || (!osk_open && input.key_pressed(egui::Key::S))
        {
            actions.push(NavAction::Down);
        }
        if input.key_pressed(egui::Key::ArrowLeft) || (!osk_open && input.key_pressed(egui::Key::A))
        {
            actions.push(NavAction::Left);
        }
        if input.key_pressed(egui::Key::ArrowRight)
            || (!osk_open && input.key_pressed(egui::Key::D))
        {
            actions.push(NavAction::Right);
        }
        if input.key_pressed(egui::Key::Enter) {
            if osk_open {
                actions.push(NavAction::OskSubmit);
            } else {
                actions.push(NavAction::Confirm);
            }
        }
        if input.key_pressed(egui::Key::Escape) {
            if at_library_root && !osk_open {
                actions.push(NavAction::Menu);
            } else {
                actions.push(NavAction::Back);
            }
        }
        if osk_open && input.key_pressed(egui::Key::Tab) {
            actions.push(NavAction::LeftShoulder);
        }
        if !osk_open {
            if input.key_pressed(egui::Key::F1) || input.key_pressed(egui::Key::O) {
                actions.push(NavAction::Menu);
            }
            if input.key_pressed(egui::Key::F2) {
                actions.push(NavAction::ToggleAddons);
            }
            if input.key_pressed(egui::Key::OpenBracket) || input.key_pressed(egui::Key::PageUp) {
                actions.push(NavAction::LeftShoulder);
            }
            if input.key_pressed(egui::Key::CloseBracket) || input.key_pressed(egui::Key::PageDown)
            {
                actions.push(NavAction::RightShoulder);
            }
            if input.key_pressed(egui::Key::X) {
                actions.push(NavAction::Backspace);
            }
        }
        if input.key_pressed(egui::Key::Backspace) {
            if osk_open {
                actions.push(NavAction::Backspace);
            } else {
                actions.push(NavAction::Back);
            }
        }

        actions
    })
}

/// Reads printable text characters typed on a physical keyboard while the OSK is open.
#[must_use]
pub fn poll_keyboard_text(ctx: &egui::Context) -> Vec<char> {
    ctx.input(|input| {
        if input.modifiers.ctrl || input.modifiers.alt || input.modifiers.command {
            return Vec::new();
        }
        let mut chars = Vec::new();
        for event in &input.events {
            if let egui::Event::Text(text) = event {
                chars.extend(text.chars().filter(|ch| !ch.is_control()));
            }
        }
        chars
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    mod stick_state {
        use super::*;

        #[test]
        fn ignores_deflection_below_engage_threshold() {
            let mut stick = StickState::default();
            assert_eq!(stick.update_axis(0.4, 0.2), None);
        }

        #[test]
        fn engages_right_when_x_exceeds_threshold() {
            let mut stick = StickState::default();
            assert_eq!(stick.update_axis(0.7, 0.1), Some(Direction::Right));
        }

        #[test]
        fn engages_up_when_positive_y_exceeds_threshold() {
            let mut stick = StickState::default();
            assert_eq!(stick.update_axis(0.0, 0.8), Some(Direction::Up));
        }

        #[test]
        fn holds_direction_within_hysteresis_band() {
            let mut stick = StickState::default();
            assert_eq!(stick.update_axis(0.7, 0.0), Some(Direction::Right));
            assert_eq!(stick.update_axis(0.4, 0.0), Some(Direction::Right));
        }

        #[test]
        fn releases_direction_below_release_threshold() {
            let mut stick = StickState::default();
            assert_eq!(stick.update_axis(0.7, 0.0), Some(Direction::Right));
            assert_eq!(stick.update_axis(0.2, 0.0), None);
        }
    }

    mod trigger_debounce {
        use super::*;

        #[test]
        fn fires_once_past_engage_threshold_and_resets_below_release() {
            let mut debounce = TriggerDebounce::default();
            assert_eq!(debounce.update_analog(true, 0.2), None);
            assert_eq!(debounce.update_analog(true, 0.49), None);
            assert_eq!(
                debounce.update_analog(true, 0.5),
                Some(ControllerButton::RightTrigger)
            );
            // Continued squeeze or jitter above release threshold does not re-fire.
            assert_eq!(debounce.update_analog(true, 0.9), None);
            assert_eq!(debounce.update_analog(true, 0.35), None);
            // Releasing below 0.3 arms the next squeeze.
            assert_eq!(debounce.update_analog(true, 0.2), None);
            assert_eq!(
                debounce.update_analog(true, 0.6),
                Some(ControllerButton::RightTrigger)
            );
        }
    }

    mod directional_repeater {
        use super::*;

        #[test]
        fn emits_immediately_on_initial_press() {
            let mut repeater = DirectionalRepeater::default();
            let t0 = Instant::now();
            assert_eq!(
                repeater.set_direction(Some(Direction::Down), t0),
                Some(NavAction::Down)
            );
        }

        #[test]
        fn does_not_repeat_before_initial_delay() {
            let mut repeater = DirectionalRepeater::default();
            let t0 = Instant::now();
            let _ = repeater.set_direction(Some(Direction::Down), t0);
            assert_eq!(repeater.poll_repeat(t0 + Duration::from_millis(200)), None);
        }

        #[test]
        fn repeats_after_initial_delay_and_interval() {
            let mut repeater = DirectionalRepeater::default();
            let t0 = Instant::now();
            let _ = repeater.set_direction(Some(Direction::Left), t0);

            let t1 = t0 + DEFAULT_REPEAT_DELAY;
            assert_eq!(repeater.poll_repeat(t1), Some(NavAction::Left));

            let t2 = t1 + DEFAULT_REPEAT_INTERVAL;
            assert_eq!(repeater.poll_repeat(t2), Some(NavAction::Left));
        }

        #[test]
        fn release_cancels_pending_repeats() {
            let mut repeater = DirectionalRepeater::default();
            let t0 = Instant::now();
            let _ = repeater.set_direction(Some(Direction::Up), t0);
            assert_eq!(repeater.set_direction(None, t0), None);
            assert_eq!(
                repeater.poll_repeat(t0 + DEFAULT_REPEAT_DELAY + Duration::from_secs(1)),
                None
            );
        }
    }

    mod controller_detection {
        use super::*;

        #[test]
        fn detects_playstation_by_sony_vendor_id() {
            assert_eq!(
                detect_controller_type(Some(SONY_VENDOR_ID), "Generic Pad", "HID"),
                DetectedControllerType::PlayStation
            );
        }

        #[test]
        fn detects_playstation_by_controller_name() {
            assert_eq!(
                detect_controller_type(None, "DualSense Wireless Controller", ""),
                DetectedControllerType::PlayStation
            );
            assert_eq!(
                detect_controller_type(None, "PS4 Controller", ""),
                DetectedControllerType::PlayStation
            );
        }

        #[test]
        fn defaults_to_xbox_for_microsoft_and_unknown_controllers() {
            assert_eq!(
                detect_controller_type(Some(0x045E), "Xbox Wireless Controller", ""),
                DetectedControllerType::Xbox
            );
            assert_eq!(
                detect_controller_type(None, "8BitDo Pro 2", ""),
                DetectedControllerType::Xbox
            );
        }

        #[test]
        fn button_glyphs_reflect_style_swap_and_custom_bindings() {
            let mut cfg = ControllerConfig {
                glyph_style: GlyphStyle::Auto,
                swap_confirm_cancel: true,
                ..ControllerConfig::default()
            };
            cfg.bindings
                .set(BindableAction::OpenSettings, ControllerButton::RightTrigger);

            let ps = ButtonGlyphs::resolve(&cfg, DetectedControllerType::PlayStation);
            assert_eq!(ps.confirm(), "[○]");
            assert_eq!(ps.back(), "[×]");
            assert_eq!(ps.open_settings(), "[Options]");
            assert_eq!(ps.open_addons(), "[Share]");

            cfg.glyph_style = GlyphStyle::Xbox;
            let xbox = ButtonGlyphs::resolve(&cfg, DetectedControllerType::PlayStation);
            assert_eq!(xbox.confirm(), "[B]");
            assert_eq!(xbox.back(), "[A]");
            assert_eq!(xbox.open_settings(), "[Menu]");
            assert_eq!(xbox.open_addons(), "[View]");

            cfg.glyph_style = GlyphStyle::Keyboard;
            let kb = ButtonGlyphs::resolve(&cfg, DetectedControllerType::PlayStation);
            assert_eq!(kb.open_settings(), "[Esc]");
            assert_eq!(kb.open_addons(), "[F2]");
        }
    }
}
