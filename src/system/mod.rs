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
pub mod resources;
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

/// Resolves the effective `XDG_RUNTIME_DIR` on Linux: returns the explicit environment variable
/// when set and non-empty, otherwise falls back to `/run/user/<euid>` when that directory exists.
#[must_use]
pub fn resolve_effective_xdg_runtime_dir() -> (Option<String>, bool) {
    if let Ok(val) = std::env::var("XDG_RUNTIME_DIR") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return (Some(trimmed.to_owned()), false);
        }
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::metadata("/proc/self") {
            let candidate = format!("/run/user/{}", meta.uid());
            if std::path::Path::new(&candidate).is_dir() {
                return (Some(candidate), true);
            }
        }
    }

    (None, false)
}

/// Raw captured output from a timeout-bounded Linux command execution (used by read-only
/// diagnostics that inspect exit status, stdout, and stderr without failing on non-zero exit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CapturedCommandOutput {
    pub(crate) success: bool,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

/// Runs a Linux CLI utility asynchronously with an explicit timeout and `/run/user/<euid>`
/// `XDG_RUNTIME_DIR` fallback, returning raw stdout/stderr/exit status even on non-zero exits.
///
/// # Errors
///
/// Returns [`SystemError::Unavailable`], [`SystemError::CommandFailed`] (on timeout), or
/// [`SystemError::Io`].
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        clippy::unused_async,
        reason = "async on Linux where it awaits tokio::process::Command"
    )
)]
pub(crate) async fn run_linux_command_capture(
    program: &str,
    args: &[&str],
    timeout: std::time::Duration,
) -> Result<CapturedCommandOutput, SystemError> {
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

        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let (Some(runtime_dir), true) = resolve_effective_xdg_runtime_dir() {
            cmd.env("XDG_RUNTIME_DIR", runtime_dir);
        }

        let output = tokio::time::timeout(timeout, cmd.output())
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

        Ok(CapturedCommandOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

/// Runs a Linux CLI utility asynchronously with an explicit timeout so hung system tools (such as
/// a stalled Wi-Fi rescan) never block forever.
///
/// Automatically falls back to `/run/user/<euid>` when `XDG_RUNTIME_DIR` is unset on Linux.
///
/// # Errors
///
/// Returns [`SystemError::Unavailable`], [`SystemError::CommandFailed`], or [`SystemError::Io`].
pub(crate) async fn run_linux_command_timeout(
    program: &str,
    args: &[&str],
    timeout: std::time::Duration,
) -> Result<String, SystemError> {
    let captured = run_linux_command_capture(program, args, timeout).await?;
    if !captured.success {
        let stderr = captured.stderr.trim();
        let msg = if stderr.is_empty() {
            captured.stdout.trim()
        } else {
            stderr
        };
        return Err(SystemError::CommandFailed {
            command: format_redacted_command(program, args),
            stderr: if msg.is_empty() {
                "command exited with non-zero status".to_owned()
            } else {
                msg.to_owned()
            },
        });
    }
    Ok(captured.stdout)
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
