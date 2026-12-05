//! Operating-system locks coordinate independent CLI, desktop and MCP processes.

use crate::{NativeError, Result};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::path::Path;

pub struct DeviceLock {
    file: File,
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
        Ok(Self { file })
    }
}

impl Drop for DeviceLock {
    fn drop(&mut self) {
        // Closing this descriptor alone may leave the lock held by descriptors
        // briefly inherited by a concurrently spawned process before exec.
        let _ = self.file.unlock();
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
        DeviceLock::acquire(root.path(), "board-a").unwrap();
    }

    #[test]
    fn inherited_file_handles_do_not_extend_the_device_lock_lifetime() {
        let root = tempfile::tempdir().unwrap();
        let lock = DeviceLock::acquire(root.path(), "board-a").unwrap();
        // A concurrent process spawn can inherit the open file description
        // between fork and exec, even when the descriptor is close-on-exec.
        let inherited = lock.file.try_clone().unwrap();
        drop(lock);

        let next = DeviceLock::acquire(root.path(), "board-a").unwrap();
        drop(inherited);
        assert_eq!(
            DeviceLock::acquire(root.path(), "board-a")
                .err()
                .unwrap()
                .code,
            "device_busy"
        );
        drop(next);
        DeviceLock::acquire(root.path(), "board-a").unwrap();
    }

    #[test]
    fn device_lock_excludes_other_processes_until_its_owner_is_dropped() {
        let root = tempfile::tempdir().unwrap();
        let probe = |expected: &str| {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "locks::tests::device_lock_subprocess_probe"])
                .env("RKDEVTOOL_LOCK_PROBE_ROOT", root.path())
                .env("RKDEVTOOL_LOCK_PROBE_EXPECTED", expected)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "Lock probe failed: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        };
        let owner = DeviceLock::acquire(root.path(), "board-a").unwrap();
        probe("busy");
        drop(owner);
        probe("available");
    }

    #[test]
    fn device_lock_subprocess_probe() {
        // The parent test invokes this same executable with a private fixture;
        // ordinary test runs do not need a helper binary or a connected board.
        let Some(root) = std::env::var_os("RKDEVTOOL_LOCK_PROBE_ROOT") else {
            return;
        };
        let result = DeviceLock::acquire(Path::new(&root), "board-a");
        match std::env::var("RKDEVTOOL_LOCK_PROBE_EXPECTED").as_deref() {
            Ok("busy") => assert_eq!(result.err().unwrap().code, "device_busy"),
            Ok("available") => {
                result.unwrap();
            }
            expected => panic!("Unknown lock probe expectation: {expected:?}"),
        }
    }
}
