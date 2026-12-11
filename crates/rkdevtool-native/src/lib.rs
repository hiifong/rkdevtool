//! Native host services shared by the desktop application, CLI and MCP server.
//! Hardware and filesystem resources live here; firmware rules remain in core.
mod connection;
pub mod disk;
#[cfg(target_os = "macos")]
mod disk_authopen;
#[cfg(not(target_os = "macos"))]
mod disk_helper;
mod disk_platform;
mod disk_zstd;
mod locks;
mod service;
pub mod source;
mod types;
pub mod usb;

#[cfg(not(target_os = "macos"))]
pub use disk_helper::run_disk_helper;
pub use rkdevtool_core::CancellationToken;
pub use service::{parse_storage, NativeService};
pub use types::*;

/// macOS authorizes a disk descriptor with authopen instead of launching a
/// privileged writer. Reject stale internal-worker invocations before the GUI.
#[cfg(target_os = "macos")]
pub fn run_disk_helper() -> Option<Result<()>> {
    (std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--internal-disk-helper")))
        .then(|| {
            Err(NativeError::new(
                "unsupported",
                "macOS disk access uses authopen",
            ))
        })
}
