//! Operating-system locks coordinate independent CLI, desktop and MCP processes.

use crate::{NativeError, Result};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::path::Path;

pub struct DeviceLock {
    _file: File,
}

impl DeviceLock {
    pub fn acquire(root: &Path, identity: &str) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        let name = format!("{:x}.lock", Sha256::digest(identity.as_bytes()));
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join(name))?;
        file.try_lock().map_err(|error| {
            NativeError::new(
                "device_busy",
                format!("Device {identity} is already in use by another process: {error}"),
            )
        })?;
        Ok(Self { _file: file })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_lock_is_exclusive_and_released_on_drop() {
        let root = tempfile::tempdir().unwrap();
        let lock = DeviceLock::acquire(root.path(), "board-a").unwrap();
        assert_eq!(
            DeviceLock::acquire(root.path(), "board-a")
                .err()
                .unwrap()
                .code,
            "device_busy"
        );
        assert!(DeviceLock::acquire(root.path(), "board-b").is_ok());
        drop(lock);
        assert!(DeviceLock::acquire(root.path(), "board-a").is_ok());
    }
}
