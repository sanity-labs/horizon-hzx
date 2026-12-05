pub mod command;
pub mod file;
pub mod keychain;
pub mod redact;

use crate::config::profile::{ProfileConfig, SecretStore};
use crate::error::{HzxError, Result};
use crate::state::paths::AppPaths;

#[derive(Debug, Clone)]
pub struct ResolvedToken {
    pub value: String,
    pub source: String,
}

pub fn default_store() -> SecretStore {
    if keychain::is_supported() {
        SecretStore::Keychain
    } else {
        SecretStore::File
    }
}

/// Resolve the active API token:
/// 1. `HZX_TOKEN` (env always wins)
/// 2. Profile `token_command` (argv, no shell)
/// 3. Configured store (keychain on macOS by default, file on Linux or when `--store file`)
pub fn resolve_token(
    env_token: Option<&str>,
    profile_name: &str,
    profile: Option<&ProfileConfig>,
    paths: &AppPaths,
) -> Result<ResolvedToken> {
    if let Some(tok) = env_token {
        let trimmed = tok.trim();
        if !trimmed.is_empty() {
            return Ok(ResolvedToken {
                value: trimmed.to_string(),
                source: "env:HZX_TOKEN".to_string(),
            });
        }
    }

    if let Some(prof) = profile {
        if let Some(cmd) = &prof.token_command {
            if !cmd.is_empty() {
                let tok = command::run_token_command(cmd)?;
                return Ok(ResolvedToken {
                    value: tok,
                    source: format!("token_command:{}", cmd[0]),
                });
            }
        }
    }

    let store = profile.and_then(|p| p.store).unwrap_or_else(default_store);

    match store {
        SecretStore::File => {
            if let Some(tok) = file::get_token(&paths.credentials_file(), profile_name)? {
                return Ok(ResolvedToken {
                    value: tok,
                    source: format!("file:{}", paths.credentials_file().display()),
                });
            }
        }
        SecretStore::Keychain => {
            let keychain_err = match keychain::get_token(profile_name) {
                Ok(Some(tok)) => {
                    return Ok(ResolvedToken {
                        value: tok,
                        source: format!("keychain:hzx/{profile_name}"),
                    });
                }
                Ok(None) => None,
                Err(e) => Some(e),
            };
            // Fallback check in file store in case user stored with --store file without updating config
            // or Keychain is unavailable (e.g., overridden HOME / headless session).
            if let Some(tok) = file::get_token(&paths.credentials_file(), profile_name)? {
                return Ok(ResolvedToken {
                    value: tok,
                    source: format!("file:{}", paths.credentials_file().display()),
                });
            }
            if let Some(e) = keychain_err {
                return Err(HzxError::auth_missing().with_hint(format!(
                    "Run `hzx auth login --store file` or set `HZX_TOKEN` (Keychain unavailable: {}).",
                    e.message
                )));
            }
        }
    }

    Err(HzxError::auth_missing())
}

pub fn store_token(
    store: SecretStore,
    profile_name: &str,
    token: &str,
    paths: &AppPaths,
) -> Result<String> {
    match store {
        SecretStore::Keychain => {
            keychain::set_token(profile_name, token)?;
            Ok(format!("keychain:hzx/{profile_name}"))
        }
        SecretStore::File => {
            let path = paths.credentials_file();
            file::set_token(&path, profile_name, token)?;
            Ok(format!("file:{}", path.display()))
        }
    }
}

pub fn delete_token(profile_name: &str, paths: &AppPaths) -> Result<Vec<String>> {
    let mut removed = Vec::new();
    if file::delete_token(&paths.credentials_file(), profile_name)? {
        removed.push(format!("file:{}", paths.credentials_file().display()));
    }
    if keychain::is_supported() {
        if let Ok(true) = keychain::delete_token(profile_name) {
            removed.push(format!("keychain:hzx/{profile_name}"));
        }
    }
    Ok(removed)
}
