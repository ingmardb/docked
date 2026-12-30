//! Versioned `addon.toml` manifest schema and strict path/field validation.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::AddonError;

/// Current supported `addon.toml` schema version.
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

/// Filename expected at the root of every addon repository.
pub const MANIFEST_FILENAME: &str = "addon.toml";

const fn default_schema_version() -> u32 {
    CURRENT_SCHEMA_VERSION
}

/// Parsed and validated representation of an addon repository's `addon.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonManifest {
    /// Manifest schema version (defaults to `1`).
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Unique slug-safe identifier used as the installation directory name.
    pub id: String,
    /// Human-readable display name shown on the library tile.
    pub name: String,
    /// Semantic or display version string.
    pub version: String,
    /// Short description shown in the Addons sidebar.
    #[serde(default)]
    pub description: String,
    /// Author or maintainer name.
    #[serde(default)]
    pub author: String,
    /// Optional relative path to a PNG/JPG icon inside the addon repository.
    #[serde(default)]
    pub icon: Option<String>,
    /// Optional shell command/script executed after cloning or updating.
    #[serde(default)]
    pub install_cmd: Option<String>,
    /// Required shell command executed when the user launches the addon tile.
    pub launch_cmd: String,
    /// Optional cleanup command executed prior to removing the addon directory.
    #[serde(default)]
    pub uninstall_cmd: Option<String>,
    /// Optional list of supported target platforms (e.g. `linux-x86_64`, `linux-aarch64`).
    /// Empty means all platforms are supported.
    #[serde(default)]
    pub platforms: Vec<String>,
}

impl AddonManifest {
    /// Parses and validates an `addon.toml` string.
    ///
    /// # Errors
    ///
    /// Returns [`AddonError::Parse`], [`AddonError::InvalidManifest`], [`AddonError::InvalidId`],
    /// or [`AddonError::InvalidIconPath`] if the manifest is malformed or unsafe.
    pub fn parse_str(input: &str) -> Result<Self, AddonError> {
        let manifest: Self = toml::from_str(input)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Loads and validates `<dir>/addon.toml`.
    ///
    /// # Errors
    ///
    /// Returns [`AddonError::Io`] if `addon.toml` cannot be read, or a validation/parse error.
    pub fn load_from_dir(dir: &Path) -> Result<Self, AddonError> {
        let path = dir.join(MANIFEST_FILENAME);
        let raw = fs::read_to_string(path)?;
        Self::parse_str(&raw)
    }

    /// Validates all required fields, slug safety, and icon path safety.
    ///
    /// # Errors
    ///
    /// Returns an [`AddonError`] variant describing the first validation failure.
    pub fn validate(&self) -> Result<(), AddonError> {
        if self.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(AddonError::InvalidManifest(format!(
                "unsupported schema_version {} (expected {CURRENT_SCHEMA_VERSION})",
                self.schema_version
            )));
        }

        validate_addon_id(&self.id)?;

        if self.name.trim().is_empty() {
            return Err(AddonError::InvalidManifest(
                "field 'name' cannot be empty".to_owned(),
            ));
        }
        if self.version.trim().is_empty() {
            return Err(AddonError::InvalidManifest(
                "field 'version' cannot be empty".to_owned(),
            ));
        }
        if self.launch_cmd.trim().is_empty() {
            return Err(AddonError::InvalidManifest(
                "field 'launch_cmd' cannot be empty".to_owned(),
            ));
        }

        if let Some(icon) = self.icon.as_deref() {
            validate_icon_relative_path(icon)?;
        }

        Ok(())
    }

    /// Resolves and verifies that the optional icon path stays strictly inside `addon_dir`.
    ///
    /// Returns `Ok(None)` if no icon is configured or if the file does not exist on disk.
    ///
    /// # Errors
    ///
    /// Returns [`AddonError::InvalidIconPath`] if the path escapes `addon_dir` (including via
    /// symlinks) or has an unsupported extension.
    pub fn resolve_icon_path(&self, addon_dir: &Path) -> Result<Option<PathBuf>, AddonError> {
        let Some(rel) = self.icon.as_deref() else {
            return Ok(None);
        };
        validate_icon_relative_path(rel)?;

        let candidate = addon_dir.join(rel);
        if !candidate.is_file() {
            return Ok(None);
        }

        let canonical_root = fs::canonicalize(addon_dir)?;
        let canonical_icon = fs::canonicalize(&candidate)?;
        if !canonical_icon.starts_with(&canonical_root) {
            return Err(AddonError::InvalidIconPath(rel.to_owned()));
        }

        Ok(Some(canonical_icon))
    }

    /// Returns `true` if `platforms` is empty or contains the current `os-arch` tag.
    #[must_use]
    pub fn supports_current_platform(&self) -> bool {
        if self.platforms.is_empty() {
            return true;
        }
        let current = current_platform_tag();
        self.platforms
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&current))
    }
}

/// Returns the current runtime platform tag (e.g. `linux-x86_64`, `linux-aarch64`, `windows-x86_64`).
#[must_use]
pub fn current_platform_tag() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Validates that an addon `id` is a safe filesystem slug (`[a-z0-9][a-z0-9_-]{0,63}`).
///
/// # Errors
///
/// Returns [`AddonError::InvalidId`] if `id` is empty, too long, contains path separators or
/// traversal sequences, or uses disallowed characters.
pub fn validate_addon_id(id: &str) -> Result<(), AddonError> {
    if id.is_empty() || id.len() > 64 {
        return Err(AddonError::InvalidId(id.to_owned()));
    }

    let mut chars = id.chars();
    let first_ok = chars
        .next()
        .is_some_and(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit());
    let rest_ok =
        chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_');

    if !first_ok || !rest_ok {
        return Err(AddonError::InvalidId(id.to_owned()));
    }

    Ok(())
}

/// Validates that an icon path is a relative PNG/JPG path without traversal components.
///
/// # Errors
///
/// Returns [`AddonError::InvalidIconPath`] if `rel` is absolute, contains `..` or backslashes, or
/// does not end with `.png`, `.jpg`, or `.jpeg`.
pub fn validate_icon_relative_path(rel: &str) -> Result<(), AddonError> {
    let trimmed = rel.trim();
    if trimmed.is_empty() || trimmed.contains('\\') {
        return Err(AddonError::InvalidIconPath(rel.to_owned()));
    }

    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Err(AddonError::InvalidIconPath(rel.to_owned()));
    }

    for component in path.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AddonError::InvalidIconPath(rel.to_owned()));
            }
        }
    }

    let ext_ok = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("png")
                || ext.eq_ignore_ascii_case("jpg")
                || ext.eq_ignore_ascii_case("jpeg")
        });

    if !ext_ok {
        return Err(AddonError::InvalidIconPath(rel.to_owned()));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_MANIFEST: &str = r#"
schema_version = 1
id = "steam-link"
name = "Steam Link"
version = "1.0.0"
description = "Stream games from Steam"
author = "Community"
icon = "assets/icon.png"
install_cmd = "./install.sh"
launch_cmd = "./launch.sh"
uninstall_cmd = "./uninstall.sh"
platforms = ["linux-x86_64", "linux-aarch64"]
"#;

    #[test]
    fn parse_str_accepts_full_valid_manifest() {
        let manifest = AddonManifest::parse_str(VALID_MANIFEST).unwrap();
        assert_eq!(manifest.id, "steam-link");
        assert_eq!(manifest.name, "Steam Link");
        assert_eq!(manifest.schema_version, 1);
        assert_eq!(manifest.icon.as_deref(), Some("assets/icon.png"));
        assert_eq!(manifest.platforms.len(), 2);
    }

    #[test]
    fn parse_str_defaults_schema_version_and_optional_fields() {
        let minimal = r#"
id = "retroarch"
name = "RetroArch"
version = "1.19.1"
launch_cmd = "retroarch"
"#;
        let manifest = AddonManifest::parse_str(minimal).unwrap();
        assert_eq!(manifest.schema_version, CURRENT_SCHEMA_VERSION);
        assert!(manifest.supports_current_platform());
        assert!(manifest.install_cmd.is_none());
    }

    #[test]
    fn rejects_path_traversal_addon_id() {
        let bad = r#"
id = "../evil"
name = "Evil"
version = "1.0.0"
launch_cmd = "true"
"#;
        let err = AddonManifest::parse_str(bad).unwrap_err();
        assert!(matches!(err, AddonError::InvalidId(_)));
    }

    #[test]
    fn rejects_icon_path_traversal_and_unsupported_extensions() {
        assert!(matches!(
            validate_icon_relative_path("../secret.png"),
            Err(AddonError::InvalidIconPath(_))
        ));
        assert!(matches!(
            validate_icon_relative_path("/etc/icon.png"),
            Err(AddonError::InvalidIconPath(_))
        ));
        assert!(matches!(
            validate_icon_relative_path("icon.svg"),
            Err(AddonError::InvalidIconPath(_))
        ));
    }

    #[test]
    fn rejects_unsupported_schema_version() {
        let bad = r#"
schema_version = 99
id = "future"
name = "Future"
version = "1.0.0"
launch_cmd = "true"
"#;
        let err = AddonManifest::parse_str(bad).unwrap_err();
        assert!(matches!(err, AddonError::InvalidManifest(_)));
    }
}
