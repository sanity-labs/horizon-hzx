use crate::error::{HzxError, Result};

#[cfg(target_os = "macos")]
const SERVICE_NAME: &str = "hzx";

#[cfg(target_os = "macos")]
pub fn is_supported() -> bool {
    true
}

#[cfg(not(target_os = "macos"))]
pub fn is_supported() -> bool {
    false
}

#[cfg(target_os = "macos")]
pub fn get_token(profile: &str) -> Result<Option<String>> {
    let entry = keyring::Entry::new(SERVICE_NAME, profile)
        .map_err(|e| HzxError::config(format!("keychain init failed: {e}")))?;
    match entry.get_password() {
        Ok(pw) => Ok(Some(pw)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(HzxError::config(format!(
            "failed to read token from macOS Keychain for profile '{profile}': {e}"
        ))),
    }
}

#[cfg(not(target_os = "macos"))]
pub fn get_token(_profile: &str) -> Result<Option<String>> {
    Ok(None)
}

#[cfg(target_os = "macos")]
pub fn set_token(profile: &str, token: &str) -> Result<()> {
    let entry = keyring::Entry::new(SERVICE_NAME, profile)
        .map_err(|e| HzxError::config(format!("keychain init failed: {e}")))?;
    entry.set_password(token).map_err(|e| {
        HzxError::config(format!(
            "failed to store token in macOS Keychain for profile '{profile}': {e}"
        ))
        .with_hint("You can fall back to the file store with `--store file`.")
    })
}

#[cfg(not(target_os = "macos"))]
pub fn set_token(_profile: &str, _token: &str) -> Result<()> {
    Err(
        HzxError::config("keychain storage is only supported on macOS")
            .with_hint("Use `--store file` or set `HZX_TOKEN`."),
    )
}

#[cfg(target_os = "macos")]
pub fn delete_token(profile: &str) -> Result<bool> {
    let entry = keyring::Entry::new(SERVICE_NAME, profile)
        .map_err(|e| HzxError::config(format!("keychain init failed: {e}")))?;
    match entry.delete_credential() {
        Ok(()) => Ok(true),
        Err(keyring::Error::NoEntry) => Ok(false),
        Err(e) => Err(HzxError::config(format!(
            "failed to delete token from macOS Keychain for profile '{profile}': {e}"
        ))),
    }
}

#[cfg(not(target_os = "macos"))]
pub fn delete_token(_profile: &str) -> Result<bool> {
    Ok(false)
}
