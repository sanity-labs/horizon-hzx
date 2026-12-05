use crate::error::{HzxError, Result};
use etcetera::base_strategy::{BaseStrategy, Xdg};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

#[derive(Debug, Clone)]
pub struct AppPaths {
    config_dir: PathBuf,
    state_dir: PathBuf,
    cache_dir: PathBuf,
}

impl AppPaths {
    pub fn discover() -> Result<Self> {
        let xdg = Xdg::new()
            .map_err(|e| HzxError::config(format!("could not determine XDG directories: {e}")))?;
        let config_dir = xdg.config_dir().join("hzx");
        let state_dir = xdg
            .state_dir()
            .unwrap_or_else(|| xdg.data_dir())
            .join("hzx");
        let cache_dir = xdg.cache_dir().join("hzx");
        Ok(Self {
            config_dir,
            state_dir,
            cache_dir,
        })
    }

    pub fn from_roots(config_root: PathBuf, state_root: PathBuf, cache_root: PathBuf) -> Self {
        Self {
            config_dir: config_root.join("hzx"),
            state_dir: state_root.join("hzx"),
            cache_dir: cache_root.join("hzx"),
        }
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn credentials_file(&self) -> PathBuf {
        self.config_dir.join("credentials.toml")
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.state_dir.join("sessions")
    }

    pub fn session_space_dir(&self, profile: &str, space: &str) -> Result<PathBuf> {
        validate_segment(profile, "profile")?;
        validate_segment(space, "space")?;
        Ok(self.sessions_dir().join(profile).join(space))
    }

    pub fn session_file(&self, profile: &str, space: &str, name: &str) -> Result<PathBuf> {
        validate_segment(name, "session")?;
        Ok(self
            .session_space_dir(profile, space)?
            .join(format!("{name}.json")))
    }

    pub fn cursors_dir(&self) -> PathBuf {
        self.state_dir.join("cursors")
    }

    pub fn cursor_space_dir(&self, profile: &str, space: &str) -> Result<PathBuf> {
        validate_segment(profile, "profile")?;
        validate_segment(space, "space")?;
        Ok(self.cursors_dir().join(profile).join(space))
    }

    pub fn cursor_file(&self, profile: &str, space: &str, key: &str) -> Result<PathBuf> {
        validate_segment(key, "cursor")?;
        Ok(self
            .cursor_space_dir(profile, space)?
            .join(format!("{key}.json")))
    }

    pub fn spaces_cache_file(&self, profile: &str) -> Result<PathBuf> {
        validate_segment(profile, "profile")?;
        Ok(self.cache_dir.join(format!("spaces-{profile}.json")))
    }
}

pub fn validate_segment(seg: &str, label: &str) -> Result<()> {
    if seg.is_empty()
        || seg == "."
        || seg == ".."
        || seg.contains('/')
        || seg.contains('\\')
        || seg.contains('\0')
    {
        return Err(HzxError::usage(format!(
            "invalid {label} name '{seg}': must not be empty or contain path separators"
        )));
    }
    Ok(())
}

pub fn ensure_dir_0700(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    let mut dirs_to_chmod = Vec::new();
    #[cfg(unix)]
    {
        // Only walk ancestors up to the enclosing `hzx` app directory so we never chmod
        // shared XDG root dirs like ~/.config or ~/.local/state.
        let mut chain = Vec::new();
        let mut cur = Some(dir);
        let mut found_hzx = false;
        while let Some(p) = cur {
            chain.push(p.to_path_buf());
            if p.file_name().and_then(|n| n.to_str()) == Some("hzx") {
                found_hzx = true;
                break;
            }
            cur = p.parent().filter(|parent| !parent.as_os_str().is_empty());
        }
        if found_hzx {
            dirs_to_chmod = chain;
        } else {
            dirs_to_chmod.push(dir.to_path_buf());
        }
    }

    fs::create_dir_all(dir).map_err(|e| {
        HzxError::config(format!("failed to create directory {}: {e}", dir.display()))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::Permissions::from_mode(0o700);
        for d in dirs_to_chmod {
            let _ = fs::set_permissions(&d, mode.clone());
        }
    }
    Ok(())
}

pub fn atomic_write_0600(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| HzxError::internal(format!("path has no parent: {}", path.display())))?;
    ensure_dir_0700(parent)?;

    let mut tmp = NamedTempFile::new_in(parent).map_err(|e| {
        HzxError::internal(format!(
            "failed to create temp file in {}: {e}",
            parent.display()
        ))
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o600)).map_err(|e| {
            HzxError::internal(format!("failed to set 0600 permissions on temp file: {e}"))
        })?;
    }

    tmp.write_all(bytes)
        .map_err(|e| HzxError::internal(format!("failed to write {}: {e}", path.display())))?;
    tmp.as_file()
        .sync_all()
        .map_err(|e| HzxError::internal(format!("failed to sync {}: {e}", path.display())))?;

    tmp.persist(path)
        .map_err(|e| HzxError::internal(format!("failed to persist {}: {e}", path.display())))?;
    Ok(())
}
