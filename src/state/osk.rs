//! Controller-driven On-Screen Keyboard (OSK) state machine.

use std::borrow::Cow;

use crate::input::NavAction;

/// Default maximum character length accepted by the OSK buffer.
pub const DEFAULT_OSK_MAX_LEN: usize = 128;

/// Active character layer displayed on the On-Screen Keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OskLayer {
    /// Lowercase letters and digits.
    Lower,
    /// Uppercase letters and digits.
    Upper,
    /// Punctuation and URL/password symbols.
    Symbols,
}

impl OskLayer {
    /// Cycles to the next keyboard layer (`Lower -> Upper -> Symbols -> Lower`).
    #[must_use]
    pub const fn cycle(self) -> Self {
        match self {
            Self::Lower => Self::Upper,
            Self::Upper => Self::Symbols,
            Self::Symbols => Self::Lower,
        }
    }

    /// Toggles between [`Self::Lower`] and [`Self::Upper`], leaving [`Self::Symbols`] as [`Self::Upper`].
    #[must_use]
    pub const fn toggle_shift(self) -> Self {
        match self {
            Self::Upper => Self::Lower,
            Self::Lower | Self::Symbols => Self::Upper,
        }
    }

    /// Toggles between [`Self::Symbols`] and [`Self::Lower`].
    #[must_use]
    pub const fn toggle_symbols(self) -> Self {
        match self {
            Self::Symbols => Self::Lower,
            Self::Lower | Self::Upper => Self::Symbols,
        }
    }

    /// Short human-readable badge label for the active layer.
    #[must_use]
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Lower => "abc",
            Self::Upper => "ABC",
            Self::Symbols => "#+=",
        }
    }
}

/// Controls whether typed characters are rendered plainly or masked (e.g. Wi-Fi passwords).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputVisibility {
    /// Show typed characters directly.
    Plain,
    /// Replace each character with a bullet mask.
    Masked,
}

/// Identifies which application input field launched the OSK.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OskTarget {
    /// Settings demo input field for testing the OSK in Phase 1.
    DemoInput,
    /// GitHub repository URL field in the Addons sidebar.
    AddonRepoUrl,
    /// Configurable path/binary name for the `moonlight` CLI executable.
    MoonlightBinary,
    /// Custom `WxH` stream resolution for Moonlight.
    CustomResolution,
    /// IP address or hostname for a newly added Moonlight host.
    NewHostAddress,
    /// Display name for an existing host at the given index.
    HostName(usize),
    /// IP address or hostname for an existing host at the given index.
    HostAddress(usize),
    /// Wake-on-LAN MAC address for an existing host at the given index.
    HostMac(usize),
    /// Remote shutdown command (e.g. SSH) for an existing host at the given index.
    HostShutdownCommand(usize),
    /// Masked Wi-Fi password input for connecting to a secured network.
    WifiPassword,
    /// Custom friendly display name for a controller profile.
    ControllerName,
}

/// A single key on the On-Screen Keyboard grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OskKey {
    /// Inserts the specified character at the cursor.
    Char(char),
    /// Inserts a multi-character convenience token (e.g. `".com"`, `"192.168."`) at the cursor.
    Token(&'static str),
    /// Moves the text cursor one character left.
    CursorLeft,
    /// Moves the text cursor one character right.
    CursorRight,
    /// Toggles one-shot uppercase, Caps Lock, and lowercase.
    Shift,
    /// Toggles the symbols layer.
    Symbols,
    /// Inserts a space character.
    Space,
    /// Deletes the character before the cursor.
    Backspace,
    /// Clears the entire text buffer (or restores the last cleared buffer when empty).
    Clear,
    /// Cancels editing and closes the OSK.
    Cancel,
    /// Submits the current text buffer and closes the OSK.
    Done,
}

impl OskKey {
    /// Returns the display label for this key.
    #[must_use]
    pub fn label(self) -> Cow<'static, str> {
        match self {
            Self::Char(ch) => Cow::Owned(ch.to_string()),
            Self::Token(token) => Cow::Borrowed(token),
            Self::CursorLeft => Cow::Borrowed("◀"),
            Self::CursorRight => Cow::Borrowed("▶"),
            Self::Shift => Cow::Borrowed("SHIFT"),
            Self::Symbols => Cow::Borrowed("#+="),
            Self::Space => Cow::Borrowed("SPACE"),
            Self::Backspace => Cow::Borrowed("BKSP"),
            Self::Clear => Cow::Borrowed("CLEAR"),
            Self::Cancel => Cow::Borrowed("CANCEL"),
            Self::Done => Cow::Borrowed("DONE"),
        }
    }

    /// Writes the display label into a 4-byte stack buffer (zero heap allocations).
    #[must_use]
    pub fn label_into(self, buf: &mut [u8; 4]) -> &str {
        match self {
            Self::Char(ch) => ch.encode_utf8(buf),
            Self::Token(token) => token,
            Self::CursorLeft => "◀",
            Self::CursorRight => "▶",
            Self::Shift => "SHIFT",
            Self::Symbols => "#+=",
            Self::Space => "SPACE",
            Self::Backspace => "BKSP",
            Self::Clear => "CLEAR",
            Self::Cancel => "CANCEL",
            Self::Done => "DONE",
        }
    }
}

/// Result of handling a [`NavAction`] inside [`OskState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OskOutcome {
    /// Keep the OSK open.
    Continue,
    /// The user confirmed the input text.
    Submitted {
        /// The field that requested text input.
        target: OskTarget,
        /// The submitted string.
        text: String,
    },
    /// The user cancelled without saving changes.
    Cancelled,
}

const ACTION_ROW: &[OskKey] = &[
    OskKey::Shift,
    OskKey::Symbols,
    OskKey::Space,
    OskKey::Backspace,
    OskKey::Clear,
    OskKey::Cancel,
    OskKey::Done,
];

const LOWER_ROWS: [&[OskKey]; 5] = [
    &[
        OskKey::Char('1'),
        OskKey::Char('2'),
        OskKey::Char('3'),
        OskKey::Char('4'),
        OskKey::Char('5'),
        OskKey::Char('6'),
        OskKey::Char('7'),
        OskKey::Char('8'),
        OskKey::Char('9'),
        OskKey::Char('0'),
    ],
    &[
        OskKey::Char('q'),
        OskKey::Char('w'),
        OskKey::Char('e'),
        OskKey::Char('r'),
        OskKey::Char('t'),
        OskKey::Char('y'),
        OskKey::Char('u'),
        OskKey::Char('i'),
        OskKey::Char('o'),
        OskKey::Char('p'),
    ],
    &[
        OskKey::Char('a'),
        OskKey::Char('s'),
        OskKey::Char('d'),
        OskKey::Char('f'),
        OskKey::Char('g'),
        OskKey::Char('h'),
        OskKey::Char('j'),
        OskKey::Char('k'),
        OskKey::Char('l'),
        OskKey::Char('/'),
    ],
    &[
        OskKey::Char('z'),
        OskKey::Char('x'),
        OskKey::Char('c'),
        OskKey::Char('v'),
        OskKey::Char('b'),
        OskKey::Char('n'),
        OskKey::Char('m'),
        OskKey::Char('.'),
        OskKey::Char('-'),
        OskKey::Char('_'),
    ],
    ACTION_ROW,
];

const UPPER_ROWS: [&[OskKey]; 5] = [
    LOWER_ROWS[0],
    &[
        OskKey::Char('Q'),
        OskKey::Char('W'),
        OskKey::Char('E'),
        OskKey::Char('R'),
        OskKey::Char('T'),
        OskKey::Char('Y'),
        OskKey::Char('U'),
        OskKey::Char('I'),
        OskKey::Char('O'),
        OskKey::Char('P'),
    ],
    &[
        OskKey::Char('A'),
        OskKey::Char('S'),
        OskKey::Char('D'),
        OskKey::Char('F'),
        OskKey::Char('G'),
        OskKey::Char('H'),
        OskKey::Char('J'),
        OskKey::Char('K'),
        OskKey::Char('L'),
        OskKey::Char('/'),
    ],
    &[
        OskKey::Char('Z'),
        OskKey::Char('X'),
        OskKey::Char('C'),
        OskKey::Char('V'),
        OskKey::Char('B'),
        OskKey::Char('N'),
        OskKey::Char('M'),
        OskKey::Char('.'),
        OskKey::Char('-'),
        OskKey::Char('_'),
    ],
    ACTION_ROW,
];

const MAC_UPPER_ROWS: [&[OskKey]; 5] = [
    LOWER_ROWS[0],
    UPPER_ROWS[1],
    &[
        OskKey::Char('A'),
        OskKey::Char('S'),
        OskKey::Char('D'),
        OskKey::Char('F'),
        OskKey::Char('G'),
        OskKey::Char('H'),
        OskKey::Char('J'),
        OskKey::Char('K'),
        OskKey::Char('L'),
        OskKey::Char(':'),
    ],
    UPPER_ROWS[3],
    ACTION_ROW,
];

const SYMBOL_ROWS: [&[OskKey]; 5] = [
    &[
        OskKey::Char('!'),
        OskKey::Char('@'),
        OskKey::Char('#'),
        OskKey::Char('$'),
        OskKey::Char('%'),
        OskKey::Char('^'),
        OskKey::Char('&'),
        OskKey::Char('*'),
        OskKey::Char('('),
        OskKey::Char(')'),
    ],
    &[
        OskKey::Char('-'),
        OskKey::Char('_'),
        OskKey::Char('='),
        OskKey::Char('+'),
        OskKey::Char('['),
        OskKey::Char(']'),
        OskKey::Char('{'),
        OskKey::Char('}'),
        OskKey::Char('\\'),
        OskKey::Char('|'),
    ],
    &[
        OskKey::Char(':'),
        OskKey::Char(';'),
        OskKey::Char('\''),
        OskKey::Char('"'),
        OskKey::Char(','),
        OskKey::Char('.'),
        OskKey::Char('<'),
        OskKey::Char('>'),
        OskKey::Char('?'),
        OskKey::Char('/'),
    ],
    &[
        OskKey::Char('~'),
        OskKey::Char('`'),
        OskKey::Token("https://"),
        OskKey::Token("github.com/"),
        OskKey::Token(".com"),
        OskKey::Token("192.168."),
        OskKey::Char(':'),
        OskKey::Char('.'),
        OskKey::CursorLeft,
        OskKey::CursorRight,
    ],
    ACTION_ROW,
];

/// Stateful On-Screen Keyboard model supporting D-pad navigation, one-shot Shift / Caps Lock,
/// cursor editing, masked password reveal, and one-press Clear undo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OskState {
    target: OskTarget,
    title: String,
    buffer: String,
    cursor: usize,
    layer: OskLayer,
    shift_locked: bool,
    visibility: InputVisibility,
    revealed: bool,
    last_cleared: Option<String>,
    row: usize,
    col: usize,
    preferred_x_milli: Option<usize>,
    max_len: usize,
}

impl OskState {
    /// Creates a new [`OskState`] for the given target field and initial text.
    #[must_use]
    pub fn new(
        target: OskTarget,
        title: impl Into<String>,
        initial_text: &str,
        visibility: InputVisibility,
    ) -> Self {
        let mut buffer = String::new();
        for ch in initial_text.chars().take(DEFAULT_OSK_MAX_LEN) {
            buffer.push(ch);
        }
        let cursor = buffer.chars().count();

        let is_mac_target = matches!(target, OskTarget::HostMac(_));
        Self {
            target,
            title: title.into(),
            buffer,
            cursor,
            layer: if is_mac_target {
                OskLayer::Upper
            } else {
                OskLayer::Lower
            },
            shift_locked: is_mac_target,
            visibility,
            revealed: false,
            last_cleared: None,
            row: 1,
            col: 0,
            preferred_x_milli: None,
            max_len: DEFAULT_OSK_MAX_LEN,
        }
    }

    /// Sets the maximum allowed character length for this OSK instance.
    #[must_use]
    pub fn with_max_len(mut self, max_len: usize) -> Self {
        self.max_len = max_len;
        if self.buffer.chars().count() > max_len {
            self.buffer = self.buffer.chars().take(max_len).collect();
            self.cursor = self.cursor.min(max_len);
        }
        self
    }

    /// Returns the target field identifier.
    #[must_use]
    pub const fn target(&self) -> OskTarget {
        self.target
    }

    /// Returns the header title displayed above the OSK.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Returns the raw text buffer.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.buffer
    }

    /// Returns the character length of the current buffer.
    #[must_use]
    pub fn char_len(&self) -> usize {
        self.buffer.chars().count()
    }

    /// Returns the maximum allowed character length.
    #[must_use]
    pub const fn max_len(&self) -> usize {
        self.max_len
    }

    /// Returns the current cursor character index (`0..=char_len()`).
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Returns whether this OSK input is configured as a masked password field.
    #[must_use]
    pub const fn is_masked(&self) -> bool {
        matches!(self.visibility, InputVisibility::Masked)
    }

    /// Returns whether a masked password field is currently revealed in plain text.
    #[must_use]
    pub const fn is_revealed(&self) -> bool {
        self.revealed
    }

    /// Toggles plain-text visibility for masked password inputs.
    pub const fn toggle_reveal(&mut self) {
        if self.is_masked() {
            self.revealed = !self.revealed;
        }
    }

    /// Returns whether Caps Lock (persistent uppercase) is active.
    #[must_use]
    pub const fn is_shift_locked(&self) -> bool {
        matches!(self.layer, OskLayer::Upper) && self.shift_locked
    }

    /// Returns whether pressing `Clear` right now will restore the previously cleared buffer.
    #[must_use]
    pub fn can_undo_clear(&self) -> bool {
        self.buffer.is_empty() && self.last_cleared.is_some()
    }

    /// Returns a human-readable badge label reflecting one-shot Shift vs Caps Lock.
    #[must_use]
    pub const fn active_layer_badge(&self) -> &'static str {
        match self.layer {
            OskLayer::Lower => "abc",
            OskLayer::Upper if self.shift_locked => "CAPS",
            OskLayer::Upper => "ABC (1×)",
            OskLayer::Symbols => "#+=",
        }
    }

    /// Returns the display text, masking characters when [`InputVisibility::Masked`] is active
    /// and not revealed.
    #[must_use]
    pub fn display_text(&self) -> Cow<'_, str> {
        match self.visibility {
            InputVisibility::Plain => Cow::Borrowed(&self.buffer),
            InputVisibility::Masked if self.revealed => Cow::Borrowed(&self.buffer),
            InputVisibility::Masked => {
                let masked: String =
                    std::iter::repeat_n('*', self.buffer.chars().count()).collect();
                Cow::Owned(masked)
            }
        }
    }

    /// Formats the display text with a `|` cursor marker into `out` without allocating a new
    /// `String` each frame.
    pub fn write_preview_with_cursor(&self, out: &mut String) {
        out.clear();
        let show_plain = !self.is_masked() || self.revealed;
        let mut idx = 0;
        for ch in self.buffer.chars() {
            if idx == self.cursor {
                out.push('|');
            }
            out.push(if show_plain { ch } else { '*' });
            idx += 1;
        }
        if self.cursor >= idx {
            out.push('|');
        }
    }

    /// Returns the active [`OskLayer`].
    #[must_use]
    pub const fn layer(&self) -> OskLayer {
        self.layer
    }

    /// Returns the currently focused `(row, col)` key coordinates.
    #[must_use]
    pub const fn focused_coords(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    /// Returns the 5 key rows for the currently active layer.
    #[must_use]
    pub const fn rows(&self) -> [&'static [OskKey]; 5] {
        match self.layer {
            OskLayer::Lower => LOWER_ROWS,
            OskLayer::Upper if matches!(self.target, OskTarget::HostMac(_)) => MAC_UPPER_ROWS,
            OskLayer::Upper => UPPER_ROWS,
            OskLayer::Symbols => SYMBOL_ROWS,
        }
    }

    /// Returns the currently focused [`OskKey`].
    #[must_use]
    pub fn focused_key(&self) -> OskKey {
        let rows = self.rows();
        let row = rows[self.row];
        let col = self.col.min(row.len().saturating_sub(1));
        row[col]
    }

    /// Inserts a character at the current cursor position if below `max_len`.
    pub fn push_char(&mut self, ch: char) {
        if self.buffer.chars().count() < self.max_len {
            let byte_pos = self.byte_index_for_char(self.cursor);
            self.buffer.insert(byte_pos, ch);
            self.cursor += 1;
            self.last_cleared = None;
        }
    }

    /// Inserts a string token at the current cursor position, respecting `max_len`.
    pub fn push_str(&mut self, token: &str) {
        for ch in token.chars() {
            if self.buffer.chars().count() >= self.max_len {
                break;
            }
            let byte_pos = self.byte_index_for_char(self.cursor);
            self.buffer.insert(byte_pos, ch);
            self.cursor += 1;
            self.last_cleared = None;
        }
    }

    /// Moves the editing cursor one character left.
    pub const fn move_cursor_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    /// Moves the editing cursor one character right.
    pub fn move_cursor_right(&mut self) {
        let len = self.buffer.chars().count();
        if self.cursor < len {
            self.cursor += 1;
        }
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let target_char = self.cursor - 1;
        if let Some((byte_idx, _)) = self.buffer.char_indices().nth(target_char) {
            self.buffer.remove(byte_idx);
            self.cursor = target_char;
            self.last_cleared = None;
        }
    }

    fn byte_index_for_char(&self, char_idx: usize) -> usize {
        self.buffer
            .char_indices()
            .nth(char_idx)
            .map_or(self.buffer.len(), |(byte_idx, _)| byte_idx)
    }

    fn step_shift(&mut self) {
        match self.layer {
            OskLayer::Lower | OskLayer::Symbols => {
                self.layer = OskLayer::Upper;
                self.shift_locked = false;
            }
            OskLayer::Upper if !self.shift_locked => {
                self.shift_locked = true;
            }
            OskLayer::Upper => {
                self.layer = OskLayer::Lower;
                self.shift_locked = false;
            }
        }
        self.clamp_col();
    }

    /// Handles a controller or keyboard [`NavAction`].
    pub fn handle_action(&mut self, action: NavAction) -> OskOutcome {
        let rows = self.rows();
        match action {
            NavAction::Up => {
                let prev_len = rows[self.row].len();
                let anchor = self
                    .preferred_x_milli
                    .unwrap_or_else(|| ((self.col * 2 + 1) * 500) / prev_len.max(1));
                self.preferred_x_milli = Some(anchor);
                self.row = if self.row == 0 {
                    rows.len() - 1
                } else {
                    self.row - 1
                };
                self.map_col_from_anchor(anchor);
                OskOutcome::Continue
            }
            NavAction::Down => {
                let prev_len = rows[self.row].len();
                let anchor = self
                    .preferred_x_milli
                    .unwrap_or_else(|| ((self.col * 2 + 1) * 500) / prev_len.max(1));
                self.preferred_x_milli = Some(anchor);
                self.row = (self.row + 1) % rows.len();
                self.map_col_from_anchor(anchor);
                OskOutcome::Continue
            }
            NavAction::Left => {
                let row_len = rows[self.row].len();
                self.col = if self.col == 0 {
                    row_len - 1
                } else {
                    self.col - 1
                };
                self.preferred_x_milli = None;
                OskOutcome::Continue
            }
            NavAction::Right => {
                let row_len = rows[self.row].len();
                self.col = (self.col + 1) % row_len;
                self.preferred_x_milli = None;
                OskOutcome::Continue
            }
            NavAction::Confirm => self.activate_key(self.focused_key()),
            NavAction::Backspace => {
                self.backspace();
                OskOutcome::Continue
            }
            NavAction::Space => {
                self.push_char(' ');
                OskOutcome::Continue
            }
            NavAction::Shift => {
                self.step_shift();
                OskOutcome::Continue
            }
            NavAction::LeftShoulder => {
                self.layer = self.layer.cycle();
                self.shift_locked = false;
                self.clamp_col();
                OskOutcome::Continue
            }
            NavAction::RightShoulder | NavAction::OskSubmit => OskOutcome::Submitted {
                target: self.target,
                text: self.buffer.clone(),
            },
            NavAction::OskCursorLeft => {
                self.move_cursor_left();
                OskOutcome::Continue
            }
            NavAction::OskCursorRight => {
                self.move_cursor_right();
                OskOutcome::Continue
            }
            NavAction::Back => OskOutcome::Cancelled,
            NavAction::Menu | NavAction::ToggleAddons => OskOutcome::Continue,
        }
    }

    /// Activates a specific [`OskKey`] (used by both controller Confirm and mouse clicks).
    pub fn activate_key(&mut self, key: OskKey) -> OskOutcome {
        match key {
            OskKey::Char(ch) => {
                self.push_char(ch);
                if self.layer == OskLayer::Upper && !self.shift_locked {
                    self.layer = OskLayer::Lower;
                }
                OskOutcome::Continue
            }
            OskKey::Token(token) => {
                self.push_str(token);
                OskOutcome::Continue
            }
            OskKey::CursorLeft => {
                self.move_cursor_left();
                OskOutcome::Continue
            }
            OskKey::CursorRight => {
                self.move_cursor_right();
                OskOutcome::Continue
            }
            OskKey::Shift => {
                self.step_shift();
                OskOutcome::Continue
            }
            OskKey::Symbols => {
                self.layer = self.layer.toggle_symbols();
                self.shift_locked = false;
                self.clamp_col();
                OskOutcome::Continue
            }
            OskKey::Space => {
                self.push_char(' ');
                OskOutcome::Continue
            }
            OskKey::Backspace => {
                self.backspace();
                OskOutcome::Continue
            }
            OskKey::Clear => {
                if self.buffer.is_empty() {
                    if let Some(restored) = self.last_cleared.take() {
                        self.cursor = restored.chars().count();
                        self.buffer = restored;
                    }
                } else {
                    self.last_cleared = Some(std::mem::take(&mut self.buffer));
                    self.cursor = 0;
                }
                OskOutcome::Continue
            }
            OskKey::Cancel => OskOutcome::Cancelled,
            OskKey::Done => OskOutcome::Submitted {
                target: self.target,
                text: self.buffer.clone(),
            },
        }
    }

    fn map_col_from_anchor(&mut self, anchor_milli: usize) {
        let row_len = self.rows()[self.row].len();
        if row_len == 0 {
            self.col = 0;
            return;
        }
        self.col = ((anchor_milli * row_len) / 1000).min(row_len - 1);
    }

    fn clamp_col(&mut self) {
        let row_len = self.rows()[self.row].len();
        if self.col >= row_len {
            self.col = row_len.saturating_sub(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_demo_osk(initial: &str) -> OskState {
        OskState::new(
            OskTarget::DemoInput,
            "Test Input",
            initial,
            InputVisibility::Plain,
        )
    }

    #[test]
    fn confirm_inserts_focused_character() {
        let mut osk = new_demo_osk("");
        // Starts at row 1, col 0 -> 'q'
        let outcome = osk.handle_action(NavAction::Confirm);
        assert_eq!(outcome, OskOutcome::Continue);
        assert_eq!(osk.text(), "q");
    }

    #[test]
    fn left_wraps_to_end_of_row() {
        let mut osk = new_demo_osk("");
        let _ = osk.handle_action(NavAction::Left);
        assert_eq!(osk.focused_coords(), (1, 9));
        assert_eq!(osk.focused_key(), OskKey::Char('p'));
    }

    #[test]
    fn moving_to_shorter_action_row_clamps_column() {
        let mut osk = new_demo_osk("");
        let _ = osk.handle_action(NavAction::Left); // col 9 on row 1
        let _ = osk.handle_action(NavAction::Up); // row 0, col 9
        let _ = osk.handle_action(NavAction::Up); // wraps to row 4 (len 7) -> col 6
        assert_eq!(osk.focused_coords(), (4, 6));
        assert_eq!(osk.focused_key(), OskKey::Done);
    }

    #[test]
    fn shift_toggles_between_lower_and_upper() {
        let mut osk = new_demo_osk("");
        let _ = osk.handle_action(NavAction::Shift);
        assert_eq!(osk.layer(), OskLayer::Upper);
        let _ = osk.handle_action(NavAction::Confirm);
        assert_eq!(osk.text(), "Q");
    }

    #[test]
    fn left_shoulder_cycles_to_symbols_layer() {
        let mut osk = new_demo_osk("");
        let _ = osk.handle_action(NavAction::LeftShoulder); // Upper
        let _ = osk.handle_action(NavAction::LeftShoulder); // Symbols
        assert_eq!(osk.layer(), OskLayer::Symbols);
    }

    #[test]
    fn backspace_removes_last_character() {
        let mut osk = new_demo_osk("abc");
        let _ = osk.handle_action(NavAction::Backspace);
        assert_eq!(osk.text(), "ab");
    }

    #[test]
    fn clear_key_empties_buffer() {
        let mut osk = new_demo_osk("hello");
        let outcome = osk.activate_key(OskKey::Clear);
        assert_eq!(outcome, OskOutcome::Continue);
        assert_eq!(osk.text(), "");
    }

    #[test]
    fn back_cancels_osk() {
        let mut osk = new_demo_osk("draft");
        assert_eq!(osk.handle_action(NavAction::Back), OskOutcome::Cancelled);
    }

    #[test]
    fn right_shoulder_submits_text() {
        let mut osk = new_demo_osk("user/repo");
        assert_eq!(
            osk.handle_action(NavAction::RightShoulder),
            OskOutcome::Submitted {
                target: OskTarget::DemoInput,
                text: "user/repo".to_owned(),
            }
        );
    }

    #[test]
    fn masked_visibility_hides_characters() {
        let osk = OskState::new(
            OskTarget::DemoInput,
            "Wi-Fi Password",
            "secret",
            InputVisibility::Masked,
        );
        assert_eq!(osk.display_text(), "******");
    }

    #[test]
    fn push_char_respects_max_len() {
        let mut osk = new_demo_osk("ab").with_max_len(3);
        osk.push_char('c');
        osk.push_char('d');
        assert_eq!(osk.text(), "abc");
    }

    #[test]
    fn key_label_into_formats_chars_and_actions_without_allocation() {
        let mut buf = [0_u8; 4];
        assert_eq!(OskKey::Char('k').label_into(&mut buf), "k");
        assert_eq!(OskKey::Done.label_into(&mut buf), "DONE");
        assert_eq!(OskKey::Token(".com").label_into(&mut buf), ".com");
    }

    #[test]
    fn shift_is_one_shot_and_double_shift_enables_caps_lock() {
        let mut osk = new_demo_osk("");
        let _ = osk.handle_action(NavAction::Shift);
        assert_eq!(osk.layer(), OskLayer::Upper);
        assert!(!osk.is_shift_locked());

        // Typing one char returns automatically to Lower.
        let _ = osk.handle_action(NavAction::Confirm);
        assert_eq!(osk.text(), "Q");
        assert_eq!(osk.layer(), OskLayer::Lower);

        // Double Shift enables Caps Lock.
        let _ = osk.handle_action(NavAction::Shift);
        let _ = osk.handle_action(NavAction::Shift);
        assert!(osk.is_shift_locked());
        let _ = osk.handle_action(NavAction::Confirm);
        assert_eq!(osk.layer(), OskLayer::Upper);
        assert_eq!(osk.text(), "QQ");
    }

    #[test]
    fn clear_supports_one_press_undo() {
        let mut osk = new_demo_osk("secret");
        let _ = osk.activate_key(OskKey::Clear);
        assert_eq!(osk.text(), "");
        assert!(osk.can_undo_clear());

        let _ = osk.activate_key(OskKey::Clear);
        assert_eq!(osk.text(), "secret");
        assert!(!osk.can_undo_clear());
    }

    #[test]
    fn vertical_navigation_preserves_horizontal_column_across_action_row() {
        let mut osk = new_demo_osk("");
        let _ = osk.handle_action(NavAction::Left); // row 1, col 9 ('p')
        let _ = osk.handle_action(NavAction::Up); // row 0, col 9 ('0')
        let _ = osk.handle_action(NavAction::Up); // row 4, col 6 (DONE)
        assert_eq!(osk.focused_coords(), (4, 6));

        // Moving back down restores col 9 instead of drifting to col 6.
        let _ = osk.handle_action(NavAction::Down);
        assert_eq!(osk.focused_coords(), (0, 9));
    }

    #[test]
    fn cursor_supports_mid_string_insert_and_backspace() {
        let mut osk = new_demo_osk("ac");
        let _ = osk.activate_key(OskKey::CursorLeft);
        osk.push_char('b');
        assert_eq!(osk.text(), "abc");
        let _ = osk.handle_action(NavAction::Backspace);
        assert_eq!(osk.text(), "ac");
    }

    #[test]
    fn masked_password_can_toggle_reveal() {
        let mut osk = OskState::new(
            OskTarget::WifiPassword,
            "Wi-Fi Password",
            "hunter2",
            InputVisibility::Masked,
        );
        assert_eq!(osk.display_text(), "*******");
        osk.toggle_reveal();
        assert_eq!(osk.display_text(), "hunter2");
    }

    #[test]
    fn osk_submit_and_cursor_actions_work_directly() {
        let mut osk = new_demo_osk("ac");
        assert_eq!(
            osk.handle_action(NavAction::OskCursorLeft),
            OskOutcome::Continue
        );
        osk.push_char('b');
        assert_eq!(
            osk.handle_action(NavAction::OskCursorRight),
            OskOutcome::Continue
        );
        osk.push_char('d');
        assert_eq!(
            osk.handle_action(NavAction::OskSubmit),
            OskOutcome::Submitted {
                target: OskTarget::DemoInput,
                text: "abcd".to_owned(),
            }
        );
    }

    #[test]
    fn mac_osk_starts_in_caps_lock_with_colon_on_main_row() {
        let osk = OskState::new(
            OskTarget::HostMac(0),
            "Host MAC Address",
            "",
            InputVisibility::Plain,
        );
        assert_eq!(osk.layer(), OskLayer::Upper);
        assert!(osk.is_shift_locked());
        assert_eq!(osk.rows()[2][9], OskKey::Char(':'));
    }
}
