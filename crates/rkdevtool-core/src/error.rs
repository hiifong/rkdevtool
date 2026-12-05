use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidInput,
    InvalidFirmware,
    DeviceBusy,
    DeviceDisconnected,
    NeedsLoader,
    Transport,
    Io,
    Cancelled,
    VerificationFailed,
    Unsupported,
}

#[derive(Debug, Clone, thiserror::Error, Serialize, Deserialize)]
#[error("{message}")]
pub struct Error {
    pub code: ErrorCode,
    pub message: String,
}
impl Error {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidInput, message)
    }
    pub fn transport(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Transport, message)
    }
    pub fn io(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Io, message)
    }
}
impl From<rkdevtool_formats::Error> for Error {
    fn from(value: rkdevtool_formats::Error) -> Self {
        Self::new(ErrorCode::InvalidFirmware, value.message)
    }
}
impl From<String> for Error {
    fn from(value: String) -> Self {
        Self::new(ErrorCode::InvalidFirmware, value)
    }
}
pub type Result<T> = std::result::Result<T, Error>;
