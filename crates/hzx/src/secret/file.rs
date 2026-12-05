use crate::error::{HzxError, Result};
use crate::state::paths::atomic_write_0600;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Default, Serialize, Deserialize)]
struct CredentialsFile {
    #[serde(default)]
    profiles: BTreeMap<String, ProfileCredential>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ProfileCredential {
    token: String,
}

fn load_credentials(path: &Path) -> Result<CredentialsFile> {
    if !path.exists() {
        return Ok(CredentialsFile::default());
    }
    let raw = fs::read_to_string(path).map_err(|e| {
        HzxError::config(format!(
            "failed to read credentials file {}: {e}",
            path.display()
        ))
    })?;
    toml::from_str(&raw).map_err(|e| {
        HzxError::config(format!(
            "failed to parse credentials file {}: {e}",
            path.display()
        ))
    })
}

fn save_credentials(path: &Path, creds: &CredentialsFile) -> Result<()> {
    let serialized = toml::to_string_pretty(creds)
        .map_err(|e| HzxError::internal(format!("failed to serialize credentials: {e}")))?;
    atomic_write_0600(path, serialized.as_bytes())
}

pub fn get_token(path: &Path, profile: &str) -> Result<Option<String>> {
    let creds = load_credentials(path)?;
    Ok(creds.profiles.get(profile).map(|c| c.token.clone()))
}

pub fn set_token(path: &Path, profile: &str, token: &str) -> Result<()> {
    let mut creds = load_credentials(path)?;
    creds.profiles.insert(
        profile.to_string(),
        ProfileCredential {
            token: token.to_string(),
        },
    );
    save_credentials(path, &creds)
}

pub fn delete_token(path: &Path, profile: &str) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let mut creds = load_credentials(path)?;
    let removed = creds.profiles.remove(profile).is_some();
    if removed {
        save_credentials(path, &creds)?;
    }
    Ok(removed)
}
