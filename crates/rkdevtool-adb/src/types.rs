use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, AdbError>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdbError {
    pub code: String,
    pub message: String,
}

impl AdbError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_input", message)
    }
}
impl std::fmt::Display for AdbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for AdbError {}
impl From<std::io::Error> for AdbError {
    fn from(error: std::io::Error) -> Self {
        Self::new("io", error.to_string())
    }
}
impl From<serde_json::Error> for AdbError {
    fn from(error: serde_json::Error) -> Self {
        Self::new("protocol", error.to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdbDevice {
    pub id: String,
    pub serial: String,
    pub label: String,
    pub state: String,
    pub transport: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdbFile {
    pub name: String,
    pub path: String,
    pub kind: String,
    pub size: u64,
    pub modified: u64,
    pub mode: u32,
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AdbRebootTarget {
    System,
    Recovery,
    Bootloader,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum AdbRequest {
    ListDevices,
    Info {
        device_id: String,
    },
    Shell {
        device_id: String,
        command: String,
    },
    Terminal {
        device_id: String,
        cols: u16,
        rows: u16,
    },
    List {
        device_id: String,
        path: String,
    },
    Push {
        device_id: String,
        source: PathBuf,
        destination: String,
    },
    Pull {
        device_id: String,
        source: String,
        destination: PathBuf,
    },
    Screenshot {
        device_id: String,
        destination: PathBuf,
    },
    CaptureScreenshot {
        device_id: String,
    },
    Reboot {
        device_id: String,
        target: AdbRebootTarget,
    },
}

impl AdbRequest {
    /// Validates local inputs without enumerating or opening USB devices.
    pub fn validate(&self) -> Result<()> {
        crate::worker::validate_request(self)
    }

    pub fn device_id(&self) -> Option<&str> {
        match self {
            Self::ListDevices => None,
            Self::Info { device_id }
            | Self::Shell { device_id, .. }
            | Self::Terminal { device_id, .. }
            | Self::List { device_id, .. }
            | Self::Push { device_id, .. }
            | Self::Pull { device_id, .. }
            | Self::Screenshot { device_id, .. }
            | Self::CaptureScreenshot { device_id }
            | Self::Reboot { device_id, .. } => Some(device_id),
        }
    }
    pub(crate) fn output(&self) -> Option<&std::path::Path> {
        match self {
            Self::Pull { destination, .. } | Self::Screenshot { destination, .. } => {
                Some(destination)
            }
            _ => None,
        }
    }
    pub(crate) fn set_output(&mut self, path: PathBuf) {
        match self {
            Self::Pull { destination, .. } | Self::Screenshot { destination, .. } => {
                *destination = path
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdbEvent {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}
impl AdbEvent {
    pub(crate) fn text(kind: &str, text: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            text: Some(text.into()),
            data: None,
            phase: None,
            completed: None,
            total: None,
        }
    }
    pub(crate) fn progress(phase: &str, completed: u64, total: Option<u64>) -> Self {
        Self {
            kind: "progress".into(),
            text: None,
            data: None,
            phase: Some(phase.into()),
            completed: Some(completed),
            total,
        }
    }
}

/// Byte-preserving controls for a live PTY session. Input data is base64 encoded.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AdbTerminalInput {
    Input { data: String },
    Resize { cols: u16, rows: u16 },
    Close,
}

impl AdbTerminalInput {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Input { data } => {
                use base64::Engine;
                if data.len() > 24 * 1024 {
                    return Err(AdbError::invalid(
                        "Terminal input frame exceeds the 16 KiB limit",
                    ));
                }
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|_| AdbError::invalid("Terminal input must be base64 encoded"))?;
                if decoded.len() > 16 * 1024 {
                    return Err(AdbError::invalid(
                        "Terminal input frame exceeds the 16 KiB limit",
                    ));
                }
            }
            Self::Resize { cols, rows } => validate_terminal_size(*cols, *rows)?,
            Self::Close => {}
        }
        Ok(())
    }
}

pub(crate) fn validate_terminal_size(cols: u16, rows: u16) -> Result<()> {
    if cols == 0 || rows == 0 || cols > 1000 || rows > 1000 {
        return Err(AdbError::invalid(
            "Terminal size must be between 1 and 1000 rows/columns",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct WorkerRequest {
    pub key_dir: PathBuf,
    pub request: AdbRequest,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum WorkerMessage {
    Event { event: AdbEvent },
    Result { value: serde_json::Value },
    Error { error: AdbError },
}
