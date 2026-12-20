//! Portable firmware parsing, indexing, and boot-media encodings.
//! No operating-system files, USB transports, or application runtimes are used.

pub mod android;
pub mod boot;
pub mod container;
mod integrity;
mod metadata;
pub mod rkaf;
pub mod source;
mod ssfw;

pub use android::*;
pub use container::{inspect, inspect_for_storage, FirmwareEntry, FirmwareIndex, FirmwareInfo};
pub use integrity::{ChecksumVerifier, FirmwareChecksum};
pub use source::{read_exact_at, read_region, ByteSource, MemorySource, PlatformBound};

#[derive(Debug, Clone, thiserror::Error, serde::Serialize, serde::Deserialize)]
#[error("{message}")]
pub struct Error {
    pub message: String,
}

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}
impl From<String> for Error {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}
impl From<&str> for Error {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}
pub type Result<T> = std::result::Result<T, Error>;
