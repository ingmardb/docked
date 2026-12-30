//! Crate-level error types for Docked.

/// Top-level error type for library operations.
#[derive(Debug, thiserror::Error)]
pub enum LauncherError {
    /// Error originating from controller or input initialization.
    #[error("input error: {0}")]
    Input(#[from] InputError),

    /// Error originating from loading or saving launcher configuration.
    #[error("configuration error: {0}")]
    Config(#[from] ConfigError),

    /// Error originating from Moonlight CLI execution.
    #[error("Moonlight error: {0}")]
    Moonlight(#[from] MoonlightError),

    /// Error originating from Wake-on-LAN packet construction or delivery.
    #[error("Wake-on-LAN error: {0}")]
    Wol(#[from] WolError),

    /// Error originating from the GitHub addon manager.
    #[error("addon error: {0}")]
    Addon(#[from] AddonError),

    /// Error originating from Linux system settings utilities.
    #[error("system error: {0}")]
    System(#[from] SystemError),
}

/// Errors produced by the input and gamepad subsystem.
#[derive(Debug, thiserror::Error)]
pub enum InputError {
    /// Failed to initialize the `gilrs` gamepad backend.
    #[error("failed to initialize gamepad backend: {0}")]
    GamepadInit(String),
}

/// Errors produced when reading, parsing, or serializing configuration files.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// Unable to resolve the platform configuration directory.
    #[error("could not determine user configuration directory")]
    ConfigDirUnavailable,

    /// Filesystem I/O error while reading or writing configuration.
    #[error("configuration I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// TOML deserialization failure.
    #[error("failed to parse configuration TOML: {0}")]
    Parse(#[from] toml::de::Error),

    /// TOML serialization failure.
    #[error("failed to serialize configuration TOML: {0}")]
    Serialize(#[from] toml::ser::Error),
}

/// Errors produced by Wake-on-LAN MAC parsing or UDP broadcast transmission.
#[derive(Debug, thiserror::Error)]
pub enum WolError {
    /// MAC address string did not match `AA:BB:CC:DD:EE:FF` or `AA-BB-CC-DD-EE-FF`.
    #[error("invalid MAC address '{0}': expected 6 hex bytes separated by ':' or '-'")]
    InvalidMacAddress(String),

    /// Underlying UDP socket error while broadcasting the magic packet.
    #[error("Wake-on-LAN socket error: {0}")]
    Socket(#[from] std::io::Error),
}

/// Errors produced when running `moonlight` CLI subcommands.
#[derive(Debug, thiserror::Error)]
pub enum MoonlightError {
    /// The configured Moonlight binary could not be found on `PATH`.
    #[error("Moonlight binary '{0}' was not found on PATH")]
    BinaryNotFound(String),

    /// Failed to spawn the Moonlight child process.
    #[error("failed to spawn '{command}': {source}")]
    SpawnFailed {
        /// Command name or path that failed to spawn.
        command: String,
        /// Underlying OS spawn error.
        #[source]
        source: std::io::Error,
    },

    /// Moonlight exited with a non-zero exit code.
    #[error("'{command}' failed (exit {code:?}): {stderr}")]
    CommandFailed {
        /// Subcommand that failed (e.g. `moonlight list`).
        command: String,
        /// Process exit code, if available.
        code: Option<i32>,
        /// Captured stderr (or stdout fallback) message.
        stderr: String,
    },

    /// I/O error while reading child process pipes.
    #[error("Moonlight I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Operation was cancelled by the user (e.g. `[B]` during pairing).
    #[error("Moonlight operation was cancelled")]
    Cancelled,
}

/// Errors produced by the GitHub addon manager and `addon.toml` parser.
#[derive(Debug, thiserror::Error)]
pub enum AddonError {
    /// Unable to resolve the platform local data directory.
    #[error("could not determine user data directory for addons")]
    DataDirUnavailable,

    /// The `addon.toml` manifest failed validation.
    #[error("invalid addon manifest: {0}")]
    InvalidManifest(String),

    /// Addon ID is invalid or unsafe for filesystem storage.
    #[error("invalid addon id '{0}': must be lowercase alphanumeric with '-' or '_'")]
    InvalidId(String),

    /// Addon icon path is unsafe or has an unsupported extension.
    #[error("invalid addon icon path '{0}'")]
    InvalidIconPath(String),

    /// Provided repository string is not a valid GitHub repository URL or `owner/repo`.
    #[error(
        "invalid GitHub repository '{0}': expected 'owner/repo' or 'https://github.com/owner/repo'"
    )]
    InvalidGitHubUrl(String),

    /// Addon with the same ID is already installed.
    #[error("addon '{0}' is already installed")]
    AlreadyInstalled(String),

    /// Addon ID was not found among installed addons.
    #[error("addon '{0}' is not installed")]
    NotInstalled(String),

    /// A `git` subprocess failed.
    #[error("git '{command}' failed: {stderr}")]
    GitFailed {
        /// Git subcommand that failed.
        command: String,
        /// Captured stderr output.
        stderr: String,
    },

    /// An addon hook (`install_cmd`, `launch_cmd`, or `uninstall_cmd`) failed.
    #[error("addon {stage} failed (exit {code:?}): {stderr}")]
    HookFailed {
        /// Lifecycle stage (`install`, `launch`, or `uninstall`).
        stage: String,
        /// Process exit code, if available.
        code: Option<i32>,
        /// Captured stderr output.
        stderr: String,
    },

    /// Filesystem or process I/O error.
    #[error("addon I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// TOML deserialization failure for `addon.toml`.
    #[error("failed to parse addon.toml: {0}")]
    Parse(#[from] toml::de::Error),
}

/// Errors produced by native Linux system management wrappers.
#[derive(Debug, thiserror::Error)]
pub enum SystemError {
    /// Target platform is not Linux or the required CLI utility is not installed.
    #[error("{0}")]
    Unavailable(String),

    /// System CLI command exited with a non-zero status.
    #[error("'{command}' failed: {stderr}")]
    CommandFailed {
        /// Command invocation description.
        command: String,
        /// Captured stderr output.
        stderr: String,
    },

    /// Unexpected CLI output format.
    #[error("failed to parse system output: {0}")]
    ParseError(String),

    /// Underlying process or filesystem I/O error.
    #[error("system I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_error_displays_gamepad_init_message() {
        let err = InputError::GamepadInit("no evdev permissions".to_owned());
        assert_eq!(
            err.to_string(),
            "failed to initialize gamepad backend: no evdev permissions"
        );
    }

    #[test]
    fn launcher_error_wraps_input_error() {
        let err: LauncherError = InputError::GamepadInit("backend missing".to_owned()).into();
        assert_eq!(
            err.to_string(),
            "input error: failed to initialize gamepad backend: backend missing"
        );
    }

    #[test]
    fn config_error_wraps_io_error() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "missing file");
        let err: LauncherError = ConfigError::from(io_err).into();
        assert!(err.to_string().contains("missing file"));
    }

    #[test]
    fn wol_error_displays_invalid_mac_message() {
        let err = WolError::InvalidMacAddress("not-a-mac".to_owned());
        assert!(err.to_string().contains("not-a-mac"));
    }

    #[test]
    fn moonlight_error_displays_binary_not_found() {
        let err = MoonlightError::BinaryNotFound("moonlight".to_owned());
        assert_eq!(
            err.to_string(),
            "Moonlight binary 'moonlight' was not found on PATH"
        );
    }
}
