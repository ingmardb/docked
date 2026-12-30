//! Power actions (`systemctl`), runtime idle/sleep policy, `systemd-inhibit` lock, and Linux
//! battery reading (`/sys/class/power_supply/BAT*`).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::config::{LidCloseAction, PowerConfig};
use crate::error::SystemError;
use crate::system::run_linux_command;

/// Battery charge percentage and charging state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryInfo {
    /// Charge percentage (`0..=100`).
    pub percent: u8,
    /// `true` if the battery is actively charging.
    pub charging: bool,
}

/// System power actions executed via `systemctl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    /// Suspend to RAM (`systemctl suspend`).
    Suspend,
    /// Reboot the machine (`systemctl reboot`).
    Reboot,
    /// Power off the machine (`systemctl poweroff`).
    PowerOff,
}

impl PowerAction {
    /// Subcommand argument passed to `systemctl`.
    #[must_use]
    pub const fn systemctl_arg(self) -> &'static str {
        match self {
            Self::Suspend => "suspend",
            Self::Reboot => "reboot",
            Self::PowerOff => "poweroff",
        }
    }

    /// Human-readable label shown in the Power settings page.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Suspend => "Suspend",
            Self::Reboot => "Reboot",
            Self::PowerOff => "Power Off",
        }
    }
}

/// Parses `capacity` and `status` file contents from a `/sys/class/power_supply/BAT*` directory.
#[must_use]
pub fn parse_battery_info(capacity_raw: &str, status_raw: &str) -> Option<BatteryInfo> {
    let percent = capacity_raw.trim().parse::<u8>().ok()?.min(100);
    let charging = status_raw.trim().eq_ignore_ascii_case("Charging");
    Some(BatteryInfo { percent, charging })
}

/// Scans `root` (e.g. `/sys/class/power_supply`) for the first readable `BAT*` battery directory.
#[must_use]
pub fn discover_battery_dir(root: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("BAT") {
            continue;
        }
        let dir = entry.path();
        if dir.join("capacity").is_file() {
            return Some(dir);
        }
    }
    None
}

/// Discovers the host system's battery sysfs directory once on Linux (`None` on desktops/SBCs).
#[must_use]
pub fn discover_system_battery_dir() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        discover_battery_dir(Path::new("/sys/class/power_supply"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Asynchronously reads battery percentage and charging state from a previously discovered
/// `/sys/class/power_supply/BAT*` directory without re-scanning sysfs.
pub async fn read_battery_from_dir_async(dir: &Path) -> Option<BatteryInfo> {
    let capacity = tokio::fs::read_to_string(dir.join("capacity")).await.ok()?;
    let status = tokio::fs::read_to_string(dir.join("status"))
        .await
        .unwrap_or_default();
    parse_battery_info(&capacity, &status)
}

/// Scans `root` (e.g. `/sys/class/power_supply`) for the first readable `BAT*` battery directory.
#[must_use]
pub fn read_battery_from_dir(root: &Path) -> Option<BatteryInfo> {
    let dir = discover_battery_dir(root)?;
    let capacity = fs::read_to_string(dir.join("capacity")).ok()?;
    let status = fs::read_to_string(dir.join("status")).unwrap_or_default();
    parse_battery_info(&capacity, &status)
}

/// Reads the host system's battery status on Linux, returning `None` on desktops/SBCs/non-Linux.
#[must_use]
pub fn read_system_battery() -> Option<BatteryInfo> {
    #[cfg(target_os = "linux")]
    {
        read_battery_from_dir(Path::new("/sys/class/power_supply"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Action emitted by [`IdlePowerState::evaluate`] when an idle threshold elapses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleAction {
    /// Stay awake with display on.
    None,
    /// Blank or turn off the display.
    BlankScreen,
    /// Suspend the system to RAM.
    Sleep,
}

/// Deterministic idle timer tracking screen-off and auto-sleep thresholds.
#[derive(Debug, Clone, Copy)]
pub struct IdlePowerState {
    last_activity: Instant,
    screen_blanked: bool,
    sleep_triggered: bool,
}

impl IdlePowerState {
    /// Creates a new [`IdlePowerState`] anchored at `now`.
    #[must_use]
    pub const fn new(now: Instant) -> Self {
        Self {
            last_activity: now,
            screen_blanked: false,
            sleep_triggered: false,
        }
    }

    /// Returns whether the screen is currently blanked due to inactivity.
    #[must_use]
    pub const fn is_screen_blanked(&self) -> bool {
        self.screen_blanked
    }

    /// Records user input activity, returning `true` if the screen was blanked and should be
    /// restored immediately.
    pub fn record_activity(&mut self, now: Instant) -> bool {
        self.last_activity = now;
        self.sleep_triggered = false;
        let was_blanked = self.screen_blanked;
        self.screen_blanked = false;
        was_blanked
    }

    /// Evaluates idle thresholds at `now`.
    ///
    /// When `suppressed` is `true` (active Moonlight stream, update install, or Bluetooth
    /// pairing), refreshes `last_activity` and returns [`IdleAction::None`].
    pub fn evaluate(&mut self, now: Instant, config: PowerConfig, suppressed: bool) -> IdleAction {
        if suppressed {
            self.last_activity = now;
            self.sleep_triggered = false;
            return IdleAction::None;
        }

        let elapsed = now.saturating_duration_since(self.last_activity);

        if !self.sleep_triggered
            && let Some(sleep_after) = config.auto_sleep.as_duration()
            && elapsed >= sleep_after
        {
            self.sleep_triggered = true;
            return IdleAction::Sleep;
        }

        if !self.screen_blanked
            && let Some(blank_after) = config.screen_off.as_duration()
            && elapsed >= blank_after
        {
            self.screen_blanked = true;
            return IdleAction::BlankScreen;
        }

        IdleAction::None
    }

    /// Returns the duration until the next idle threshold (`ScreenOff` or `AutoSleep`), if any.
    #[must_use]
    pub fn time_until_next_event(
        &self,
        now: Instant,
        config: PowerConfig,
        suppressed: bool,
    ) -> Option<Duration> {
        if suppressed {
            return None;
        }
        let elapsed = now.saturating_duration_since(self.last_activity);
        let mut soonest: Option<Duration> = None;

        if !self.screen_blanked
            && let Some(blank_after) = config.screen_off.as_duration()
        {
            let rem = blank_after.saturating_sub(elapsed);
            soonest = Some(soonest.map_or(rem, |cur| cur.min(rem)));
        }
        if !self.sleep_triggered
            && let Some(sleep_after) = config.auto_sleep.as_duration()
        {
            let rem = sleep_after.saturating_sub(elapsed);
            soonest = Some(soonest.map_or(rem, |cur| cur.min(rem)));
        }
        soonest
    }
}

/// Returns the `--what=` argument for `systemd-inhibit` corresponding to `lid_close`.
#[must_use]
pub const fn inhibit_what_arg(lid_close: LidCloseAction) -> &'static str {
    match lid_close {
        LidCloseAction::DoNothing => "idle:handle-lid-switch",
        LidCloseAction::Suspend => "idle",
    }
}

/// Parses `/proc/acpi/button/lid/*/state` contents (`"state:      closed"` -> `true`).
#[must_use]
pub fn parse_lid_closed(contents: &str) -> bool {
    contents
        .to_ascii_lowercase()
        .split_whitespace()
        .any(|tok| tok == "closed")
}

/// Discovers the first `/proc/acpi/button/lid/*/state` file on Linux (`None` on SBCs/desktops).
#[must_use]
pub fn discover_system_lid_state_path() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let entries = fs::read_dir("/proc/acpi/button/lid").ok()?;
        for entry in entries.flatten() {
            let state_path = entry.path().join("state");
            if state_path.is_file() {
                return Some(state_path);
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Reads the laptop lid state synchronously from a previously discovered `state` file path.
#[must_use]
pub fn read_lid_closed_from_path(path: &Path) -> Option<bool> {
    let contents = fs::read_to_string(path).ok()?;
    Some(parse_lid_closed(&contents))
}

/// Reads the laptop lid state from `/proc/acpi/button/lid/*/state` on Linux (`None` if no lid).
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        clippy::unused_async,
        reason = "reads /proc/acpi/button/lid asynchronously on Linux"
    )
)]
pub async fn read_lid_closed() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        let mut entries = tokio::fs::read_dir("/proc/acpi/button/lid").await.ok()?;
        while let Ok(Some(entry)) = entries.next_entry().await {
            let state_path = entry.path().join("state");
            if let Ok(contents) = tokio::fs::read_to_string(state_path).await {
                return Some(parse_lid_closed(&contents));
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Holds a runtime `systemd-inhibit` child process on Linux so idle/lid-close policy applies
/// immediately without root or restarting `systemd-logind`.
#[derive(Default)]
pub struct InhibitorGuard {
    active_what: Option<&'static str>,
    #[cfg(target_os = "linux")]
    child: Option<tokio::process::Child>,
}

impl InhibitorGuard {
    /// Updates the held `systemd-inhibit` lock to match `lid_close`.
    pub async fn sync(&mut self, lid_close: LidCloseAction) {
        let desired = inhibit_what_arg(lid_close);
        if self.active_what == Some(desired) {
            return;
        }
        self.release().await;
        self.active_what = Some(desired);

        #[cfg(target_os = "linux")]
        {
            use std::process::Stdio;
            use tokio::process::Command;

            match Command::new("systemd-inhibit")
                .args([
                    "--what",
                    desired,
                    "--who",
                    "Docked",
                    "--why",
                    "Console kiosk power policy",
                    "--mode",
                    "block",
                    "sleep",
                    "infinity",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
            {
                Ok(child) => self.child = Some(child),
                Err(err) => {
                    tracing::debug!("systemd-inhibit unavailable ({desired}): {err}");
                }
            }
        }
    }

    /// Releases any active `systemd-inhibit` lock cleanly.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            clippy::unused_async,
            reason = "awaits child process termination on Linux"
        )
    )]
    pub async fn release(&mut self) {
        self.active_what = None;
        #[cfg(target_os = "linux")]
        if let Some(mut child) = self.child.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

/// Executes a [`PowerAction`] via `systemctl`.
///
/// # Errors
///
/// Returns [`SystemError`] if `systemctl` is unavailable or fails.
pub async fn execute_power_action(action: PowerAction) -> Result<(), SystemError> {
    let _ = run_linux_command("systemctl", &[action.systemctl_arg()]).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn read_battery_from_dir_parses_bat0_and_handles_missing_dir() {
        let unique = format!(
            "docked-bat-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        assert_eq!(read_battery_from_dir(&root), None);

        let bat0 = root.join("BAT0");
        fs::create_dir_all(&bat0).unwrap();
        fs::write(bat0.join("capacity"), "78\n").unwrap();
        fs::write(bat0.join("status"), "Charging\n").unwrap();

        let info = read_battery_from_dir(&root);
        let _ = fs::remove_dir_all(&root);

        assert_eq!(
            info,
            Some(BatteryInfo {
                percent: 78,
                charging: true,
            })
        );
    }

    #[test]
    fn idle_power_defaults_to_never_and_suppresses_during_streams() {
        use crate::config::{AutoSleepTimeout, ScreenOffTimeout};

        let t0 = Instant::now();
        let mut idle = IdlePowerState::new(t0);

        // Default config (Never / Never) stays awake indefinitely.
        assert_eq!(
            idle.evaluate(
                t0 + Duration::from_secs(7200),
                PowerConfig::default(),
                false
            ),
            IdleAction::None
        );

        let cfg = PowerConfig {
            auto_sleep: AutoSleepTimeout::Min15,
            screen_off: ScreenOffTimeout::Min5,
            lid_close: LidCloseAction::DoNothing,
        };

        // Suppressed during streaming/update/BT pairing resets the timer.
        assert_eq!(
            idle.evaluate(t0 + Duration::from_secs(1000), cfg, true),
            IdleAction::None
        );
        // 1 minute after suppression ends: still awake.
        assert_eq!(
            idle.evaluate(t0 + Duration::from_secs(1060), cfg, false),
            IdleAction::None
        );
        // 5 minutes after suppression ends: blanks screen once.
        assert_eq!(
            idle.evaluate(t0 + Duration::from_secs(1300), cfg, false),
            IdleAction::BlankScreen
        );
        assert!(idle.is_screen_blanked());
        assert_eq!(
            idle.evaluate(t0 + Duration::from_secs(1310), cfg, false),
            IdleAction::None
        );
        // 15 minutes after suppression ends: triggers sleep.
        assert_eq!(
            idle.evaluate(t0 + Duration::from_secs(1900), cfg, false),
            IdleAction::Sleep
        );
        // User activity restores screen.
        assert!(idle.record_activity(t0 + Duration::from_secs(1905)));
        assert!(!idle.is_screen_blanked());
    }

    #[test]
    fn inhibit_what_arg_and_lid_parser_behave_as_expected() {
        assert_eq!(
            inhibit_what_arg(LidCloseAction::DoNothing),
            "idle:handle-lid-switch"
        );
        assert_eq!(inhibit_what_arg(LidCloseAction::Suspend), "idle");
        assert!(parse_lid_closed("state:      closed\n"));
        assert!(!parse_lid_closed("state:      open\n"));
    }
}
