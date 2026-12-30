//! `OpenSSH` server (`ssh.service`) status inspection and root-safe toggle/install wrapper.

use crate::error::SystemError;
#[cfg(target_os = "linux")]
use crate::system::run_linux_command_timeout;

/// Path to the root-owned SSH management helper installed by `scripts/install.sh`.
pub const SSH_HELPER_PATH: &str = "/usr/local/libexec/docked-ssh";

/// Current installation and service state of the `OpenSSH` server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SshStatus {
    /// Whether `openssh-server` (`sshd`) is installed on this system.
    pub installed: bool,
    /// Whether `ssh.service` / `sshd.service` is currently running.
    pub active: bool,
    /// Whether `ssh.service` / `sshd.service` is enabled to start on boot.
    pub enabled: bool,
}

impl SshStatus {
    /// Returns `true` when SSH remote access is currently active.
    #[must_use]
    pub const fn is_on(self) -> bool {
        self.active
    }
}

/// Parses `systemctl is-active` stdout into a boolean.
#[must_use]
pub fn parse_systemctl_is_active(stdout: &str) -> bool {
    stdout.trim().eq_ignore_ascii_case("active")
}

/// Parses `systemctl is-enabled` stdout into a boolean.
#[must_use]
pub fn parse_systemctl_is_enabled(stdout: &str) -> bool {
    matches!(
        stdout.trim().to_ascii_lowercase().as_str(),
        "enabled" | "enabled-runtime" | "static" | "alias"
    )
}

/// Queries whether `openssh-server` is installed, active, and enabled on Linux.
///
/// # Errors
///
/// Returns [`SystemError::Unavailable`] on non-Linux systems.
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        clippy::unused_async,
        reason = "queries systemd unit state asynchronously on Linux"
    )
)]
pub async fn get_status() -> Result<SshStatus, SystemError> {
    #[cfg(not(target_os = "linux"))]
    {
        Err(SystemError::Unavailable(
            "SSH server management is only available on Linux".to_owned(),
        ))
    }

    #[cfg(target_os = "linux")]
    {
        use std::path::Path;
        use std::time::Duration;

        let installed = Path::new("/usr/sbin/sshd").exists()
            || Path::new("/sbin/sshd").exists()
            || Path::new("/usr/bin/sshd").exists()
            || run_linux_command_timeout(
                "dpkg-query",
                &["-W", "-f=${Status}", "openssh-server"],
                Duration::from_secs(4),
            )
            .await
            .is_ok_and(|out| out.trim() == "install ok installed");

        if !installed {
            return Ok(SshStatus {
                installed: false,
                active: false,
                enabled: false,
            });
        }

        let mut active = false;
        let mut enabled = false;
        for unit in ["ssh.service", "sshd.service"] {
            if let Ok(out) =
                run_linux_command_timeout("systemctl", &["is-active", unit], Duration::from_secs(4))
                    .await
                && parse_systemctl_is_active(&out)
            {
                active = true;
            }
            if let Ok(out) = run_linux_command_timeout(
                "systemctl",
                &["is-enabled", unit],
                Duration::from_secs(4),
            )
            .await
                && parse_systemctl_is_enabled(&out)
            {
                enabled = true;
            }
        }

        Ok(SshStatus {
            installed: true,
            active,
            enabled,
        })
    }
}

/// Enables (installing `openssh-server` first if missing) or disables the SSH server via the
/// root-safe `/usr/local/libexec/docked-ssh` helper.
///
/// # Errors
///
/// Returns [`SystemError`] if not on Linux, the helper is not installed, or the action fails.
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        clippy::unused_async,
        reason = "executes sudo helper asynchronously on Linux"
    )
)]
pub async fn set_enabled(enable: bool) -> Result<SshStatus, SystemError> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = enable;
        Err(SystemError::Unavailable(
            "SSH server management is only available on Linux".to_owned(),
        ))
    }

    #[cfg(target_os = "linux")]
    {
        use std::path::Path;
        use std::time::Duration;

        if !Path::new(SSH_HELPER_PATH).exists() {
            return Err(SystemError::Unavailable(
                "SSH helper not installed — run an update or scripts/install.sh".to_owned(),
            ));
        }

        let action = if enable { "enable" } else { "disable" };
        // Allow up to 3 minutes when enabling so `apt-get install openssh-server` can complete.
        let timeout = if enable {
            Duration::from_secs(180)
        } else {
            Duration::from_secs(20)
        };
        let _ =
            run_linux_command_timeout("sudo", &["-n", SSH_HELPER_PATH, action], timeout).await?;
        get_status().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemctl_parsers_handle_active_and_enabled_states() {
        assert!(parse_systemctl_is_active("active\n"));
        assert!(!parse_systemctl_is_active("inactive\n"));
        assert!(!parse_systemctl_is_active("failed\n"));

        assert!(parse_systemctl_is_enabled("enabled\n"));
        assert!(parse_systemctl_is_enabled("static\n"));
        assert!(!parse_systemctl_is_enabled("disabled\n"));
        assert!(!parse_systemctl_is_enabled("masked\n"));
    }
}
