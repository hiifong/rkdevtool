use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Partition {
    pub name: String,
    pub start_sector: u64,
    pub sector_count: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub device_id: String,
    pub chip: Vec<u8>,
    pub flash_id: String,
    pub sectors: u64,
    pub block_size_sectors: u32,
    pub storage: String,
    pub capability: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Usb3SwitchResult {
    pub usb3_requested: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usb3_ready: Option<bool>,
    pub reconnect_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reconnect_tag: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WriteTarget {
    Partition { name: String },
    Lba { start_sector: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WriteImageRequest {
    pub name: String,
    pub target: WriteTarget,
    #[serde(default)]
    pub verify: bool,
    #[serde(default)]
    pub reboot: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FlashOptions {
    #[serde(default)]
    pub verify: bool,
    #[serde(default)]
    pub no_reboot: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedImage {
    pub name: String,
    pub source_offset: u64,
    pub source_length: u64,
    pub start_sector: u64,
    pub sector_count: u64,
    pub partition_sectors: Option<u64>,
    pub sparse: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlashPlanSummary {
    pub device_id: String,
    pub storage: String,
    pub source_size: u64,
    pub source_sha256: String,
    pub images: Vec<PlannedImage>,
    pub writes_loader: bool,
    pub writes_gpt: bool,
    pub total_bytes: u64,
    pub verify: bool,
    pub reboot: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationResult {
    pub device_id: String,
    pub bytes_written: u64,
    pub verified: bool,
    pub rebooted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CancellationToken(Arc<AtomicBool>);
impl CancellationToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}
