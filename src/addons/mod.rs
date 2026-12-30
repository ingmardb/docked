//! GitHub addon installation, update, uninstall, and launch management.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

const MAX_LAUNCH_STDERR_BYTES: usize = 4096;

use crate::addons::manifest::AddonManifest;
use crate::error::AddonError;

pub mod manifest;
pub mod service;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// An installed addon discovered under the local addons directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledAddon {
    /// Validated `addon.toml` metadata.
    pub manifest: AddonManifest,
    /// Absolute directory where the addon repository is installed.
    pub dir: PathBuf,
    /// Optional validated icon file path if configured and present on disk.
    pub icon_path: Option<PathBuf>,
}

/// Resolves the default local addons directory (`<data_dir>/docked/addons`).
///
/// Respects `XDG_DATA_HOME` when set and non-empty, otherwise falls back to
/// `dirs::data_local_dir()`. If the new `docked/addons` directory does not exist yet while a
/// legacy `game-launcher/addons` directory exists, it is migrated once automatically.
///
/// # Errors
///
/// Returns [`AddonError::DataDirUnavailable`] if no local data directory can be resolved.
pub fn default_addons_dir() -> Result<PathBuf, AddonError> {
    let base_dir = std::env::var_os("XDG_DATA_HOME")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::data_local_dir)
        .ok_or(AddonError::DataDirUnavailable)?;

    let target = base_dir.join("docked").join("addons");
    if !target.exists() {
        let legacy = base_dir.join("game-launcher").join("addons");
        if legacy.is_dir() {
            if let Some(parent) = target.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Err(err) = fs::rename(&legacy, &target) {
                tracing::debug!(
                    "Could not move legacy addons dir {} -> {}: {err}",
                    legacy.display(),
                    target.display()
                );
            }
        }
    }

    Ok(target)
}

/// Normalizes a GitHub repository input (`owner/repo` or `https://github.com/owner/repo[.git]`)
/// into a canonical `https://github.com/<owner>/<repo>.git` clone URL.
///
/// # Errors
///
/// Returns [`AddonError::InvalidGitHubUrl`] if `input` is malformed, points to a non-GitHub host,
/// or contains disallowed characters.
pub fn normalize_github_url(input: &str) -> Result<String, AddonError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(AddonError::InvalidGitHubUrl(trimmed.to_owned()));
    }

    let path_part = if let Some(rest) = trimmed.strip_prefix("https://github.com/") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("https://www.github.com/") {
        rest
    } else if trimmed.contains("://") || trimmed.starts_with("git@") {
        return Err(AddonError::InvalidGitHubUrl(trimmed.to_owned()));
    } else {
        trimmed
    };

    let cleaned = path_part.trim_end_matches('/');
    let mut parts = cleaned.split('/');
    let Some(owner) = parts.next() else {
        return Err(AddonError::InvalidGitHubUrl(trimmed.to_owned()));
    };
    let Some(raw_repo) = parts.next() else {
        return Err(AddonError::InvalidGitHubUrl(trimmed.to_owned()));
    };
    if parts.next().is_some() {
        return Err(AddonError::InvalidGitHubUrl(trimmed.to_owned()));
    }

    let repo = raw_repo.strip_suffix(".git").unwrap_or(raw_repo);
    if !is_valid_github_segment(owner) || !is_valid_github_segment(repo) {
        return Err(AddonError::InvalidGitHubUrl(trimmed.to_owned()));
    }

    Ok(format!("https://github.com/{owner}/{repo}.git"))
}

fn is_valid_github_segment(segment: &str) -> bool {
    if segment.is_empty() || segment == "." || segment == ".." || segment.contains("..") {
        return false;
    }
    segment
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.')
}

/// Scans `addons_dir` for valid installed addon subdirectories containing `addon.toml`.
///
/// Corrupt or incomplete subdirectories are logged and skipped rather than failing the entire scan.
///
/// # Errors
///
/// Returns [`AddonError::Io`] if reading `addons_dir` fails.
pub fn scan_installed_addons(addons_dir: &Path) -> Result<Vec<InstalledAddon>, AddonError> {
    if !addons_dir.exists() {
        return Ok(Vec::new());
    }

    let mut installed = Vec::new();
    for entry_res in fs::read_dir(addons_dir)? {
        let Ok(entry) = entry_res else {
            continue;
        };
        let dir = entry.path();
        let is_hidden_staging = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with('.'));
        if is_hidden_staging || !dir.is_dir() {
            continue;
        }

        match load_installed_addon(&dir) {
            Ok(addon) => installed.push(addon),
            Err(err) => {
                tracing::warn!("Skipping invalid addon at {}: {err}", dir.display());
            }
        }
    }

    installed.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
    Ok(installed)
}

/// Loads a single [`InstalledAddon`] from `dir`.
///
/// # Errors
///
/// Returns an [`AddonError`] if `addon.toml` is missing or invalid.
pub fn load_installed_addon(dir: &Path) -> Result<InstalledAddon, AddonError> {
    let manifest = AddonManifest::load_from_dir(dir)?;
    let icon_path = manifest.resolve_icon_path(dir)?;
    Ok(InstalledAddon {
        manifest,
        dir: dir.to_path_buf(),
        icon_path,
    })
}

/// RAII helper that removes a staging directory unless disarmed after a successful move.
struct StagingDirGuard {
    path: Option<PathBuf>,
}

impl StagingDirGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

/// Clones a GitHub addon repository, validates `addon.toml`, moves it into `addons_dir/<id>`,
/// and runs its optional `install_cmd`.
///
/// # Errors
///
/// Returns [`AddonError`] on invalid URL, git failure, invalid manifest, duplicate ID, or failed
/// `install_cmd`. Staging/partial directories are cleaned up automatically on failure.
pub async fn install_from_github<F>(
    addons_dir: &Path,
    raw_url: &str,
    mut on_progress: F,
) -> Result<InstalledAddon, AddonError>
where
    F: FnMut(String),
{
    let clone_url = normalize_github_url(raw_url)?;
    tokio::fs::create_dir_all(addons_dir).await?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let staging_dir = addons_dir.join(format!(".staging-{nonce}"));
    let mut staging_guard = StagingDirGuard::new(staging_dir.clone());

    on_progress(format!("Cloning {clone_url}..."));
    run_git(
        &[
            "clone",
            "--depth",
            "1",
            "--",
            &clone_url,
            &staging_dir.to_string_lossy(),
        ],
        addons_dir,
    )
    .await?;

    on_progress("Validating addon.toml...".to_owned());
    let manifest = AddonManifest::load_from_dir(&staging_dir)?;

    let target_dir = addons_dir.join(&manifest.id);
    if target_dir.exists() {
        return Err(AddonError::AlreadyInstalled(manifest.id));
    }

    tokio::fs::rename(&staging_dir, &target_dir).await?;
    staging_guard.disarm();

    if let Some(install_cmd) = manifest.install_cmd.as_deref()
        && !install_cmd.trim().is_empty()
    {
        on_progress(format!("Running install script for {}...", manifest.name));
        if let Err(err) = run_shell_command("install", install_cmd, &target_dir, true).await {
            let _ = tokio::fs::remove_dir_all(&target_dir).await;
            return Err(err);
        }
    }

    load_installed_addon(&target_dir)
}

/// Updates an installed addon via `git pull --ff-only`, re-parses `addon.toml`, and re-runs
/// `install_cmd` if the manifest version changed.
///
/// # Errors
///
/// Returns [`AddonError`] if `git pull`, manifest validation, or `install_cmd` fails.
pub async fn update_addon<F>(
    addon: &InstalledAddon,
    mut on_progress: F,
) -> Result<InstalledAddon, AddonError>
where
    F: FnMut(String),
{
    let previous_version = addon.manifest.version.clone();
    on_progress(format!("Updating {}...", addon.manifest.name));
    run_git(&["pull", "--ff-only"], &addon.dir).await?;

    let updated = load_installed_addon(&addon.dir)?;
    if updated.manifest.version != previous_version
        && let Some(install_cmd) = updated.manifest.install_cmd.as_deref()
        && !install_cmd.trim().is_empty()
    {
        on_progress(format!(
            "Running install script for {} v{}...",
            updated.manifest.name, updated.manifest.version
        ));
        run_shell_command("install", install_cmd, &updated.dir, true).await?;
    }

    Ok(updated)
}

/// Runs an addon's optional `uninstall_cmd` and removes its directory from disk.
///
/// # Errors
///
/// Returns [`AddonError`] if `uninstall_cmd` fails or the directory cannot be removed.
pub async fn uninstall_addon(addon: &InstalledAddon) -> Result<(), AddonError> {
    if let Some(uninstall_cmd) = addon.manifest.uninstall_cmd.as_deref()
        && !uninstall_cmd.trim().is_empty()
    {
        run_shell_command("uninstall", uninstall_cmd, &addon.dir, true).await?;
    }

    if addon.dir.exists() {
        tokio::fs::remove_dir_all(&addon.dir).await?;
    }
    Ok(())
}

/// Launches an installed addon's `launch_cmd` in its installation directory.
///
/// Stdout is discarded and stderr is capped to a small rolling tail buffer so long-running
/// addons (such as emulators or browsers) never accumulate unbounded log output in RAM.
///
/// # Errors
///
/// Returns [`AddonError::HookFailed`] or [`AddonError::Io`] if execution fails.
pub async fn launch_addon(addon: &InstalledAddon) -> Result<(), AddonError> {
    let mut cmd = build_shell_command(&addon.manifest.launch_cmd, &addon.dir, false);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;

    let stderr_pipe = child.stderr.take();
    let (status, stderr_tail) = tokio::join!(child.wait(), async move {
        match stderr_pipe {
            Some(pipe) => read_bounded_tail(pipe, MAX_LAUNCH_STDERR_BYTES).await,
            None => Vec::new(),
        }
    });
    let status = status?;

    if !status.success() {
        let stderr = capture_output(&stderr_tail, &[]);
        return Err(AddonError::HookFailed {
            stage: "launch".to_owned(),
            code: status.code(),
            stderr,
        });
    }

    Ok(())
}

async fn read_bounded_tail<R: AsyncRead + Unpin>(mut reader: R, max_bytes: usize) -> Vec<u8> {
    let mut ring = VecDeque::with_capacity(max_bytes);
    let mut chunk = [0_u8; 1024];

    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        let slice = &chunk[..n];
        if slice.len() >= max_bytes {
            ring.clear();
            ring.extend(&slice[slice.len() - max_bytes..]);
        } else {
            let overflow = (ring.len() + slice.len()).saturating_sub(max_bytes);
            if overflow > 0 {
                ring.drain(..overflow);
            }
            ring.extend(slice);
        }
    }

    ring.into()
}

fn build_shell_command(command_str: &str, working_dir: &Path, hide_window: bool) -> Command {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", command_str]);
        if hide_window {
            c.creation_flags(CREATE_NO_WINDOW);
        }
        c
    };

    #[cfg(not(windows))]
    let mut cmd = {
        let _ = hide_window;
        let mut c = Command::new("sh");
        c.args(["-c", command_str]);
        c
    };

    cmd.current_dir(working_dir);
    cmd
}

async fn run_git(args: &[&str], working_dir: &Path) -> Result<(), AddonError> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(working_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let output = cmd.output().await?;
    if !output.status.success() {
        let stderr = capture_output(&output.stderr, &output.stdout);
        return Err(AddonError::GitFailed {
            command: args.join(" "),
            stderr,
        });
    }
    Ok(())
}

async fn run_shell_command(
    stage: &str,
    command_str: &str,
    working_dir: &Path,
    hide_window: bool,
) -> Result<(), AddonError> {
    let mut cmd = build_shell_command(command_str, working_dir, hide_window);

    let output = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await?;

    if !output.status.success() {
        let stderr = capture_output(&output.stderr, &output.stdout);
        return Err(AddonError::HookFailed {
            stage: stage.to_owned(),
            code: output.status.code(),
            stderr,
        });
    }

    Ok(())
}

fn capture_output(stderr: &[u8], stdout: &[u8]) -> String {
    let err_str = String::from_utf8_lossy(stderr).trim().to_owned();
    if !err_str.is_empty() {
        return err_str;
    }
    let out_str = String::from_utf8_lossy(stdout).trim().to_owned();
    if !out_str.is_empty() {
        return out_str;
    }
    "unknown error".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_github_url_accepts_shorthand_and_full_https() {
        assert_eq!(
            normalize_github_url("user/steamlink-addon").unwrap(),
            "https://github.com/user/steamlink-addon.git"
        );
        assert_eq!(
            normalize_github_url("https://github.com/user/steamlink-addon").unwrap(),
            "https://github.com/user/steamlink-addon.git"
        );
        assert_eq!(
            normalize_github_url("https://github.com/user/steamlink-addon.git").unwrap(),
            "https://github.com/user/steamlink-addon.git"
        );
        assert_eq!(
            normalize_github_url("https://github.com/user/repo/").unwrap(),
            "https://github.com/user/repo.git"
        );
    }

    #[test]
    fn normalize_github_url_rejects_non_github_and_malformed_inputs() {
        assert!(matches!(
            normalize_github_url("https://gitlab.com/user/repo"),
            Err(AddonError::InvalidGitHubUrl(_))
        ));
        assert!(matches!(
            normalize_github_url("http://github.com/user/repo"),
            Err(AddonError::InvalidGitHubUrl(_))
        ));
        assert!(matches!(
            normalize_github_url("just-one-segment"),
            Err(AddonError::InvalidGitHubUrl(_))
        ));
        assert!(matches!(
            normalize_github_url("../evil/repo"),
            Err(AddonError::InvalidGitHubUrl(_))
        ));
    }

    #[test]
    fn scan_installed_addons_loads_valid_addons_and_skips_invalid() {
        let unique = format!(
            "docked-addons-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let good_dir = root.join("steam-link");
        let bad_dir = root.join("broken");
        let staging_dir = root.join(".staging-123");

        fs::create_dir_all(&good_dir).unwrap();
        fs::create_dir_all(&bad_dir).unwrap();
        fs::create_dir_all(&staging_dir).unwrap();

        fs::write(
            good_dir.join("addon.toml"),
            "id = \"steam-link\"\nname = \"Steam Link\"\nversion = \"1.0.0\"\nlaunch_cmd = \"steamlink\"\n",
        )
        .unwrap();
        fs::write(bad_dir.join("addon.toml"), "invalid = [").unwrap();

        let scanned = scan_installed_addons(&root).unwrap();
        let _ = fs::remove_dir_all(&root);

        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].manifest.id, "steam-link");
    }
}
