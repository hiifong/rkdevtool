use std::time::Duration;

use rkdevtool_core::{
    Capability, ChipInfo, DeviceIo, FlashId, FlashInfo, ResetOpcode, StorageIndex,
};

use crate::{DeviceDescriptor, Result};

#[async_trait::async_trait]
pub(crate) trait DeviceProvider: Send + Sync {
    async fn list(&self) -> Result<Vec<DeviceDescriptor>>;
    async fn open(&self, id: &str) -> Result<Connection>;
}

pub(crate) struct UsbProvider;
#[async_trait::async_trait]
impl DeviceProvider for UsbProvider {
    async fn list(&self) -> Result<Vec<DeviceDescriptor>> {
        crate::usb::list_devices().await
    }
    async fn open(&self, id: &str) -> Result<Connection> {
        Ok(Connection(Box::new(
            crate::usb::NativeDevice::open(id).await?,
        )))
    }
}

pub(crate) struct Connection(pub Box<dyn DeviceIo + Send>);

#[async_trait::async_trait]
impl DeviceIo for Connection {
    async fn is_maskrom(&mut self) -> rkdevtool_core::Result<bool> {
        self.0.is_maskrom().await
    }
    fn usb3_ready(&self) -> Option<bool> {
        self.0.usb3_ready()
    }
    fn connection_instance(&self) -> Option<String> {
        self.0.connection_instance()
    }
    async fn test_unit_ready(&mut self) -> rkdevtool_core::Result<()> {
        self.0.test_unit_ready().await
    }
    async fn chip_info(&mut self) -> rkdevtool_core::Result<ChipInfo> {
        self.0.chip_info().await
    }
    async fn flash_id(&mut self) -> rkdevtool_core::Result<FlashId> {
        self.0.flash_id().await
    }
    async fn flash_info(&mut self) -> rkdevtool_core::Result<FlashInfo> {
        self.0.flash_info().await
    }
    async fn capability(&mut self) -> rkdevtool_core::Result<Capability> {
        self.0.capability().await
    }
    async fn read_secure_mode(&mut self) -> rkdevtool_core::Result<bool> {
        self.0.read_secure_mode().await
    }
    async fn read_com_log(&mut self, data: &mut [u8]) -> rkdevtool_core::Result<()> {
        self.0.read_com_log(data).await
    }
    async fn switch_usb3(&mut self, tag: [u8; 8]) -> rkdevtool_core::Result<bool> {
        self.0.switch_usb3(tag).await
    }
    async fn storage(&mut self) -> rkdevtool_core::Result<StorageIndex> {
        self.0.storage().await
    }
    async fn switch_storage(&mut self, storage: StorageIndex) -> rkdevtool_core::Result<()> {
        self.0.switch_storage(storage).await
    }
    async fn read_lba(&mut self, start: u32, data: &mut [u8]) -> rkdevtool_core::Result<u32> {
        self.0.read_lba(start, data).await
    }
    async fn write_lba(&mut self, start: u32, data: &[u8]) -> rkdevtool_core::Result<u32> {
        self.0.write_lba(start, data).await
    }
    async fn erase_lba(&mut self, start: u32, count: u16) -> rkdevtool_core::Result<()> {
        self.0.erase_lba(start, count).await
    }
    async fn erase_force(&mut self, start: u32, count: u16) -> rkdevtool_core::Result<()> {
        self.0.erase_force(start, count).await
    }
    async fn write_maskrom_area(&mut self, area: u16, data: &[u8]) -> rkdevtool_core::Result<()> {
        self.0.write_maskrom_area(area, data).await
    }
    async fn erase_block(
        &mut self,
        chip: u8,
        start: u32,
        count: u16,
        force: bool,
    ) -> rkdevtool_core::Result<()> {
        self.0.erase_block(chip, start, count, force).await
    }
    async fn read_sector(
        &mut self,
        chip: u8,
        start: u32,
        data: &mut [u8],
    ) -> rkdevtool_core::Result<u32> {
        self.0.read_sector(chip, start, data).await
    }
    async fn write_sector(
        &mut self,
        chip: u8,
        start: u32,
        data: &[u8],
    ) -> rkdevtool_core::Result<u32> {
        self.0.write_sector(chip, start, data).await
    }
    async fn reset_device(&mut self, opcode: ResetOpcode) -> rkdevtool_core::Result<()> {
        self.0.reset_device(opcode).await
    }
    async fn reconnect(&mut self) -> rkdevtool_core::Result<()> {
        self.0.reconnect().await
    }
    async fn reconnect_maskrom(&mut self) -> rkdevtool_core::Result<()> {
        self.0.reconnect_maskrom().await
    }
    async fn sleep(&mut self, duration: Duration) -> rkdevtool_core::Result<()> {
        self.0.sleep(duration).await
    }
}
