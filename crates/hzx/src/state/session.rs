use crate::error::{HzxError, Result};
use crate::state::lock::{FileLock, DEFAULT_LOCK_TIMEOUT};
use crate::state::paths::{atomic_write_0600, AppPaths};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionState {
    pub cwd: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub updated_at: String,
}

impl SessionState {
    pub fn from_exec_result(cwd: String, mut env: BTreeMap<String, String>) -> Self {
        env.remove("?");
        Self {
            cwd,
            env,
            updated_at: Timestamp::now().to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionSummary {
    pub space: String,
    pub name: String,
    pub cwd: String,
    pub env_count: usize,
    pub updated_at: String,
}

pub fn lock_session(path: &Path, name: &str) -> Result<FileLock> {
    FileLock::acquire(path, DEFAULT_LOCK_TIMEOUT, || HzxError::session_busy(name))
}

pub fn load_session(path: &Path) -> Result<Option<SessionState>> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(path).map_err(|e| {
        HzxError::config(format!(
            "failed to read session file {}: {e}",
            path.display()
        ))
    })?;
    let state = serde_json::from_str(&raw).map_err(|e| {
        HzxError::bad_data(format!("corrupted session file {}: {e}", path.display()))
    })?;
    Ok(Some(state))
}

pub fn save_session(path: &Path, state: &SessionState) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|e| HzxError::internal(format!("failed to serialize session: {e}")))?;
    atomic_write_0600(path, &bytes)
}

pub fn remove_session(path: &Path) -> Result<bool> {
    let lock_path = FileLock::lock_path_for(path);
    let existed = path.exists();
    if existed {
        fs::remove_file(path).map_err(|e| {
            HzxError::internal(format!("failed to remove session {}: {e}", path.display()))
        })?;
    }
    let _ = fs::remove_file(lock_path);
    Ok(existed)
}

pub fn clear_sessions_in_space(paths: &AppPaths, profile: &str, space: &str) -> Result<usize> {
    let dir = paths.session_space_dir(profile, space)?;
    if !dir.exists() {
        return Ok(0);
    }
    let mut removed = 0usize;
    for entry in fs::read_dir(&dir).map_err(|e| {
        HzxError::internal(format!(
            "failed to read sessions dir {}: {e}",
            dir.display()
        ))
    })? {
        let entry = entry.map_err(|e| HzxError::internal(format!("dir entry error: {e}")))?;
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("json") && remove_session(&p)? {
            removed += 1;
        }
    }
    Ok(removed)
}

pub fn list_sessions(
    paths: &AppPaths,
    profile: &str,
    space_filter: Option<&str>,
) -> Result<Vec<SessionSummary>> {
    let profile_dir = paths.sessions_dir().join(profile);
    if !profile_dir.exists() {
        return Ok(Vec::new());
    }

    let mut spaces = Vec::new();
    if let Some(sp) = space_filter {
        let dir = paths.session_space_dir(profile, sp)?;
        if dir.exists() {
            spaces.push((sp.to_string(), dir));
        }
    } else {
        for entry in fs::read_dir(&profile_dir).map_err(|e| {
            HzxError::internal(format!(
                "failed to read sessions dir {}: {e}",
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
            if let Ok(Some(state)) = load_session(&path) {
                results.push(SessionSummary {
                    space: space.clone(),
                    name: stem.to_string(),
                    cwd: state.cwd,
                    env_count: state.env.len(),
                    updated_at: state.updated_at,
                });
            }
        }
    }
    results.sort_by(|a, b| a.space.cmp(&b.space).then_with(|| a.name.cmp(&b.name)));
    Ok(results)
}
