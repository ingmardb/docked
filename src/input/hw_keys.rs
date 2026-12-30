//! Pure-safe-Rust Linux evdev listener for laptop hardware function keys
//! (`KEY_VOLUMEUP`, `KEY_VOLUMEDOWN`, `KEY_MUTE`, `KEY_BRIGHTNESSUP`, `KEY_BRIGHTNESSDOWN`).
//!
//! Under minimal Wayland kiosk sessions (`cage`) without a desktop daemon, `winit`/`egui` do
//! not receive `XF86Audio*` / `XF86MonBrightness*` key variants. Because the kiosk user belongs
//! to the `input` group, reading matching `/dev/input/event*` devices directly in non-blocking
//! mode enables native laptop volume and brightness keys with zero `unsafe` code.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

use eframe::egui;

use crate::config::KeyboardKey;

/// Linux `EV_KEY` event type constant.
pub const EV_KEY: u16 = 1;

/// Linux key codes we monitor directly from `/dev/input/event*` (media & brightness hardware keys).
pub const MONITORED_EVDEV_CODES: [u16; 5] = [113, 114, 115, 224, 225];

/// Background listener for hardware media/brightness function keys.
pub struct HardwareKeyListener {
    rx: mpsc::Receiver<KeyboardKey>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl HardwareKeyListener {
    /// Spawns the hardware function-key listener thread on Linux (no-op on other platforms).
    #[must_use]
    pub fn spawn(egui_ctx: &egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        let shutdown = Arc::new(AtomicBool::new(false));

        #[cfg(target_os = "linux")]
        let handle = {
            let stop_flag = Arc::clone(&shutdown);
            let ctx = egui_ctx.clone();
            std::thread::Builder::new()
                .name("hw-keys-listener".to_owned())
                .spawn(move || run_linux_evdev_loop(&ctx, &tx, &stop_flag))
                .inspect_err(|err| {
                    tracing::warn!("Failed to spawn hardware key listener thread: {err}");
                })
                .ok()
        };

        #[cfg(not(target_os = "linux"))]
        let handle = {
            let _ = (egui_ctx, &tx);
            None
        };

        Self {
            rx,
            shutdown,
            handle,
        }
    }

    /// Drains any hardware function keys pressed since the previous frame.
    #[must_use]
    pub fn drain_keys(&self) -> mpsc::TryIter<'_, KeyboardKey> {
        self.rx.try_iter()
    }

    /// Signals the background thread to stop and waits for it to exit cleanly.
    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for HardwareKeyListener {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Checks whether a Linux sysfs key-capability hex bitmap (`/sys/class/input/eventN/device/capabilities/key`)
/// advertises support for `key_code`.
#[must_use]
pub fn capabilities_bitmap_has_key(bitmap: &str, key_code: u16, word_bits: usize) -> bool {
    if word_bits == 0 {
        return false;
    }
    let words: Vec<u128> = bitmap
        .split_whitespace()
        .filter_map(|hex| u128::from_str_radix(hex.trim(), 16).ok())
        .collect();
    if words.is_empty() {
        return false;
    }

    // Sysfs prints capability bitmaps most-significant word first.
    let target_bit = usize::from(key_code);
    let word_idx_from_lsb = target_bit / word_bits;
    let bit_in_word = target_bit % word_bits;
    if word_idx_from_lsb >= words.len() || bit_in_word >= 128 {
        return false;
    }
    let rev_idx = words.len() - 1 - word_idx_from_lsb;
    (words[rev_idx] & (1_u128 << bit_in_word)) != 0
}

/// Returns `true` if a sysfs key capability bitmap advertises any monitored volume/brightness key.
#[must_use]
pub fn capabilities_has_media_or_brightness_keys(bitmap: &str, word_bits: usize) -> bool {
    MONITORED_EVDEV_CODES
        .iter()
        .any(|&code| capabilities_bitmap_has_key(bitmap, code, word_bits))
}

/// Decodes a raw Linux `struct input_event` byte slice (24 bytes on 64-bit, 16 bytes on 32-bit)
/// and returns `Some(KeyboardKey)` for monitored hardware media/brightness key press or repeat
/// events (`type == EV_KEY`, `value == 1 || value == 2`).
#[must_use]
pub fn decode_evdev_key_event(bytes: &[u8], is_64bit: bool) -> Option<KeyboardKey> {
    let header_len = if is_64bit { 16 } else { 8 };
    if bytes.len() < header_len + 8 {
        return None;
    }
    let ev_type = u16::from_ne_bytes([bytes[header_len], bytes[header_len + 1]]);
    let ev_code = u16::from_ne_bytes([bytes[header_len + 2], bytes[header_len + 3]]);
    let ev_value = i32::from_ne_bytes([
        bytes[header_len + 4],
        bytes[header_len + 5],
        bytes[header_len + 6],
        bytes[header_len + 7],
    ]);

    if ev_type != EV_KEY || (ev_value != 1 && ev_value != 2) {
        return None;
    }
    if !MONITORED_EVDEV_CODES.contains(&ev_code) {
        return None;
    }
    KeyboardKey::from_linux_evdev(ev_code)
}

#[cfg(target_os = "linux")]
fn run_linux_evdev_loop(
    egui_ctx: &egui::Context,
    tx: &mpsc::Sender<KeyboardKey>,
    shutdown: &AtomicBool,
) {
    use std::fs::{File, OpenOptions};
    use std::io::{ErrorKind, Read};
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::{Duration, Instant};

    const O_NONBLOCK: i32 = 0x800;
    const POLL_SLEEP: Duration = Duration::from_millis(40);
    const RESCAN_INTERVAL: Duration = Duration::from_secs(15);
    const IS_64BIT: bool = cfg!(target_pointer_width = "64");
    const EVENT_SIZE: usize = if IS_64BIT { 24 } else { 16 };
    const WORD_BITS: usize = if IS_64BIT { 64 } else { 32 };

    let open_devices = || -> Vec<File> {
        let mut files = Vec::new();
        let Ok(entries) = std::fs::read_dir("/sys/class/input") else {
            return files;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.starts_with("event") {
                continue;
            }
            let cap_path = entry.path().join("device/capabilities/key");
            let Ok(bitmap) = std::fs::read_to_string(&cap_path) else {
                continue;
            };
            if !capabilities_has_media_or_brightness_keys(&bitmap, WORD_BITS) {
                continue;
            }
            let dev_path = format!("/dev/input/{name_str}");
            if let Ok(file) = OpenOptions::new()
                .read(true)
                .custom_flags(O_NONBLOCK)
                .open(&dev_path)
            {
                tracing::debug!(device = %dev_path, "Monitoring hardware media/brightness keys");
                files.push(file);
            }
        }
        files
    };

    let mut devices = open_devices();
    let mut last_scan = Instant::now();
    let mut buf = [0_u8; 24 * 16];

    while !shutdown.load(Ordering::Acquire) {
        if devices.is_empty() && last_scan.elapsed() >= RESCAN_INTERVAL {
            devices = open_devices();
            last_scan = Instant::now();
        }

        let mut had_disconnected = false;
        for dev in &mut devices {
            loop {
                match dev.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        for chunk in buf[..n].chunks_exact(EVENT_SIZE) {
                            if let Some(key) = decode_evdev_key_event(chunk, IS_64BIT)
                                && tx.send(key).is_ok()
                            {
                                egui_ctx.request_repaint();
                            }
                        }
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => {
                        had_disconnected = true;
                        break;
                    }
                }
            }
        }

        if had_disconnected && last_scan.elapsed() >= Duration::from_secs(2) {
            devices = open_devices();
            last_scan = Instant::now();
        }

        std::thread::sleep(POLL_SLEEP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_bitmap_detects_volume_and_brightness_bits() {
        // 64-bit word_bits: bit 115 (KEY_VOLUMEUP) = word 1, bit 51 -> 1 << 51 = 0x0008000000000000
        let vol_up_bitmap = "8000000000000 0";
        assert!(capabilities_bitmap_has_key(vol_up_bitmap, 115, 64));
        assert!(!capabilities_bitmap_has_key(vol_up_bitmap, 114, 64));
        assert!(capabilities_has_media_or_brightness_keys(vol_up_bitmap, 64));

        // bit 225 (KEY_BRIGHTNESSUP) = word 3, bit 33 -> 1 << 33 = 0x200000000
        let bright_up_bitmap = "200000000 0 0 0";
        assert!(capabilities_bitmap_has_key(bright_up_bitmap, 225, 64));
        assert!(capabilities_has_media_or_brightness_keys(
            bright_up_bitmap,
            64
        ));

        // Unrelated bitmap (only bit 1 = KEY_ESC)
        assert!(!capabilities_has_media_or_brightness_keys("2", 64));
    }

    #[test]
    fn decode_evdev_key_event_parses_64bit_press_and_ignores_release() {
        let mut press = [0_u8; 24];
        press[16..18].copy_from_slice(&EV_KEY.to_ne_bytes());
        press[18..20].copy_from_slice(&115_u16.to_ne_bytes()); // KEY_VOLUMEUP
        press[20..24].copy_from_slice(&1_i32.to_ne_bytes()); // press
        assert_eq!(
            decode_evdev_key_event(&press, true),
            Some(KeyboardKey::VolumeUp)
        );

        let mut repeat = press;
        repeat[18..20].copy_from_slice(&224_u16.to_ne_bytes()); // KEY_BRIGHTNESSDOWN
        repeat[20..24].copy_from_slice(&2_i32.to_ne_bytes()); // repeat
        assert_eq!(
            decode_evdev_key_event(&repeat, true),
            Some(KeyboardKey::BrightnessDown)
        );

        let mut release = press;
        release[20..24].copy_from_slice(&0_i32.to_ne_bytes()); // release
        assert_eq!(decode_evdev_key_event(&release, true), None);
    }

    #[test]
    fn decode_evdev_key_event_parses_32bit_layout() {
        let mut press = [0_u8; 16];
        press[8..10].copy_from_slice(&EV_KEY.to_ne_bytes());
        press[10..12].copy_from_slice(&113_u16.to_ne_bytes()); // KEY_MUTE
        press[12..16].copy_from_slice(&1_i32.to_ne_bytes());
        assert_eq!(
            decode_evdev_key_event(&press, false),
            Some(KeyboardKey::VolumeMute)
        );
    }
}
