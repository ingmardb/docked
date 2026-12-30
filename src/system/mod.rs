//! Native Linux system settings wrappers (`nmcli`, `bluetoothctl`, `wlr-randr`, `brightnessctl`,
//! `wpctl`, `systemctl`, and `/sys/class/power_supply/`).

use crate::error::SystemError;

pub mod audio;
pub mod bluetooth;
pub mod controller_hw;
pub mod display;
pub mod locale;
pub mod nettest;
pub mod power;
pub mod service;
pub mod ssh;
pub mod updater;
pub mod wifi;

/// Represents the outcome of querying a Linux system utility, distinguishing missing/unsupported
/// environments from runtime command errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolResult<T> {
    /// Tool succeeded and produced data.
    Available(T),
    /// Tool is not installed or the launcher is running on a non-Linux platform.
    Unavailable(String),
    /// Tool was found but returned a runtime error.
    Error(String),
}

impl<T> ToolResult<T> {
    /// Converts a `Result<T, SystemError>` into a [`ToolResult`].
    #[must_use]
    pub fn from_system_result(result: Result<T, SystemError>) -> Self {
        match result {
            Ok(value) => Self::Available(value),
            Err(SystemError::Unavailable(msg)) => Self::Unavailable(msg),
            Err(err) => Self::Error(err.to_string()),
        }
    }
}

/// Runs a Linux CLI utility asynchronously, degrading cleanly to [`SystemError::Unavailable`] on
/// non-Linux targets or when the binary is not installed.
///
/// # Errors
///
/// Returns [`SystemError::Unavailable`], [`SystemError::CommandFailed`], or [`SystemError::Io`].
pub(crate) async fn run_linux_command(program: &str, args: &[&str]) -> Result<String, SystemError> {
    run_linux_command_timeout(program, args, std::time::Duration::from_secs(20)).await
}

/// Formats a CLI invocation for error diagnostics while redacting sensitive arguments
/// (such as Wi-Fi passwords following `password`, `--password`, or `-p`).
#[must_use]
pub fn format_redacted_command(program: &str, args: &[&str]) -> String {
    let mut out = String::from(program);
    let mut redact_next = false;
    for &arg in args {
        out.push(' ');
        if redact_next {
            out.push_str("***");
            redact_next = false;
            continue;
        }
        if arg.eq_ignore_ascii_case("password")
            || arg == "--password"
            || arg == "-p"
            || arg.to_ascii_lowercase().starts_with("authorization:")
        {
            if arg.to_ascii_lowercase().starts_with("authorization:") {
                out.push_str("Authorization: ***");
            } else {
                out.push_str(arg);
                redact_next = true;
            }
        } else if let Some((prefix, _)) = arg.split_once("password=") {
            out.push_str(prefix);
            out.push_str("password=***");
        } else {
            out.push_str(arg);
        }
    }
    out
}

/// Runs a Linux CLI utility asynchronously with an explicit timeout so hung system tools (such as
/// a stalled Wi-Fi rescan) never block forever.
///
/// # Errors
///
/// Returns [`SystemError::Unavailable`], [`SystemError::CommandFailed`], or [`SystemError::Io`].
pub(crate) async fn run_linux_command_timeout(
    program: &str,
    args: &[&str],
    timeout: std::time::Duration,
) -> Result<String, SystemError> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (args, timeout);
        Err(SystemError::Unavailable(format!(
            "'{program}' is only available on Linux"
        )))
    }

    #[cfg(target_os = "linux")]
    {
        use std::io::ErrorKind;
        use std::process::Stdio;
        use tokio::process::Command;

        let fut = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output();

        let output = tokio::time::timeout(timeout, fut)
            .await
            .map_err(|_| SystemError::CommandFailed {
                command: format_redacted_command(program, args),
                stderr: format!("timed out after {}s", timeout.as_secs()),
            })?
            .map_err(|err| {
                if err.kind() == ErrorKind::NotFound {
                    SystemError::Unavailable(format!("'{program}' is not installed"))
                } else {
                    SystemError::Io(err)
                }
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let msg = if stderr.is_empty() {
                String::from_utf8_lossy(&output.stdout).trim().to_owned()
            } else {
                stderr
            };
            return Err(SystemError::CommandFailed {
                command: format_redacted_command(program, args),
                stderr: if msg.is_empty() {
                    "command exited with non-zero status".to_owned()
                } else {
                    msg
                },
            });
        }

        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_redacted_command_never_exposes_wifi_passwords_or_tokens() {
        let cmd = format_redacted_command(
            "nmcli",
            &[
                "dev",
                "wifi",
                "connect",
                "Home5G",
                "password",
                "SuperSecret123!",
            ],
        );
        assert!(!cmd.contains("SuperSecret123!"));
        assert_eq!(cmd, "nmcli dev wifi connect Home5G password ***");

        let auth = format_redacted_command(
            "curl",
            &[
                "-H",
                "Authorization: Bearer secret_tok",
                "https://example.com",
            ],
        );
        assert!(!auth.contains("secret_tok"));
    }
}
