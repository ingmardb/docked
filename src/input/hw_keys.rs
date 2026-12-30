//! Pure-safe-Rust Linux `epoll` (`AsyncFd`) evdev listener for laptop hardware function keys
//! (`KEY_VOLUMEUP`, `KEY_VOLUMEDOWN`, `KEY_MUTE`, `KEY_BRIGHTNESSUP`, `KEY_BRIGHTNESSDOWN`).
//!
//! Under minimal Wayland kiosk sessions (`cage`) without a desktop daemon, `winit`/`egui` do
//! not receive `XF86Audio*` / `XF86MonBrightness*` key variants. Because the kiosk user belongs
//! to the `input` group, monitoring matching `/dev/input/event*` devices via Tokio's `AsyncFd`
//! enables native laptop volume and brightness keys with zero `unsafe` code and 0 wakeups/sec
//! when idle or streaming.

use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use eframe::egui;
use tokio::sync::Notify;

use crate::config::KeyboardKey;

/// Linux `EV_KEY` event type constant.
pub const EV_KEY: u16 = 1;

/// Linux key codes we monitor directly from `/dev/input/event*` (media & brightness hardware keys).
pub const MONITORED_EVDEV_CODES: [u16; 5] = [113, 114, 115, 224, 225];

/// Classification of a non-blocking evdev `read()` result used to prevent `epoll` spin loops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvdevReadAction {
    /// Read `n` bytes of raw `input_event` structs.
    Data(usize),
    /// Kernel buffer currently empty (`EAGAIN` / `WouldBlock`); wait for next readiness event.
    WouldBlock,
    /// Device returned EOF (`Ok(0)`) or a fatal error (`ENODEV`, `EIO`, etc.); drop `AsyncFd` immediately.
    Disconnect,
}

/// Classifies a non-blocking evdev `read()` outcome so disconnected devices are immediately
/// removed from `epoll` instead of spinning at 100% CPU.
#[must_use]
pub fn classify_evdev_read_result(res: &std::io::Result<usize>) -> EvdevReadAction {
    match res {
        Ok(0) => EvdevReadAction::Disconnect,
        Ok(n) => EvdevReadAction::Data(*n),
        Err(err) if err.kind() == ErrorKind::WouldBlock => EvdevReadAction::WouldBlock,
        Err(_) => EvdevReadAction::Disconnect,
    }
}

/// Background event-driven listener for hardware media/brightness function keys.
pub struct HardwareKeyListener {
    rx: mpsc::Receiver<KeyboardKey>,
    shutdown: Arc<AtomicBool>,
    shutdown_notify: Arc<Notify>,
}

impl HardwareKeyListener {
    /// Spawns the event-driven hardware function-key listener on `runtime` on Linux
    /// (zero-cost no-op on other platforms).
    #[must_use]
    pub fn spawn(runtime: &tokio::runtime::Handle, egui_ctx: &egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_notify = Arc::new(Notify::new());

        #[cfg(target_os = "linux")]
        {
            let stop_flag = Arc::clone(&shutdown);
            let stop_notify = Arc::clone(&shutdown_notify);
            let ctx = egui_ctx.clone();
            runtime.spawn(run_linux_evdev_supervisor(ctx, tx, stop_flag, stop_notify));
        }

        #[cfg(not(target_os = "linux"))]
        {
            let _ = (runtime, egui_ctx, &tx);
        }

        Self {
            rx,
            shutdown,
            shutdown_notify,
        }
    }

    /// Drains any hardware function keys pressed since the previous frame.
    #[must_use]
    pub fn drain_keys(&self) -> mpsc::TryIter<'_, KeyboardKey> {
        self.rx.try_iter()
    }

    /// Signals the background listener task to stop and close all monitored evdev descriptors.
    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.shutdown_notify.notify_waiters();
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
fn discover_evdev_files() -> Vec<std::fs::File> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;

    const O_NONBLOCK: i32 = 0x800;
    const WORD_BITS: usize = if cfg!(target_pointer_width = "64") {
        64
    } else {
        32
    };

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
}

#[cfg(target_os = "linux")]
async fn run_evdev_reader(
    file: std::fs::File,
    egui_ctx: egui::Context,
    tx: mpsc::Sender<KeyboardKey>,
    shutdown: Arc<AtomicBool>,
) {
    use std::io::Read;
    use tokio::io::unix::AsyncFd;

    const IS_64BIT: bool = cfg!(target_pointer_width = "64");
    const EVENT_SIZE: usize = if IS_64BIT { 24 } else { 16 };

    let Ok(async_fd) = AsyncFd::new(file) else {
        return;
    };
    let mut buf = [0_u8; 24 * 16];

    while !shutdown.load(Ordering::Acquire) {
        let Ok(mut guard) = async_fd.readable().await else {
            break;
        };

        loop {
            match guard.try_io(|inner| inner.get_ref().read(&mut buf)) {
                Err(_would_block) => break,
                Ok(read_res) => match classify_evdev_read_result(&read_res) {
                    EvdevReadAction::Data(n) => {
                        for chunk in buf[..n].chunks_exact(EVENT_SIZE) {
                            if let Some(key) = decode_evdev_key_event(chunk, IS_64BIT)
                                && tx.send(key).is_ok()
                            {
                                egui_ctx.request_repaint();
                            }
                        }
                    }
                    EvdevReadAction::WouldBlock => {
                        guard.clear_ready();
                        break;
                    }
                    EvdevReadAction::Disconnect => {
                        // Drop `async_fd` immediately on return so `epoll` deregisters the
                        // dead descriptor and cannot spin at 100% CPU.
                        return;
                    }
                },
            }
        }
    }
}

#[cfg(target_os = "linux")]
async fn run_linux_evdev_supervisor(
    egui_ctx: egui::Context,
    tx: mpsc::Sender<KeyboardKey>,
    shutdown: Arc<AtomicBool>,
    shutdown_notify: Arc<Notify>,
) {
    use std::time::Duration;
    use tokio::task::JoinSet;

    const EMPTY_RESCAN_INTERVAL: Duration = Duration::from_secs(60);
    const DISCONNECT_RESCAN_DEBOUNCE: Duration = Duration::from_secs(2);

    let mut tasks: JoinSet<()> = JoinSet::new();

    while !shutdown.load(Ordering::Acquire) {
        let files = tokio::task::spawn_blocking(discover_evdev_files)
            .await
            .unwrap_or_default();

        for file in files {
            let ctx = egui_ctx.clone();
            let tx_clone = tx.clone();
            let stop_flag = Arc::clone(&shutdown);
            tasks.spawn(run_evdev_reader(file, ctx, tx_clone, stop_flag));
        }

        tokio::select! {
            () = shutdown_notify.notified() => {
                tasks.abort_all();
                break;
            }
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {
                // A monitored evdev device disconnected (hot-unplug or suspend/resume):
                // abort remaining readers, debounce briefly, and rescan cleanly.
                tasks.abort_all();
                while tasks.join_next().await.is_some() {}
                tokio::select! {
                    () = shutdown_notify.notified() => break,
                    () = tokio::time::sleep(DISCONNECT_RESCAN_DEBOUNCE) => {}
                }
            }
            () = tokio::time::sleep(EMPTY_RESCAN_INTERVAL), if tasks.is_empty() => {}
        }
    }

    tasks.abort_all();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_evdev_read_result_disconnects_on_eof_and_fatal_errors() {
        assert_eq!(
            classify_evdev_read_result(&Ok(24)),
            EvdevReadAction::Data(24)
        );
        assert_eq!(
            classify_evdev_read_result(&Ok(0)),
            EvdevReadAction::Disconnect
        );
        assert_eq!(
            classify_evdev_read_result(&Err(std::io::Error::from(ErrorKind::WouldBlock))),
            EvdevReadAction::WouldBlock
        );
        assert_eq!(
            classify_evdev_read_result(&Err(std::io::Error::from(ErrorKind::BrokenPipe))),
            EvdevReadAction::Disconnect
        );
        // Linux ENODEV (19) and EIO (5) must immediately drop the AsyncFd.
        assert_eq!(
            classify_evdev_read_result(&Err(std::io::Error::from_raw_os_error(19))),
            EvdevReadAction::Disconnect
        );
        assert_eq!(
            classify_evdev_read_result(&Err(std::io::Error::from_raw_os_error(5))),
            EvdevReadAction::Disconnect
        );
    }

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
