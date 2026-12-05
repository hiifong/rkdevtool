//! Native host services shared by the desktop application, CLI and MCP server.
//! Hardware and filesystem resources live here; firmware rules remain in core.
mod connection;
mod legacy;
mod locks;
mod service;
pub mod source;
mod types;
pub mod usb;

pub use legacy::{LegacyAction, LegacyTool, LegacyToolInfo};
pub use rkdevtool_core::CancellationToken;
pub use service::{parse_storage, NativeService};
pub use types::*;
