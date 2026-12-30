//! Non-blocking GitHub release update checker and root-safe kiosk self-updater client.

use std::fmt::Write as _;

use crate::error::SystemError;

/// Non-zero exit code used to signal `cage@.service` (`Restart=on-failure`) to relaunch the
/// newly installed binary after an update without starting `getty@tty1.service`.
pub const RESTART_EXIT_CODE: i32 = 75;

/// Default GitHub `owner/repo` queried for release updates.
pub const DEFAULT_UPDATE_REPO: &str = "ingmardb/docked";

/// Path to the root-owned self-update helper installed by `scripts/install.sh`.
pub const UPDATE_HELPER_PATH: &str = "/usr/local/libexec/docked-update";

/// Parsed `major.minor.patch` semantic version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    /// Major version component.
    pub major: u32,
    /// Minor version component.
    pub minor: u32,
    /// Patch version component.
    pub patch: u32,
}

impl SemVer {
    /// Parses a version string such as `"v0.1.2"` or `"0.1.2"` (ignoring pre-release suffixes).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let stripped = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let core = stripped.split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u32>().ok()?;
        let minor = parts.next()?.parse::<u32>().ok()?;
        let patch = parts.next()?.parse::<u32>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    /// Formats the canonical `vMAJOR.MINOR.PATCH` tag string.
    #[must_use]
    pub fn to_tag(self) -> String {
        let mut out = String::with_capacity(12);
        let _ = write!(out, "v{}.{}.{}", self.major, self.minor, self.patch);
        out
    }
}

/// Returns the compiled crate version (`env!("CARGO_PKG_VERSION")`) as [`SemVer`].
#[must_use]
pub fn current_version() -> SemVer {
    SemVer::parse(env!("CARGO_PKG_VERSION")).unwrap_or(SemVer {
        major: 0,
        minor: 1,
        patch: 0,
    })
}

/// Validates that a release tag strictly matches `v<digits>.<digits>.<digits>` before passing
/// it to the privileged helper script.
#[must_use]
pub fn is_valid_release_tag(tag: &str) -> bool {
    let Some(rest) = tag.strip_prefix('v') else {
        return false;
    };
    let mut parts = rest.split('.');
    let Some(major) = parts.next() else {
        return false;
    };
    let Some(minor) = parts.next() else {
        return false;
    };
    let Some(patch) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    [major, minor, patch]
        .iter()
        .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Metadata for an available GitHub release update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// Release tag name (e.g. `"v0.2.0"`).
    pub tag: String,
    /// Parsed semantic version of [`Self::tag`].
    pub version: SemVer,
    /// Concise release notes body (trimmed and capped for 10-foot display).
    pub notes: String,
}

/// Parses `tag_name` and `body` from GitHub's `/releases/latest` JSON payload without requiring
/// a JSON crate.
///
/// # Errors
///
/// Returns [`SystemError::ParseError`] if `tag_name` is missing or not valid semver.
pub fn parse_latest_release_json(json: &str) -> Result<ReleaseInfo, SystemError> {
    let tag = extract_json_string(json, "tag_name").ok_or_else(|| {
        SystemError::ParseError("missing 'tag_name' in GitHub response".to_owned())
    })?;
    let version = SemVer::parse(&tag)
        .ok_or_else(|| SystemError::ParseError(format!("invalid release tag '{tag}'")))?;
    let raw_body = extract_json_string(json, "body").unwrap_or_default();
    let notes = summarize_release_notes(&raw_body);
    Ok(ReleaseInfo {
        tag,
        version,
        notes,
    })
}

fn summarize_release_notes(raw: &str) -> String {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        lines.push(trimmed);
        if lines.len() >= 6 {
            break;
        }
    }
    let joined = lines.join("\n");
    if joined.chars().count() > 360 {
        let truncated: String = joined.chars().take(357).collect();
        format!("{truncated}...")
    } else if joined.is_empty() {
        "Includes the latest improvements and fixes.".to_owned()
    } else {
        joined
    }
}

fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut search_from = 0;

    while let Some(pos) = json[search_from..].find(&needle) {
        let after_key = search_from + pos + needle.len();
        let rest = json[after_key..].trim_start();
        let Some(after_colon) = rest.strip_prefix(':') else {
            search_from = after_key;
            continue;
        };
        let value_start = after_colon.trim_start();
        let mut chars = value_start.strip_prefix('"').map(str::chars)?;

        let mut out = String::new();
        while let Some(ch) = chars.next() {
            match ch {
                '"' => return Some(out),
                '\\' => {
                    let escaped = chars.next()?;
                    match escaped {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let mut hex = String::with_capacity(4);
                            for _ in 0..4 {
                                hex.push(chars.next()?);
                            }
                            if let Ok(code) = u32::from_str_radix(&hex, 16)
                                && let Some(decoded) = char::from_u32(code)
                            {
                                out.push(decoded);
                            }
                        }
                        other => out.push(other),
                    }
                }
                other => out.push(other),
            }
        }
        return None;
    }

    None
}

fn is_valid_github_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    if name.contains('/') {
        return false;
    }
    [owner, name].iter().all(|seg| {
        !seg.is_empty()
            && *seg != "."
            && *seg != ".."
            && !seg.starts_with('-')
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    })
}

/// Queries GitHub Releases API asynchronously using `curl` (no TLS crates needed).
///
/// # Errors
///
/// Returns [`SystemError`] if `repo` is malformed, `curl` is missing, offline, or the response
/// cannot be parsed.
pub async fn check_latest_release(repo: &str) -> Result<ReleaseInfo, SystemError> {
    use std::io::ErrorKind;
    use std::process::Stdio;
    use tokio::process::Command;

    if !is_valid_github_repo(repo) {
        return Err(SystemError::ParseError(format!(
            "invalid GitHub repository '{repo}'"
        )));
    }

    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "8",
            "-H",
            "Accept: application/vnd.github+json",
            "--",
            &url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                SystemError::Unavailable("'curl' is not installed".to_owned())
            } else {
                SystemError::Io(err)
            }
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(SystemError::CommandFailed {
            command: format!("curl {url}"),
            stderr: if stderr.is_empty() {
                "failed to reach GitHub Releases API".to_owned()
            } else {
                stderr
            },
        });
    }

    let body = String::from_utf8_lossy(&output.stdout);
    parse_latest_release_json(&body)
}

/// Invokes the root-safe `/usr/local/libexec/docked-update <tag>` helper via `sudo -n`,
/// forwarding live stage progress updates (`Downloading update...`, `Verifying checksum...`,
/// `Installing & restarting...`) to `on_progress`.
///
/// # Errors
///
/// Returns [`SystemError`] if the tag is invalid, the helper is missing, or installation fails.
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        clippy::unused_async,
        reason = "streams sudo self-update helper output asynchronously on Linux"
    )
)]
pub async fn run_self_update<F>(tag: &str, mut on_progress: F) -> Result<(), SystemError>
where
    F: FnMut(String),
{
    if !is_valid_release_tag(tag) {
        return Err(SystemError::ParseError(format!(
            "refusing invalid release tag '{tag}'"
        )));
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = &mut on_progress;
        Err(SystemError::Unavailable(
            "Self-update is only available on Linux kiosk installations".to_owned(),
        ))
    }

    #[cfg(target_os = "linux")]
    {
        use std::io::ErrorKind;
        use std::path::Path;
        use std::process::Stdio;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
        use tokio::process::Command;

        if !Path::new(UPDATE_HELPER_PATH).exists() {
            return Err(SystemError::Unavailable(
                "Self-update helper not installed — re-run scripts/install.sh".to_owned(),
            ));
        }

        on_progress("Downloading update...".to_owned());

        let mut child = Command::new("sudo")
            .args(["-n", UPDATE_HELPER_PATH, tag])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| {
                if err.kind() == ErrorKind::NotFound {
                    SystemError::Unavailable("'sudo' is not installed".to_owned())
                } else {
                    SystemError::Io(err)
                }
            })?;

        let stderr_handle = child.stderr.take().map(|mut err_pipe| {
            tokio::spawn(async move {
                let mut buf = String::new();
                let _ = err_pipe.read_to_string(&mut buf).await;
                buf
            })
        });

        if let Some(stdout) = child.stdout.take() {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                match trimmed {
                    "STAGE:DOWNLOADING" => on_progress("Downloading update...".to_owned()),
                    "STAGE:VERIFYING" => on_progress("Verifying checksum...".to_owned()),
                    "STAGE:INSTALLING" => on_progress("Installing update...".to_owned()),
                    "STAGE:UPDATING_SYSTEM" => {
                        on_progress("Installing dependencies & system config...".to_owned());
                    }
                    "STAGE:INSTALLED" => on_progress("Update installed!".to_owned()),
                    "STAGE:RESTARTING" => on_progress("Finishing update...".to_owned()),
                    _ => {}
                }
            }
        }

        let status = child.wait().await.map_err(SystemError::Io)?;
        let stderr = match stderr_handle {
            Some(handle) => handle.await.unwrap_or_default(),
            None => String::new(),
        };

        if !status.success() {
            let msg = stderr.trim();
            return Err(SystemError::CommandFailed {
                command: format!("sudo -n {UPDATE_HELPER_PATH} {tag}"),
                stderr: if msg.is_empty() {
                    format!("update helper exited with status {status}")
                } else {
                    msg.to_owned()
                },
            });
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parses_and_compares_versions() {
        let v1 = SemVer::parse("v0.1.0").unwrap();
        let v2 = SemVer::parse("0.1.2").unwrap();
        let v3 = SemVer::parse("v0.2.0-beta.1").unwrap();
        assert!(v2 > v1);
        assert!(v3 > v2);
        assert_eq!(v2.to_tag(), "v0.1.2");
        assert!(SemVer::parse("not-a-version").is_none());
    }

    #[test]
    fn valid_release_tag_rejects_injection_and_malformed_tags() {
        assert!(is_valid_release_tag("v0.1.2"));
        assert!(is_valid_release_tag("v12.34.56"));
        assert!(!is_valid_release_tag("0.1.2"));
        assert!(!is_valid_release_tag("v0.1.2; rm -rf /"));
        assert!(!is_valid_release_tag("v0.1.2/../../evil"));
        assert!(!is_valid_release_tag("v0.1"));
    }

    #[test]
    fn parse_latest_release_json_extracts_tag_and_unescapes_body() {
        let sample = r###"{
            "url": "https://api.github.com/repos/ingmardb/docked/releases/123",
            "tag_name": "v0.2.0",
            "name": "v0.2.0",
            "body": "## What's Changed\r\n- Live Bluetooth discovery\n- \"Controller Tester\" mode"
        }"###;

        let info = parse_latest_release_json(sample).unwrap();
        assert_eq!(info.tag, "v0.2.0");
        assert_eq!(
            info.version,
            SemVer {
                major: 0,
                minor: 2,
                patch: 0
            }
        );
        assert!(info.notes.contains("Live Bluetooth discovery"));
        assert!(info.notes.contains("\"Controller Tester\" mode"));
    }
}
