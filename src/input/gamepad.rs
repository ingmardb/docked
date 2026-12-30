//! Background `gilrs` gamepad polling thread with Bluetooth hotplug detection, controller
//! auto-detection, per-gamepad input state, `DualShock` 4 Linux mapping fallbacks, live tester
//! telemetry, and UI wakeups.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use eframe::egui;
use gilrs::{Axis, Button, Event, EventType, GamepadId, Gilrs, GilrsBuilder};

use crate::config::ControllerButton;
use crate::input::{
    ActiveGamepadInfo, ControllerLiveState, Direction, DirectionalRepeater, GamepadEvent,
    GamepadInputSource, RIGHT_STICK_SCROLL_DEADZONE, SONY_VENDOR_ID, StickState, TriggerDebounce,
    detect_controller_model, detect_controller_type,
};
use crate::moonlight::service::StreamSuspension;

const CONNECTED_IDLE_POLL_TIMEOUT: Duration = Duration::from_millis(50);
const NO_GAMEPAD_IDLE_POLL_TIMEOUT: Duration = Duration::from_millis(250);
const MIN_REPEAT_POLL_TIMEOUT: Duration = Duration::from_millis(16);
const RECONCILE_INTERVAL: Duration = Duration::from_secs(1);

/// Additional Linux `hid-playstation` SDL2 mappings missing from `gilrs 0.11.2`'s bundled
/// `gamecontrollerdb.txt` (notably Bluetooth `DualShock` 4 v1/v2 with kernel `version=0x8111`
/// and `DualSense` Edge).
const EXTRA_LINUX_MAPPINGS: &str = "\
050000004c050000c405000011810000,PS4 Controller,a:b0,b:b1,back:b8,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b10,leftshoulder:b4,leftstick:b11,lefttrigger:a2,leftx:a0,lefty:a1,rightshoulder:b5,rightstick:b12,righttrigger:a5,rightx:a3,righty:a4,start:b9,x:b3,y:b2,platform:Linux,\n\
050000004c050000cc09000011810000,PS4 Controller,a:b0,b:b1,back:b8,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b10,leftshoulder:b4,leftstick:b11,lefttrigger:a2,leftx:a0,lefty:a1,rightshoulder:b5,rightstick:b12,righttrigger:a5,rightx:a3,righty:a4,start:b9,x:b3,y:b2,platform:Linux,\n\
050000004c050000a00b000011810000,PS4 Controller,a:b0,b:b1,back:b8,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b10,leftshoulder:b4,leftstick:b11,lefttrigger:a2,leftx:a0,lefty:a1,rightshoulder:b5,rightstick:b12,righttrigger:a5,rightx:a3,righty:a4,start:b9,x:b3,y:b2,platform:Linux,\n\
050000004c050000f20d000000810000,PS5 DualSense Edge,a:b0,b:b1,back:b8,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b10,leftshoulder:b4,leftstick:b11,lefttrigger:a2,leftx:a0,lefty:a1,rightshoulder:b5,rightstick:b12,righttrigger:a5,rightx:a3,righty:a4,start:b9,x:b3,y:b2,platform:Linux,\n\
050000004c050000f20d000011810000,PS5 DualSense Edge,a:b0,b:b1,back:b8,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b10,leftshoulder:b4,leftstick:b11,lefttrigger:a2,leftx:a0,lefty:a1,rightshoulder:b5,rightstick:b12,righttrigger:a5,rightx:a3,righty:a4,start:b9,x:b3,y:b2,platform:Linux,\n\
030000004c050000f20d000011810000,PS5 DualSense Edge,a:b0,b:b1,back:b8,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b10,leftshoulder:b4,leftstick:b11,lefttrigger:a2,leftx:a0,lefty:a1,rightshoulder:b5,rightstick:b12,righttrigger:a5,rightx:a3,righty:a4,start:b9,x:b3,y:b2,platform:Linux,\n";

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

struct PerGamepadState {
    info: ActiveGamepadInfo,
    stick: StickState,
    triggers: TriggerDebounce,
    repeater: DirectionalRepeater,
    dpad_dir: Option<Direction>,
    dpad_axis_x: f32,
    dpad_axis_y: f32,
    right_stick_scroll: f32,
}

impl PerGamepadState {
    fn new(info: ActiveGamepadInfo) -> Self {
        Self {
            info,
            stick: StickState::default(),
            triggers: TriggerDebounce::default(),
            repeater: DirectionalRepeater::default(),
            dpad_dir: None,
            dpad_axis_x: 0.0,
            dpad_axis_y: 0.0,
            right_stick_scroll: 0.0,
        }
    }

    fn reset_inputs(&mut self, now: Instant) {
        self.stick = StickState::default();
        self.triggers.reset();
        self.dpad_dir = None;
        self.dpad_axis_x = 0.0;
        self.dpad_axis_y = 0.0;
        self.right_stick_scroll = 0.0;
        let _ = self.repeater.set_direction(None, now);
    }
}

#[derive(Default)]
struct LoopState {
    connected_order: Vec<GamepadId>,
    pads: HashMap<GamepadId, PerGamepadState>,
    last_primary_info: Option<ActiveGamepadInfo>,
    last_count: Option<usize>,
    last_keys: Option<Vec<String>>,
    live: ControllerLiveState,
    was_tester_active: bool,
}

impl LoopState {
    fn reset_all_inputs(&mut self, now: Instant) {
        for pad in self.pads.values_mut() {
            pad.reset_inputs(now);
        }
        self.live = ControllerLiveState::default();
    }

    fn source_for(&self, id: GamepadId) -> Option<GamepadInputSource> {
        let pad = self.pads.get(&id)?;
        let is_primary = self.connected_order.first() == Some(&id);
        Some(GamepadInputSource {
            info: pad.info.clone(),
            is_primary,
        })
    }

    fn min_repeat_wait(&self, now: Instant) -> Option<Duration> {
        self.pads
            .values()
            .filter_map(|p| p.repeater.time_until_next_repeat(now))
            .min()
    }
}

fn init_gilrs_and_sync(
    state: &mut LoopState,
    tx: &mpsc::Sender<GamepadEvent>,
    egui_ctx: &egui::Context,
) -> Option<Gilrs> {
    let gilrs = match GilrsBuilder::new()
        .add_mappings(EXTRA_LINUX_MAPPINGS)
        .build()
    {
        Ok(instance) => instance,
        Err(err) => {
            tracing::warn!("Gamepad subsystem unavailable: {err}");
            return None;
        }
    };

    state.connected_order.clear();
    state.pads.clear();

    for (id, gp) in gilrs.gamepads().filter(|(_, gp)| gp.is_connected()) {
        log_gamepad_connected(gp);
        ensure_pad_registered(&gilrs, id, state);
    }

    sync_connected_state(&gilrs, state, tx, egui_ctx);

    Some(gilrs)
}

#[expect(
    clippy::too_many_lines,
    reason = "single-threaded gilrs event, hotplug, suspension, and repeat loop"
)]
fn run_gamepad_loop(
    egui_ctx: &egui::Context,
    tx: &mpsc::Sender<GamepadEvent>,
    shutdown: &AtomicBool,
    suspension: &StreamSuspension,
    tester_active: &AtomicBool,
) {
    let mut state = LoopState::default();

    let mut gilrs = init_gilrs_and_sync(&mut state, tx, egui_ctx);
    if gilrs.is_none() {
        suspension.set_gamepad_released(true);
        return;
    }
    suspension.set_gamepad_released(false);

    let mut last_reconcile = Instant::now();

    while !shutdown.load(Ordering::Acquire) {
        if suspension.is_active() {
            // Drop Gilrs completely so all `/dev/input/event*` fds are closed and zero evdev
            // traffic or force-feedback contention occurs while streaming.
            drop(gilrs.take());
            suspension.set_gamepad_released(true);
            state.reset_all_inputs(Instant::now());
            // Reset scroll without waking egui while stream suspension is active.
            let _ = tx.send(GamepadEvent::RightStickScroll {
                value: 0.0,
                source: None,
            });

            suspension.wait_while_active_sync(shutdown);
            if shutdown.load(Ordering::Acquire) {
                break;
            }
            gilrs = init_gilrs_and_sync(&mut state, tx, egui_ctx);
            if gilrs.is_none() {
                suspension.set_gamepad_released(true);
                return;
            }
            suspension.set_gamepad_released(false);
            continue;
        }

        let in_tester = tester_active.load(Ordering::Acquire);
        if in_tester != state.was_tester_active {
            state.was_tester_active = in_tester;
            state.reset_all_inputs(Instant::now());
            send_event(
                tx,
                egui_ctx,
                GamepadEvent::RightStickScroll {
                    value: 0.0,
                    source: None,
                },
            );
            if in_tester {
                send_event(tx, egui_ctx, GamepadEvent::LiveState(state.live));
            }
        }

        let Some(active_gilrs) = gilrs.as_mut() else {
            return;
        };

        let now = Instant::now();
        let base_idle_timeout = if state.connected_order.is_empty() {
            NO_GAMEPAD_IDLE_POLL_TIMEOUT
        } else {
            CONNECTED_IDLE_POLL_TIMEOUT
        };
        let timeout = if in_tester {
            MIN_REPEAT_POLL_TIMEOUT
        } else {
            state
                .min_repeat_wait(now)
                .map_or(base_idle_timeout, |remaining| {
                    remaining.clamp(MIN_REPEAT_POLL_TIMEOUT, base_idle_timeout)
                })
        };

        let mut got_event = false;
        if let Some(event) = active_gilrs.next_event_blocking(Some(timeout)) {
            got_event = true;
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

        // Reconcile connected gamepad count on actual events or at a slow 1s fallback cadence
        // so late Bluetooth hotplugs still update PAD: N without per-50ms allocations.
        if got_event || last_reconcile.elapsed() >= RECONCILE_INTERVAL {
            last_reconcile = Instant::now();
            sync_connected_state(active_gilrs, &mut state, tx, egui_ctx);
        }

        if !suspension.is_active() && !in_tester {
            let poll_now = Instant::now();
            if state.min_repeat_wait(poll_now).is_some() {
                let primary_id = state.connected_order.first().copied();
                for &id in &state.connected_order {
                    let is_primary = primary_id == Some(id);
                    if let Some(pad) = state.pads.get_mut(&id)
                        && let Some(action) = pad.repeater.poll_repeat(poll_now)
                    {
                        let source = GamepadInputSource {
                            info: pad.info.clone(),
                            is_primary,
                        };
                        send_event(tx, egui_ctx, GamepadEvent::Action { action, source });
                    }
                }
            }
        }
    }

    drop(gilrs);
    suspension.set_gamepad_released(true);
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
            ensure_pad_registered(gilrs, event.id, state);
            sync_connected_state(gilrs, state, tx, egui_ctx);
        }
        EventType::Disconnected => {
            let gp = gilrs.gamepad(event.id);
            tracing::info!(
                name = gp.name(),
                vid = ?gp.vendor_id().map(|v| format!("0x{v:04x}")),
                pid = ?gp.product_id().map(|p| format!("0x{p:04x}")),
                "Gamepad disconnected"
            );
            state.connected_order.retain(|&id| id != event.id);
            state.pads.remove(&event.id);
            sync_connected_state(gilrs, state, tx, egui_ctx);
            if in_tester {
                state.live = ControllerLiveState::default();
                send_event(tx, egui_ctx, GamepadEvent::LiveState(state.live));
            }
        }
        EventType::ButtonPressed(raw_button, code) => {
            ensure_pad_registered(gilrs, event.id, state);
            sync_connected_state(gilrs, state, tx, egui_ctx);

            let button = resolve_button(raw_button, code);
            if in_tester {
                apply_tester_button(&mut state.live, button, true);
                send_event(tx, egui_ctx, GamepadEvent::LiveState(state.live));
                return;
            }
            let Some(source) = state.source_for(event.id) else {
                return;
            };
            if matches!(button, Button::LeftTrigger2 | Button::RightTrigger2) {
                let is_right = button == Button::RightTrigger2;
                let value = gilrs
                    .gamepad(event.id)
                    .button_data(button)
                    .map_or(1.0, gilrs::ev::state::ButtonData::value);
                if let Some(pad) = state.pads.get_mut(&event.id)
                    && let Some(ctrl_btn) = pad.triggers.update_analog(is_right, value)
                {
                    send_event(
                        tx,
                        egui_ctx,
                        GamepadEvent::ButtonPressed {
                            button: ctrl_btn,
                            source,
                        },
                    );
                }
            } else if let Some(dir) = dpad_button_to_direction(button) {
                if let Some(pad) = state.pads.get_mut(&event.id) {
                    pad.dpad_dir = Some(dir);
                    if let Some(action) = pad.repeater.set_direction(Some(dir), now) {
                        send_event(tx, egui_ctx, GamepadEvent::Action { action, source });
                    }
                }
            } else if let Some(ctrl_btn) = ControllerButton::from_gilrs(button) {
                send_event(
                    tx,
                    egui_ctx,
                    GamepadEvent::ButtonPressed {
                        button: ctrl_btn,
                        source,
                    },
                );
            } else if is_trackpad_click_button(gilrs.gamepad(event.id), raw_button, code) {
                send_event(tx, egui_ctx, GamepadEvent::TrackpadClick { source });
            }
        }
        EventType::ButtonReleased(raw_button, code) => {
            let button = resolve_button(raw_button, code);
            handle_button_released(event.id, button, gilrs, state, in_tester, now, tx, egui_ctx);
        }
        EventType::ButtonChanged(raw_button, value, code) => {
            let button = resolve_button(raw_button, code);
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
    let Some(source) = state.source_for(gamepad_id) else {
        return;
    };
    if matches!(button, Button::LeftTrigger2 | Button::RightTrigger2) {
        let is_right = button == Button::RightTrigger2;
        let analog_val = gilrs
            .gamepad(gamepad_id)
            .button_data(button)
            .map_or(0.0, gilrs::ev::state::ButtonData::value);
        if analog_val <= crate::input::TRIGGER_RELEASE_THRESHOLD
            && let Some(pad) = state.pads.get_mut(&gamepad_id)
        {
            let _ = pad.triggers.update_digital(is_right, false);
        }
        send_event(
            tx,
            egui_ctx,
            GamepadEvent::ButtonReleased {
                button: if is_right {
                    ControllerButton::RightTrigger
                } else {
                    ControllerButton::LeftTrigger
                },
                source,
            },
        );
    } else if let Some(dir) = dpad_button_to_direction(button)
        && let Some(pad) = state.pads.get_mut(&gamepad_id)
        && pad.dpad_dir == Some(dir)
    {
        pad.dpad_dir = None;
        let _ = pad.repeater.set_direction(None, now);
    } else if let Some(ctrl_btn) = ControllerButton::from_gilrs(button) {
        send_event(
            tx,
            egui_ctx,
            GamepadEvent::ButtonReleased {
                button: ctrl_btn,
                source,
            },
        );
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
        ensure_pad_registered(gilrs, gamepad_id, state);
        sync_connected_state(gilrs, state, tx, egui_ctx);
        let is_right = button == Button::RightTrigger2;
        let Some(source) = state.source_for(gamepad_id) else {
            return;
        };
        if let Some(pad) = state.pads.get_mut(&gamepad_id)
            && let Some(ctrl_btn) = pad.triggers.update_analog(is_right, value)
        {
            send_event(
                tx,
                egui_ctx,
                GamepadEvent::ButtonPressed {
                    button: ctrl_btn,
                    source,
                },
            );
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
        ensure_pad_registered(gilrs, gamepad_id, state);
        sync_connected_state(gilrs, state, tx, egui_ctx);
    }
    if in_tester {
        if apply_tester_axis(&mut state.live, axis, value) {
            send_event(tx, egui_ctx, GamepadEvent::LiveState(state.live));
        }
        return;
    }
    let Some(source) = state.source_for(gamepad_id) else {
        return;
    };
    let Some(pad) = state.pads.get_mut(&gamepad_id) else {
        return;
    };

    match axis {
        Axis::DPadX | Axis::DPadY => {
            if axis == Axis::DPadX {
                pad.dpad_axis_x = value;
            } else {
                pad.dpad_axis_y = value;
            }
            let dir = dpad_axes_to_direction(pad.dpad_axis_x, pad.dpad_axis_y);
            if pad.dpad_dir != dir {
                pad.dpad_dir = dir;
                if let Some(action) = pad.repeater.set_direction(dir, now) {
                    send_event(tx, egui_ctx, GamepadEvent::Action { action, source });
                }
            }
        }
        Axis::LeftStickX => {
            let dir = pad.stick.set_x(value);
            if pad.dpad_dir.is_none()
                && let Some(action) = pad.repeater.set_direction(dir, now)
            {
                send_event(tx, egui_ctx, GamepadEvent::Action { action, source });
            }
        }
        Axis::LeftStickY => {
            let dir = pad.stick.set_y(value);
            if pad.dpad_dir.is_none()
                && let Some(action) = pad.repeater.set_direction(dir, now)
            {
                send_event(tx, egui_ctx, GamepadEvent::Action { action, source });
            }
        }
        Axis::RightStickY => {
            let clamped = value.clamp(-1.0, 1.0);
            let effective = if clamped.abs() >= RIGHT_STICK_SCROLL_DEADZONE {
                clamped
            } else {
                0.0
            };
            if (effective - pad.right_stick_scroll).abs() > 0.02
                || (effective == 0.0 && pad.right_stick_scroll != 0.0)
            {
                pad.right_stick_scroll = effective;
                send_event(
                    tx,
                    egui_ctx,
                    GamepadEvent::RightStickScroll {
                        value: effective,
                        source: Some(source),
                    },
                );
            }
        }
        Axis::LeftZ | Axis::RightZ => {
            let norm = f32::midpoint(value.clamp(-1.0, 1.0), 1.0);
            if let Some(ctrl_btn) = pad.triggers.update_analog(axis == Axis::RightZ, norm) {
                send_event(
                    tx,
                    egui_ctx,
                    GamepadEvent::ButtonPressed {
                        button: ctrl_btn,
                        source,
                    },
                );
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
        Axis::DPadX => {
            live.set_dpad(Direction::Left, clamped < -0.5);
            live.set_dpad(Direction::Right, clamped > 0.5);
            true
        }
        Axis::DPadY => {
            live.set_dpad(Direction::Up, clamped > 0.5);
            live.set_dpad(Direction::Down, clamped < -0.5);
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
        Axis::Unknown => false,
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

fn ensure_pad_registered(gilrs: &Gilrs, id: GamepadId, state: &mut LoopState) {
    if state.pads.contains_key(&id) {
        if !state.connected_order.contains(&id) {
            state.connected_order.push(id);
        }
        return;
    }

    let gp = gilrs.gamepad(id);
    if !gp.is_connected() {
        return;
    }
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
    let info = ActiveGamepadInfo {
        name,
        detected_type,
        model,
        vendor_id,
        product_id,
        profile_key,
    };
    state.connected_order.push(id);
    state.pads.insert(id, PerGamepadState::new(info));
}

fn sync_connected_state(
    gilrs: &Gilrs,
    state: &mut LoopState,
    tx: &mpsc::Sender<GamepadEvent>,
    egui_ctx: &egui::Context,
) {
    // Zero-allocation fast path: if the exact set of connected GamepadIds is unchanged and
    // already emitted, skip building temporary Vecs and cloning controller metadata.
    let mut connected_count = 0_usize;
    let mut all_known = true;
    for (id, gp) in gilrs.gamepads() {
        if gp.is_connected() {
            connected_count += 1;
            if !state.pads.contains_key(&id) {
                all_known = false;
            }
        }
    }
    if all_known
        && connected_count == state.connected_order.len()
        && state.last_count == Some(connected_count)
    {
        return;
    }

    let connected_ids: Vec<GamepadId> = gilrs
        .gamepads()
        .filter(|(_, gp)| gp.is_connected())
        .map(|(id, _)| id)
        .collect();

    state
        .connected_order
        .retain(|id| connected_ids.contains(id));
    state.pads.retain(|id, _| connected_ids.contains(id));
    for id in connected_ids {
        ensure_pad_registered(gilrs, id, state);
    }

    let count = state.connected_order.len();
    if state.last_count != Some(count) {
        state.last_count = Some(count);
        send_event(tx, egui_ctx, GamepadEvent::ConnectedCount(count));
    }

    let mut keys: Vec<String> = state
        .connected_order
        .iter()
        .filter_map(|id| state.pads.get(id)?.info.profile_key.clone())
        .map(|k| k.trim().to_ascii_uppercase())
        .collect();
    keys.sort();
    keys.dedup();
    if state.last_keys.as_ref() != Some(&keys) {
        state.last_keys = Some(keys.clone());
        send_event(tx, egui_ctx, GamepadEvent::ConnectedKeys(keys));
    }

    let primary_info = state
        .connected_order
        .first()
        .and_then(|id| state.pads.get(id))
        .map(|p| p.info.clone());
    if primary_info != state.last_primary_info {
        state.last_primary_info.clone_from(&primary_info);
        send_event(tx, egui_ctx, GamepadEvent::ActiveController(primary_info));
    }
}

fn send_event(tx: &mpsc::Sender<GamepadEvent>, egui_ctx: &egui::Context, event: GamepadEvent) {
    if tx.send(event).is_ok() {
        egui_ctx.request_repaint();
    }
}

/// Resolves a `gilrs::Button`, falling back to standard Linux `EV_KEY` gamepad codes when
/// `gilrs` reports `Button::Unknown` (for example on unmapped `DualShock` 4 firmware revisions).
fn resolve_button(button: Button, code: gilrs::ev::Code) -> Button {
    if button != Button::Unknown {
        return button;
    }
    fallback_evdev_button(code.into_u32()).unwrap_or(Button::Unknown)
}

/// Maps standard Linux `EV_KEY` gamepad button codes (`0x130..=0x13e`, `0x220..=0x223`) to
/// `gilrs::Button` when SDL mapping lookup fails.
#[must_use]
pub const fn fallback_evdev_button(raw_code: u32) -> Option<Button> {
    const EV_KEY: u32 = 0x01;
    let ev_type = raw_code >> 16;
    if ev_type != 0 && ev_type != EV_KEY {
        return None;
    }
    match raw_code & 0xFFFF {
        0x130 => Some(Button::South),
        0x131 => Some(Button::East),
        0x133 => Some(Button::North),
        0x134 => Some(Button::West),
        0x136 => Some(Button::LeftTrigger),
        0x137 => Some(Button::RightTrigger),
        0x138 => Some(Button::LeftTrigger2),
        0x139 => Some(Button::RightTrigger2),
        0x13a => Some(Button::Select),
        0x13b => Some(Button::Start),
        0x13c => Some(Button::Mode),
        0x13d => Some(Button::LeftThumb),
        0x13e => Some(Button::RightThumb),
        0x220 => Some(Button::DPadUp),
        0x221 => Some(Button::DPadDown),
        0x222 => Some(Button::DPadLeft),
        0x223 => Some(Button::DPadRight),
        _ => None,
    }
}

#[must_use]
fn dpad_axes_to_direction(x: f32, y: f32) -> Option<Direction> {
    if y > 0.5 {
        Some(Direction::Up)
    } else if y < -0.5 {
        Some(Direction::Down)
    } else if x < -0.5 {
        Some(Direction::Left)
    } else if x > 0.5 {
        Some(Direction::Right)
    } else {
        None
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_evdev_button_maps_standard_linux_ds4_buttons_and_ignores_touchpad_click() {
        assert_eq!(fallback_evdev_button(0x0001_0130), Some(Button::South));
        assert_eq!(fallback_evdev_button(0x0001_0131), Some(Button::East));
        assert_eq!(fallback_evdev_button(0x0001_0133), Some(Button::North));
        assert_eq!(fallback_evdev_button(0x0001_0134), Some(Button::West));
        assert_eq!(fallback_evdev_button(0x0001_013a), Some(Button::Select));
        assert_eq!(fallback_evdev_button(0x0001_013b), Some(Button::Start));
        assert_eq!(fallback_evdev_button(0x0001_0220), Some(Button::DPadUp));
        assert_eq!(fallback_evdev_button(0x0001_0223), Some(Button::DPadRight));
        // Touchpad click (`BTN_LEFT` = 0x110) must NOT map to a standard gamepad button.
        assert_eq!(fallback_evdev_button(0x0001_0110), None);
        // Non-EV_KEY events (e.g. EV_ABS = 0x03) are ignored.
        assert_eq!(fallback_evdev_button(0x0003_0130), None);
    }

    #[test]
    fn dpad_axes_to_direction_resolves_cardinal_hat_axes() {
        assert_eq!(dpad_axes_to_direction(0.0, 1.0), Some(Direction::Up));
        assert_eq!(dpad_axes_to_direction(0.0, -1.0), Some(Direction::Down));
        assert_eq!(dpad_axes_to_direction(-1.0, 0.0), Some(Direction::Left));
        assert_eq!(dpad_axes_to_direction(1.0, 0.0), Some(Direction::Right));
        assert_eq!(dpad_axes_to_direction(0.0, 0.0), None);
    }
}
