use crate::{
    Capability, ChipInfo, FlashId, FlashInfo, PlatformBound, ResetOpcode, Result, StorageIndex,
};
use std::time::Duration;

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait DeviceIo: PlatformBound {
    async fn is_maskrom(&mut self) -> Result<bool> {
        Ok(false)
    }
    /// None when the host API cannot report the negotiated USB speed.
    fn usb3_ready(&self) -> Option<bool> {
        None
    }
    /// Opaque identity of this USB enumeration instance, not a board serial or
    /// physical port. Hosts without a reliable token must leave it unavailable.
    fn connection_instance(&self) -> Option<String> {
        None
    }
    async fn test_unit_ready(&mut self) -> Result<()>;
    async fn chip_info(&mut self) -> Result<ChipInfo>;
    async fn flash_id(&mut self) -> Result<FlashId>;
    async fn flash_info(&mut self) -> Result<FlashInfo>;
    async fn capability(&mut self) -> Result<Capability>;
    async fn read_secure_mode(&mut self) -> Result<bool> {
        Err(crate::Error::new(
            crate::ErrorCode::Unsupported,
            "This transport cannot query secure mode",
        ))
    }
    async fn read_com_log(&mut self, _data: &mut [u8]) -> Result<()> {
        Err(crate::Error::new(
            crate::ErrorCode::Unsupported,
            "This transport cannot read the serial log",
        ))
    }
    /// Send the USB3 marker and reconnect only to the device advertising it.
    /// The result indicates whether reconnection completed, not the link speed.
    async fn switch_usb3(&mut self, _tag: [u8; 8]) -> Result<bool> {
        Err(crate::Error::new(
            crate::ErrorCode::Unsupported,
            "This transport cannot switch to USB3",
        ))
    }
    async fn storage(&mut self) -> Result<StorageIndex>;
    async fn switch_storage(&mut self, storage: StorageIndex) -> Result<()>;
    async fn read_lba(&mut self, start: u32, data: &mut [u8]) -> Result<u32>;
    async fn write_lba(&mut self, start: u32, data: &[u8]) -> Result<u32>;
    async fn erase_lba(&mut self, start: u32, count: u16) -> Result<()>;
    async fn erase_force(&mut self, start: u32, count: u16) -> Result<()>;
    async fn write_maskrom_area(&mut self, area: u16, data: &[u8]) -> Result<()>;
    async fn erase_block(&mut self, chip: u8, start: u32, count: u16, force: bool) -> Result<()>;
    async fn read_sector(&mut self, chip: u8, start: u32, data: &mut [u8]) -> Result<u32>;
    async fn write_sector(&mut self, chip: u8, start: u32, data: &[u8]) -> Result<u32>;
    async fn reset_device(&mut self, opcode: ResetOpcode) -> Result<()>;
    /// Reopen the same physical target after RAM Loader changes its USB interface.
    async fn reconnect(&mut self) -> Result<()> {
        Ok(())
    }
    /// Reopen this physical target after a reset into Maskrom. Implementations
    /// must observe re-enumeration, not merely a stale Maskrom descriptor bit.
    async fn reconnect_maskrom(&mut self) -> Result<()> {
        Err(crate::Error::new(
            crate::ErrorCode::Unsupported,
            "This transport cannot wait for the selected device to enter Maskrom",
        ))
    }
    async fn sleep(&mut self, duration: Duration) -> Result<()>;
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait ByteSink: PlatformBound {
    async fn write(&mut self, bytes: &[u8]) -> Result<()>;
}
