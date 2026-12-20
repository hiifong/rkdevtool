//! Shared RockUSB use cases. Hosts implement device, resource, and event ports.
pub mod disk;
pub mod error;
pub mod events;
mod idblock;
mod media;
pub mod ports;
pub mod session;
pub mod types;
pub use error::{Error, ErrorCode, Result};
pub use events::{EventSink, OperationEvent};
pub use ports::{ByteSink, DeviceIo};
pub use rkdevtool_formats::{ByteSource, MemorySource, PlatformBound};
pub use rkdevtool_rockusb::protocol::{
    Capability, ChipInfo, FlashId, FlashInfo, ResetOpcode, StorageIndex,
};
pub use session::{validate_loader, DeviceSession, ValidatedFlashPlan};
pub use types::*;
