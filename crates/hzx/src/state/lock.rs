use crate::error::{HzxError, Result};
use crate::state::paths::ensure_dir_0700;
use fs4::{FileExt, TryLockError};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

pub const DEFAULT_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// Exclusive advisory lock on a sidecar `.lock` file.
/// Using a sidecar prevents atomic renames of the data file from breaking locking.
pub struct FileLock {
    file: File,
}

impl FileLock {
    pub fn lock_path_for(data_path: &Path) -> PathBuf {
        let mut p = data_path.as_os_str().to_os_string();
        p.push(".lock");
        PathBuf::from(p)
    }

    pub fn acquire(
        data_path: &Path,
        timeout: Duration,
        busy_err: impl Fn() -> HzxError,
    ) -> Result<Self> {
        let lock_path = Self::lock_path_for(data_path);
        if let Some(parent) = lock_path.parent() {
            ensure_dir_0700(parent)?;
        }

        let mut opts = OpenOptions::new();
        opts.create(true).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(&lock_path).map_err(|e| {
            HzxError::internal(format!(
                "failed to open lock file {}: {e}",
                lock_path.display()
            ))
        })?;

        let deadline = Instant::now() + timeout;
        loop {
            match FileExt::try_lock(&file) {
                Ok(()) => return Ok(Self { file }),
                Err(TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err(busy_err());
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                Err(TryLockError::Error(e)) => {
                    return Err(HzxError::internal(format!(
                        "failed to acquire lock {}: {e}",
                        lock_path.display()
                    )));
                }
            }
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn exclusive_lock_blocks_second_holder_until_timeout() {
        let dir = TempDir::new().unwrap();
        let data = dir.path().join("s.json");
        let _first = FileLock::acquire(&data, Duration::from_secs(1), || {
            HzxError::session_busy("s")
        })
        .unwrap();

        let err = FileLock::acquire(&data, Duration::from_millis(80), || {
            HzxError::session_busy("s")
        })
        .err()
        .expect("second lock must fail");
        assert_eq!(err.exit_code(), 75);
    }
}
