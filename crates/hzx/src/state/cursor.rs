use crate::error::{HzxError, Result};
use crate::state::lock::{FileLock, DEFAULT_LOCK_TIMEOUT};
use crate::state::paths::{atomic_write_0600, AppPaths};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

pub const MAX_SEEN_IDS: usize = 10_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CursorState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_hash: Option<String>,
    #[serde(default)]
    pub seen: Vec<String>,
    #[serde(default)]
    pub updated_at: String,
}

impl CursorState {
    pub fn contains(&self, id: &str) -> bool {
        self.seen.iter().any(|s| s == id)
    }

    pub fn seen_set(&self) -> HashSet<String> {
        self.seen.iter().cloned().collect()
    }

    pub fn record_seen(&mut self, ids: impl IntoIterator<Item = String>) {
        let mut present: HashSet<String> = self.seen.iter().cloned().collect();
        for id in ids {
            if present.insert(id.clone()) {
                self.seen.push(id);
            }
        }
        if self.seen.len() > MAX_SEEN_IDS {
            let excess = self.seen.len() - MAX_SEEN_IDS;
            self.seen.drain(0..excess);
        }
        self.updated_at = Timestamp::now().to_string();
    }

    pub fn set_baseline_hash(&mut self, hash: String) {
        self.baseline_hash = Some(hash);
        self.updated_at = Timestamp::now().to_string();
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CursorSummary {
    pub space: String,
    pub key: String,
    pub seen_count: usize,
    pub has_baseline: bool,
    pub updated_at: String,
}

pub fn sha256_hex(input: &[u8]) -> String {
    let digest = Sha256::digest(input);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Default cursor key: `sha256(origin, space, command, mode_flags)[:16]`.
pub fn default_cursor_key(origin: &str, space: &str, command: &str, mode_flags: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(origin.as_bytes());
    hasher.update(b"\0");
    hasher.update(space.as_bytes());
    hasher.update(b"\0");
    hasher.update(command.as_bytes());
    hasher.update(b"\0");
    hasher.update(mode_flags.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn lock_cursor(path: &Path, key: &str) -> Result<FileLock> {
    FileLock::acquire(path, DEFAULT_LOCK_TIMEOUT, || {
        HzxError::new(
            crate::error::ErrorCode::SessionBusy,
            format!("timed out waiting for lock on cursor '{key}'"),
        )
    })
}

pub fn load_cursor(path: &Path) -> Result<Option<CursorState>> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(path).map_err(|e| {
        HzxError::config(format!(
            "failed to read cursor file {}: {e}",
            path.display()
        ))
    })?;
    let state = serde_json::from_str(&raw).map_err(|e| {
        HzxError::bad_data(format!("corrupted cursor file {}: {e}", path.display()))
    })?;
    Ok(Some(state))
}

pub fn save_cursor(path: &Path, state: &CursorState) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|e| HzxError::internal(format!("failed to serialize cursor: {e}")))?;
    atomic_write_0600(path, &bytes)
}

pub fn remove_cursor(path: &Path) -> Result<bool> {
    let lock_path = FileLock::lock_path_for(path);
    let existed = path.exists();
    if existed {
        fs::remove_file(path).map_err(|e| {
            HzxError::internal(format!("failed to remove cursor {}: {e}", path.display()))
        })?;
    }
    let _ = fs::remove_file(lock_path);
    Ok(existed)
}

pub fn list_cursors(
    paths: &AppPaths,
    profile: &str,
    space_filter: Option<&str>,
) -> Result<Vec<CursorSummary>> {
    let profile_dir = paths.cursors_dir().join(profile);
    if !profile_dir.exists() {
        return Ok(Vec::new());
    }

    let mut spaces = Vec::new();
    if let Some(sp) = space_filter {
        let dir = paths.cursor_space_dir(profile, sp)?;
        if dir.exists() {
            spaces.push((sp.to_string(), dir));
        }
    } else {
        for entry in fs::read_dir(&profile_dir).map_err(|e| {
            HzxError::internal(format!(
                "failed to read cursors dir {}: {e}",
                profile_dir.display()
            ))
        })? {
            let entry = entry.map_err(|e| HzxError::internal(format!("dir entry error: {e}")))?;
            if entry.path().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    spaces.push((name.to_string(), entry.path()));
                }
            }
        }
    }

    let mut results = Vec::new();
    for (space, dir) in spaces {
        for entry in fs::read_dir(&dir)
            .map_err(|e| HzxError::internal(format!("failed to read {}: {e}", dir.display())))?
        {
            let entry = entry.map_err(|e| HzxError::internal(format!("dir entry error: {e}")))?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if let Ok(Some(state)) = load_cursor(&path) {
                results.push(CursorSummary {
                    space: space.clone(),
                    key: stem.to_string(),
                    seen_count: state.seen.len(),
                    has_baseline: state.baseline_hash.is_some(),
                    updated_at: state.updated_at,
                });
            }
        }
    }
    results.sort_by(|a, b| a.space.cmp(&b.space).then_with(|| a.key.cmp(&b.key)));
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_caps_seen_at_10k() {
        let mut c = CursorState::default();
        c.record_seen((0..10_050).map(|i| format!("id-{i}")));
        assert_eq!(c.seen.len(), MAX_SEEN_IDS);
        assert!(!c.contains("id-0"));
        assert!(!c.contains("id-49"));
        assert!(c.contains("id-50"));
        assert!(c.contains("id-10049"));
    }
}
