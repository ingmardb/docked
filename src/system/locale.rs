//! System language (`localectl`) and country/region (`timedatectl` + `iw reg set`) helpers.

use crate::config::{AppLanguage, CountryRegion};
use crate::error::SystemError;
use crate::system::run_linux_command;

/// Applies the selected [`AppLanguage`] to the Linux system locale via `localectl` when non-Auto.
///
/// # Errors
///
/// Returns [`SystemError`] if `localectl` is unavailable or fails.
pub async fn apply_language(lang: AppLanguage) -> Result<String, SystemError> {
    let Some(locale) = lang.locale_code() else {
        return Ok("Language: Auto (System)".to_owned());
    };
    let arg = format!("LANG={locale}");
    let _ = run_linux_command("localectl", &["set-locale", &arg]).await?;
    Ok(format!("Language set to {}", lang.label()))
}

/// Applies the selected [`CountryRegion`] timezone (`timedatectl`) and best-effort Wi-Fi
/// regulatory domain (`iw reg set`) on Linux.
///
/// # Errors
///
/// Returns [`SystemError`] if `timedatectl` fails or is unavailable.
pub async fn apply_country_region(country: CountryRegion) -> Result<String, SystemError> {
    let Some(tz) = country.timezone() else {
        return Ok("Country / Region: Auto (System)".to_owned());
    };
    let _ = run_linux_command("timedatectl", &["set-timezone", tz]).await?;
    if let Some(code) = country.country_code() {
        let _ = run_linux_command("iw", &["reg", "set", code]).await;
    }
    Ok(format!("Country / Region set to {}", country.label()))
}
