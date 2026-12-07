use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub type Result<T> = std::result::Result<T, NativeError>;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NativeError {
    pub code: String,
    pub message: String,
}

impl NativeError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_input", message)
    }
}
impl std::fmt::Display for NativeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}
impl std::error::Error for NativeError {}
impl From<std::io::Error> for NativeError {
    fn from(error: std::io::Error) -> Self {
        Self::new("io", error.to_string())
    }
}
impl From<rkdevtool_core::Error> for NativeError {
    fn from(error: rkdevtool_core::Error) -> Self {
        let code = serde_json::to_value(error.code).expect("error code serializes");
        Self::new(
            code.as_str().expect("error code is a string"),
            error.message,
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DeviceDescriptor {
    pub id: String,
    pub mode: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeviceQuery {
    Info,
    ChipInfo,
    FlashId,
    FlashInfo,
    Capability,
    SecureMode,
    Storage,
    Partitions,
    Test,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ImageRow {
    pub enabled: bool,
    pub storage: String,
    pub address: String,
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum OperationRequest {
    Query {
        device_id: String,
        query: DeviceQuery,
    },
    DownloadLoader {
        device_id: String,
        path: PathBuf,
    },
    WriteImage {
        device_id: String,
        path: PathBuf,
        partition: Option<String>,
        address: Option<u64>,
        storage: Option<String>,
        #[serde(default)]
        no_reboot: bool,
        #[serde(default)]
        verify: bool,
    },
    Upgrade {
        device_id: String,
        path: PathBuf,
        #[serde(default)]
        no_reboot: bool,
        #[serde(default)]
        verify: bool,
    },
    DownloadImages {
        device_id: String,
        rows: Vec<ImageRow>,
        #[serde(default)]
        force_by_address: bool,
        #[serde(default)]
        no_reboot: bool,
        #[serde(default)]
        verify: bool,
    },
    Erase {
        device_id: String,
        partition: Option<String>,
        start: Option<u64>,
        count: Option<u64>,
        #[serde(default)]
        all: bool,
    },
    Export {
        device_id: String,
        path: PathBuf,
        #[serde(default)]
        start: u64,
        count: Option<u64>,
    },
    Reboot {
        device_id: String,
        #[serde(default)]
        maskrom: bool,
    },
    SwitchStorage {
        device_id: String,
        storage: String,
    },
    ClearSerial {
        device_id: String,
    },
    ExportSerialLog {
        device_id: String,
        path: PathBuf,
    },
    SwitchUsb3 {
        device_id: String,
    },
}

impl OperationRequest {
    pub fn device_id(&self) -> &str {
        match self {
            Self::Query { device_id, .. }
            | Self::DownloadLoader { device_id, .. }
            | Self::WriteImage { device_id, .. }
            | Self::Upgrade { device_id, .. }
            | Self::DownloadImages { device_id, .. }
            | Self::Erase { device_id, .. }
            | Self::Export { device_id, .. }
            | Self::Reboot { device_id, .. }
            | Self::SwitchStorage { device_id, .. }
            | Self::ClearSerial { device_id }
            | Self::ExportSerialLog { device_id, .. }
            | Self::SwitchUsb3 { device_id } => device_id,
        }
    }
    pub fn is_read_only(&self) -> bool {
        matches!(
            self,
            Self::Query { .. } | Self::Export { .. } | Self::ExportSerialLog { .. }
        )
    }
    pub fn input_paths(&self) -> Vec<&std::path::Path> {
        match self {
            Self::DownloadLoader { path, .. }
            | Self::WriteImage { path, .. }
            | Self::Upgrade { path, .. } => vec![path.as_path()],
            Self::DownloadImages { rows, .. } => rows
                .iter()
                .filter(|row| row.enabled)
                .map(|row| row.path.as_path())
                .collect(),
            _ => Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}
impl TaskState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskProgress {
    pub stage: String,
    pub completed: u64,
    pub total: Option<u64>,
    pub partition: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskSnapshot {
    pub task_id: String,
    pub device_id: String,
    pub state: TaskState,
    pub progress: Option<TaskProgress>,
    pub result: Option<Value>,
    pub error: Option<NativeError>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskEvent {
    pub task_id: String,
    pub sequence: u64,
    pub kind: String,
    pub progress: Option<TaskProgress>,
    pub message: Option<String>,
    pub snapshot: Option<TaskSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PreparedOperation {
    pub plan_id: String,
    pub device_id: String,
    pub needs_loader: bool,
    pub summary: Value,
}
