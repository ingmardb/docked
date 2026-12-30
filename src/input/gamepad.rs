//! Background `gilrs` gamepad polling thread with Bluetooth hotplug detection, controller
//! auto-detection, live tester telemetry, and UI wakeups.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use eframe::egui;
use gilrs::{Axis, Button, Event, EventType, GamepadId, Gilrs};

use crate::config::ControllerButton;
use crate::input::{
    ActiveGamepadInfo, ControllerLiveState, Direction, DirectionalRepeater, GamepadEvent,
    RIGHT_STICK_SCROLL_DEADZONE, SONY_VENDOR_ID, StickState, TriggerDebounce,
    detect_controller_model, detect_controller_type,
};
use crate::moonlight::service::StreamSuspension;

const IDLE_POLL_TIMEOUT: Duration = Duration::from_millis(250);
const MIN_REPEAT_POLL_TIMEOUT: Duration = Duration::from_millis(16);

/// Owns the background `gilrs` polling thread and exposes non-blocking event draining.
pub struct GamepadListener {
    receiver: mpsc::Receiver<GamepadEvent>,
    shutdown: Arc<AtomicBool>,
    suspension: Arc<StreamSuspension>,
    tester_active: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl GamepadListener {
    /// Spawns the background gamepad listener thread.
    ///
    /// While `suspension` is active (for example during an active Moonlight stream or addon),
    /// `gilrs` is dropped to release all `/dev/input/event*` file descriptors and the thread
    /// parks on a `Condvar` at 0% CPU until the stream exits.
    ///
    /// While `tester_active` is `true`, full button/stick/trigger telemetry is streamed via
    /// [`GamepadEvent::LiveState`] instead of standard navigation actions.
    #[must_use]
    pub fn spawn(
        egui_ctx: egui::Context,
        suspension: Arc<StreamSuspension>,
        tester_active: Arc<AtomicBool>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_flag = Arc::clone(&shutdown);
        let loop_suspension = Arc::clone(&suspension);
        let loop_tester = Arc::clone(&tester_active);

        let handle = thread::Builder::new()
            .name("gamepad-poller".to_owned())
            .spawn(move || {
                run_gamepad_loop(
                    &egui_ctx,
                    &tx,
                    &shutdown_flag,
                    &loop_suspension,
                    &loop_tester,
                );
            })
            .inspect_err(|err| tracing::warn!("Failed to spawn gamepad listener thread: {err}"))
            .ok();

        Self {
            receiver: rx,
            shutdown,
            suspension,
            tester_active,
            handle,
        }
    }

    /// Enables or disables live Controller Tester streaming mode.
    pub fn set_tester_active(&self, active: bool) {
        self.tester_active.store(active, Ordering::Release);
    }

    /// Returns a zero-allocation iterator over all currently queued [`GamepadEvent`]s.
    #[must_use]
    pub fn drain_events(&self) -> mpsc::TryIter<'_, GamepadEvent> {
        self.receiver.try_iter()
    }

    /// Signals the background thread to stop and waits for it to exit cleanly.
    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.suspension.wake_sync_waiters();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for GamepadListener {
    fn drop(&mut self) {
        self.stop();
    }
}

struct LoopState {
    stick: StickState,
    triggers: TriggerDebounce,
    repeater: DirectionalRepeater,
    dpad_dir: Option<Direction>,
    right_stick_scroll: f32,
    active_id: Option<GamepadId>,
    last_info: Option<ActiveGamepadInfo>,
    last_count: Option<usize>,
    live: ControllerLiveState,
    was_tester_active: bool,
}

fn init_gilrs_and_sync(
    state: &mut LoopState,
    tx: &mpsc::Sender<GamepadEvent>,
    egui_ctx: &egui::Context,
) -> Option<Gilrs> {
    let gilrs = match Gilrs::new() {
        Ok(instance) => instance,
        Err(err) => {
            tracing::warn!("Gamepad subsystem unavailable: {err}");
            return None;
        }
    };

    for (_, gp) in gilrs.gamepads().filter(|(_, gp)| gp.is_connected()) {
        log_gamepad_connected(gp);
    }

    sync_connected_count(&gilrs, state, tx, egui_ctx);

    state.active_id = None;
    let first_id = gilrs
        .gamepads()
        .find(|(_, gp)| gp.is_connected())
        .map(|(id, _)| id);
    update_active_gamepad(&gilrs, first_id, state, tx, egui_ctx);

    Some(gilrs)
}

fn run_gamepad_loop(
    egui_ctx: &egui::Context,
    tx: &mpsc::Sender<GamepadEvent>,
    shutdown: &AtomicBool,
    suspension: &StreamSuspension,
    tester_active: &AtomicBool,
) {
    let mut state = LoopState {
        stick: StickState::default(),
        triggers: TriggerDebounce::default(),
        repeater: DirectionalRepeater::default(),
        dpad_dir: None,
        right_stick_scroll: 0.0,
        active_id: None,
        last_info: None,
        last_count: None,
        live: ControllerLiveState::default(),
        was_tester_active: false,
    };

    let mut gilrs = init_gilrs_and_sync(&mut state, tx, egui_ctx);
    if gilrs.is_none() {
        return;
    }

    while !shutdown.load(Ordering::Acquire) {
        if suspension.is_active() {
            // Drop Gilrs completely so all `/dev/input/event*` fds are closed and zero evdev
            // traffic or force-feedback contention occurs while streaming.
            drop(gilrs.take());
            state.dpad_dir = None;
            state.right_stick_scroll = 0.0;
            state.stick = StickState::default();
            state.triggers.reset();
            state.live = ControllerLiveState::default();
            let _ = state.repeater.set_direction(None, Instant::now());
            send_event(tx, egui_ctx, GamepadEvent::RightStickScroll(0.0));

            suspension.wait_while_active_sync(shutdown);
            if shutdown.load(Ordering::Acquire) {
                break;
            }
            gilrs = init_gilrs_and_sync(&mut state, tx, egui_ctx);
            if gilrs.is_none() {
                return;
            }
            continue;
        }

        let in_tester = tester_active.load(Ordering::Acquire);
        if in_tester != state.was_tester_active {
            state.was_tester_active = in_tester;
            state.dpad_dir = None;
            state.right_stick_scroll = 0.0;
            state.stick = StickState::default();
            state.triggers.reset();
            state.live = ControllerLiveState::default();
            let _ = state.repeater.set_direction(None, Instant::now());
            send_event(tx, egui_ctx, GamepadEvent::RightStickScroll(0.0));
            if in_tester {
                send_event(tx, egui_ctx, GamepadEvent::LiveState(state.live));
            }
        }

        let Some(active_gilrs) = gilrs.as_mut() else {
            return;
        };

        let now = Instant::now();
        let timeout = if in_tester {
            MIN_REPEAT_POLL_TIMEOUT
        } else {
            state
                .repeater
                .time_until_next_repeat(now)
                .map_or(IDLE_POLL_TIMEOUT, |remaining| {
                    remaining.clamp(MIN_REPEAT_POLL_TIMEOUT, IDLE_POLL_TIMEOUT)
                })
        };

        if let Some(event) = active_gilrs.next_event_blocking(Some(timeout)) {
            if suspension.is_active() {
                continue;
            }
            handle_gilrs_event(event, active_gilrs, &mut state, in_tester, tx, egui_ctx);
            while let Some(queued) = active_gilrs.next_event() {
                if suspension.is_active() {
                    break;
                }
                handle_gilrs_event(queued, active_gilrs, &mut state, in_tester, tx, egui_ctx);
            }
        }

        // Reconcile connected gamepad count after polling so late Bluetooth hotplugs update PAD: N immediately.
        sync_connected_count(active_gilrs, &mut state, tx, egui_ctx);

        if !suspension.is_active()
            && !in_tester
            && let Some(action) = state.repeater.poll_repeat(Instant::now())
        {
            send_event(tx, egui_ctx, GamepadEvent::Action(action));
        }
    }
}

fn handle_gilrs_event(
    event: Event,
    gilrs: &Gilrs,
    state: &mut LoopState,
    in_tester: bool,
    tx: &mpsc::Sender<GamepadEvent>,
    egui_ctx: &egui::Context,
) {
    let now = Instant::now();

    match event.event {
        EventType::Connected => {
            log_gamepad_connected(gilrs.gamepad(event.id));
            sync_connected_count(gilrs, state, tx, egui_ctx);
            update_active_gamepad(gilrs, Some(event.id), state, tx, egui_ctx);
        }
        EventType::Disconnected => {
            let gp = gilrs.gamepad(event.id);
            tracing::info!(
                name = gp.name(),
                vid = ?gp.vendor_id().map(|v| format!("0x{v:04x}")),
                pid = ?gp.product_id().map(|p| format!("0x{p:04x}")),
                "Gamepad disconnected"
            );
            sync_connected_count(gilrs, state, tx, egui_ctx);
            if state.active_id == Some(event.id) {
                let fallback = gilrs
                    .gamepads()
                    .find(|(_, gp)| gp.is_connected())
                    .map(|(id, _)| id);
                update_active_gamepad(gilrs, fallback, state, tx, egui_ctx);
            }
            if in_tester {
                state.live = ControllerLiveState::default();
                send_event(tx, egui_ctx, GamepadEvent::LiveState(state.live));
            }
        }
        EventType::ButtonPressed(button, code) => {
            sync_connected_count(gilrs, state, tx, egui_ctx);
            update_active_gamepad(gilrs, Some(event.id), state, tx, egui_ctx);
            if in_tester {
                apply_tester_button(&mut state.live, button, true);
                send_event(tx, egui_ctx, GamepadEvent::LiveState(state.live));
                return;
            }
            if matches!(button, Button::LeftTrigger2 | Button::RightTrigger2) {
                let is_right = button == Button::RightTrigger2;
                let value = gilrs
                    .gamepad(event.id)
                    .button_data(button)
                    .map_or(1.0, gilrs::ev::state::ButtonData::value);
                if let Some(ctrl_btn) = state.triggers.update_analog(is_right, value) {
                    send_event(tx, egui_ctx, GamepadEvent::ButtonPressed(ctrl_btn));
                }
            } else if let Some(dir) = dpad_button_to_direction(button) {
                state.dpad_dir = Some(dir);
                if let Some(action) = state.repeater.set_direction(Some(dir), now) {
                    send_event(tx, egui_ctx, GamepadEvent::Action(action));
                }
            } else if let Some(ctrl_btn) = ControllerButton::from_gilrs(button) {
                send_event(tx, egui_ctx, GamepadEvent::ButtonPressed(ctrl_btn));
            } else if is_trackpad_click_button(gilrs.gamepad(event.id), button, code) {
                send_event(tx, egui_ctx, GamepadEvent::TrackpadClick);
            }
        }
        EventType::ButtonReleased(button, _) => {
            handle_button_released(event.id, button, gilrs, state, in_tester, now, tx, egui_ctx);
        }
        EventType::ButtonChanged(button, value, _) => {
            handle_button_changed(
                event.id, button, value, gilrs, state, in_tester, tx, egui_ctx,
            );
        }
        EventType::AxisChanged(axis, value, _) => {
            handle_axis_event(
                event.id, axis, value, gilrs, state, in_tester, now, tx, egui_ctx,
            );
        }
        _ => {}
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper splitting button release handling out of handle_gilrs_event"
)]
fn handle_button_released(
    gamepad_id: GamepadId,
    button: Button,
    gilrs: &Gilrs,
    state: &mut LoopState,
    in_tester: bool,
    now: Instant,
    tx: &mpsc::Sender<GamepadEvent>,
    egui_ctx: &egui::Context,
) {
    if in_tester {
        apply_tester_button(&mut state.live, button, false);
        send_event(tx, egui_ctx, GamepadEvent::LiveState(state.live));
        return;
    }
    if matches!(button, Button::LeftTrigger2 | Button::RightTrigger2) {
        let is_right = button == Button::RightTrigger2;
        let analog_val = gilrs
            .gamepad(gamepad_id)
            .button_data(button)
            .map_or(0.0, gilrs::ev::state::ButtonData::value);
        if analog_val <= crate::input::TRIGGER_RELEASE_THRESHOLD {
            let _ = state.triggers.update_digital(is_right, false);
        }
        send_event(
            tx,
            egui_ctx,
            GamepadEvent::ButtonReleased(if is_right {
                ControllerButton::RightTrigger
            } else {
                ControllerButton::LeftTrigger
            }),
        );
    } else if let Some(dir) = dpad_button_to_direction(button)
        && state.dpad_dir == Some(dir)
    {
        state.dpad_dir = None;
        let _ = state.repeater.set_direction(None, now);
    } else if let Some(ctrl_btn) = ControllerButton::from_gilrs(button) {
        send_event(tx, egui_ctx, GamepadEvent::ButtonReleased(ctrl_btn));
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper splitting analog trigger button handling out of handle_gilrs_event"
)]
fn handle_button_changed(
    gamepad_id: GamepadId,
    button: Button,
    value: f32,
    gilrs: &Gilrs,
    state: &mut LoopState,
    in_tester: bool,
    tx: &mpsc::Sender<GamepadEvent>,
    egui_ctx: &egui::Context,
) {
    if in_tester {
        match button {
            Button::LeftTrigger2 => {
                state.live.left_trigger = value.clamp(0.0, 1.0);
                state
                    .live
                    .set_button(ControllerButton::LeftTrigger, value > 0.15);
                send_event(tx, egui_ctx, GamepadEvent::LiveState(state.live));
            }
            Button::RightTrigger2 => {
                state.live.right_trigger = value.clamp(0.0, 1.0);
                state
                    .live
                    .set_button(ControllerButton::RightTrigger, value > 0.15);
                send_event(tx, egui_ctx, GamepadEvent::LiveState(state.live));
            }
            _ => {}
        }
    } else if matches!(button, Button::LeftTrigger2 | Button::RightTrigger2) {
        let is_right = button == Button::RightTrigger2;
        if let Some(ctrl_btn) = state.triggers.update_analog(is_right, value) {
            sync_connected_count(gilrs, state, tx, egui_ctx);
            update_active_gamepad(gilrs, Some(gamepad_id), state, tx, egui_ctx);
            send_event(tx, egui_ctx, GamepadEvent::ButtonPressed(ctrl_btn));
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper splitting axis handling out of handle_gilrs_event"
)]
fn handle_axis_event(
    gamepad_id: GamepadId,
    axis: Axis,
    value: f32,
    gilrs: &Gilrs,
    state: &mut LoopState,
    in_tester: bool,
    now: Instant,
    tx: &mpsc::Sender<GamepadEvent>,
    egui_ctx: &egui::Context,
) {
    if value.abs() > 0.25 {
        sync_connected_count(gilrs, state, tx, egui_ctx);
        update_active_gamepad(gilrs, Some(gamepad_id), state, tx, egui_ctx);
    }
    if in_tester {
        if apply_tester_axis(&mut state.live, axis, value) {
            send_event(tx, egui_ctx, GamepadEvent::LiveState(state.live));
        }
        return;
    }
    match axis {
        Axis::LeftStickX => {
            let dir = state.stick.set_x(value);
            if state.dpad_dir.is_none()
                && let Some(action) = state.repeater.set_direction(dir, now)
            {
                send_event(tx, egui_ctx, GamepadEvent::Action(action));
            }
        }
        Axis::LeftStickY => {
            let dir = state.stick.set_y(value);
            if state.dpad_dir.is_none()
                && let Some(action) = state.repeater.set_direction(dir, now)
            {
                send_event(tx, egui_ctx, GamepadEvent::Action(action));
            }
        }
        Axis::RightStickY => {
            let clamped = value.clamp(-1.0, 1.0);
            let effective = if clamped.abs() >= RIGHT_STICK_SCROLL_DEADZONE {
                clamped
            } else {
                0.0
            };
            if (effective - state.right_stick_scroll).abs() > 0.02
                || (effective == 0.0 && state.right_stick_scroll != 0.0)
            {
                state.right_stick_scroll = effective;
                send_event(tx, egui_ctx, GamepadEvent::RightStickScroll(effective));
            }
        }
        Axis::LeftZ | Axis::RightZ => {
            let norm = f32::midpoint(value.clamp(-1.0, 1.0), 1.0);
            if let Some(ctrl_btn) = state.triggers.update_analog(axis == Axis::RightZ, norm) {
                send_event(tx, egui_ctx, GamepadEvent::ButtonPressed(ctrl_btn));
            }
        }
        _ => {}
    }
}

fn apply_tester_button(live: &mut ControllerLiveState, button: Button, pressed: bool) {
    if let Some(dir) = dpad_button_to_direction(button) {
        live.set_dpad(dir, pressed);
    } else if let Some(ctrl_btn) = ControllerButton::from_gilrs(button) {
        live.set_button(ctrl_btn, pressed);
        match ctrl_btn {
            ControllerButton::LeftTrigger => live.left_trigger = if pressed { 1.0 } else { 0.0 },
            ControllerButton::RightTrigger => live.right_trigger = if pressed { 1.0 } else { 0.0 },
            _ => {}
        }
    }
}

fn apply_tester_axis(live: &mut ControllerLiveState, axis: Axis, value: f32) -> bool {
    let clamped = value.clamp(-1.0, 1.0);
    match axis {
        Axis::LeftStickX => {
            live.left_stick.0 = clamped;
            true
        }
        Axis::LeftStickY => {
            live.left_stick.1 = clamped;
            true
        }
        Axis::RightStickX => {
            live.right_stick.0 = clamped;
            true
        }
        Axis::RightStickY => {
            live.right_stick.1 = clamped;
            true
        }
        Axis::LeftZ => {
            let norm = f32::midpoint(clamped, 1.0).clamp(0.0, 1.0);
            live.left_trigger = norm;
            live.set_button(ControllerButton::LeftTrigger, norm > 0.15);
            true
        }
        Axis::RightZ => {
            let norm = f32::midpoint(clamped, 1.0).clamp(0.0, 1.0);
            live.right_trigger = norm;
            live.set_button(ControllerButton::RightTrigger, norm > 0.15);
            true
        }
        _ => false,
    }
}

fn log_gamepad_connected(gp: gilrs::Gamepad<'_>) {
    let name = gp.name();
    let vid = gp.vendor_id();
    let pid = gp.product_id();
    let os_name = gp.os_name();
    let detected = detect_controller_type(vid, name, os_name);
    let model = detect_controller_model(vid, pid, name, os_name);
    tracing::info!(
        name,
        os_name,
        vid = ?vid.map(|v| format!("0x{v:04x}")),
        pid = ?pid.map(|p| format!("0x{p:04x}")),
        family = detected.label(),
        model = model.label(),
        "Gamepad connected"
    );
}

fn sync_connected_count(
    gilrs: &Gilrs,
    state: &mut LoopState,
    tx: &mpsc::Sender<GamepadEvent>,
    egui_ctx: &egui::Context,
) {
    let count = connected_gamepad_count(gilrs);
    if state.last_count != Some(count) {
        state.last_count = Some(count);
        send_event(tx, egui_ctx, GamepadEvent::ConnectedCount(count));
    }
}

fn update_active_gamepad(
    gilrs: &Gilrs,
    candidate_id: Option<GamepadId>,
    state: &mut LoopState,
    tx: &mpsc::Sender<GamepadEvent>,
    egui_ctx: &egui::Context,
) {
    if state.active_id == candidate_id && candidate_id.is_some() {
        return;
    }

    state.active_id = candidate_id;
    let info = candidate_id.map(|id| {
        let gp = gilrs.gamepad(id);
        let name = gp.name().to_owned();
        let os_name = gp.os_name();
        let vendor_id = gp.vendor_id();
        let product_id = gp.product_id();
        let detected_type = detect_controller_type(vendor_id, &name, os_name);
        let model = detect_controller_model(vendor_id, product_id, &name, os_name);
        let same_device_ordinal = gilrs
            .gamepads()
            .filter(|(other_id, other)| {
                other.is_connected()
                    && usize::from(*other_id) < usize::from(id)
                    && other.vendor_id() == vendor_id
                    && other.product_id() == product_id
                    && other.os_name() == os_name
            })
            .count();
        let profile_key = crate::system::controller_hw::resolve_linux_input_profile_key(
            vendor_id,
            product_id,
            os_name,
            same_device_ordinal,
        );
        ActiveGamepadInfo {
            name,
            detected_type,
            model,
            vendor_id,
            product_id,
            profile_key,
        }
    });

    if info != state.last_info {
        state.last_info.clone_from(&info);
        send_event(tx, egui_ctx, GamepadEvent::ActiveController(info));
    }
}

fn connected_gamepad_count(gilrs: &Gilrs) -> usize {
    gilrs.gamepads().filter(|(_, gp)| gp.is_connected()).count()
}

fn send_event(tx: &mpsc::Sender<GamepadEvent>, egui_ctx: &egui::Context, event: GamepadEvent) {
    if tx.send(event).is_ok() {
        egui_ctx.request_repaint();
    }
}

const fn dpad_button_to_direction(button: Button) -> Option<Direction> {
    match button {
        Button::DPadUp => Some(Direction::Up),
        Button::DPadDown => Some(Direction::Down),
        Button::DPadLeft => Some(Direction::Left),
        Button::DPadRight => Some(Direction::Right),
        _ => None,
    }
}

/// Detects an explicit `DualSense` / `DualShock` touchpad click button (`BTN_LEFT` = `0x110`)
/// reported on the gamepad node without ever misinterpreting digital triggers (`BTN_TL2` = `0x138`,
/// `BTN_TR2` = `0x139`), Mute, or other unmapped `Button::Unknown` codes.
fn is_trackpad_click_button(gp: gilrs::Gamepad<'_>, button: Button, code: gilrs::ev::Code) -> bool {
    const LINUX_BTN_LEFT: u32 = 0x110;
    let is_sony = gp.vendor_id() == Some(SONY_VENDOR_ID)
        || gp.name().to_ascii_lowercase().contains("dualsense")
        || gp.name().to_ascii_lowercase().contains("dualshock")
        || gp
            .name()
            .to_ascii_lowercase()
            .contains("wireless controller");
    is_sony && button == Button::Unknown && (code.into_u32() & 0xFFFF) == LINUX_BTN_LEFT
}
