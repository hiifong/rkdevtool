//! WebUSB executes the same protocol operation steps as the native transports.
//!
//! The bridge owns browser USB handles and physical-identity decisions; this
//! module owns wire commands and validates transfer lengths before advancing.

use std::time::Duration;

use js_sys::{Array, Function, Promise, Reflect, Uint8Array};
use rkdevtool_core::{
    Capability, ChipInfo, DeviceIo, Error, ErrorCode, FlashId, FlashInfo, ResetOpcode, Result,
    StorageIndex,
};
use rkdevtool_rockusb::operation::{self, OperationSteps, UsbStep};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

pub(crate) fn bridge_error(value: JsValue) -> Error {
    let property = |name: &str| {
        Reflect::get(&value, &JsValue::from_str(name))
            .ok()
            .and_then(|value| value.as_string())
    };
    let code = match property("code").as_deref() {
        Some("device_disconnected" | "reconnect_required") => ErrorCode::DeviceDisconnected,
        Some("device_busy") => ErrorCode::DeviceBusy,
        Some("unsupported") => ErrorCode::Unsupported,
        Some("cancelled") => ErrorCode::Cancelled,
        _ => ErrorCode::Transport,
    };
    let message = property("message")
        .or_else(|| value.as_string())
        .unwrap_or_else(|| format!("Browser USB operation failed: {value:?}"));
    Error::new(code, message)
}

/// Call a bridge method with its receiver intact. Both synchronous return
/// values and promises are supported, allowing deterministic transport mocks.
pub(crate) async fn invoke(bridge: &JsValue, name: &str, args: &[JsValue]) -> Result<JsValue> {
    let method = Reflect::get(bridge, &JsValue::from_str(name)).map_err(bridge_error)?;
    let method = method.dyn_into::<Function>().map_err(|_| {
        Error::new(
            ErrorCode::Unsupported,
            format!("The browser USB bridge does not implement {name}"),
        )
    })?;
    let arguments = Array::new();
    for value in args {
        arguments.push(value);
    }
    let result = method.apply(bridge, &arguments).map_err(bridge_error)?;
    JsFuture::from(Promise::resolve(&result))
        .await
        .map_err(bridge_error)
}

pub(crate) struct WebUsbDevice {
    bridge: JsValue,
}

impl WebUsbDevice {
    pub(crate) fn new(bridge: JsValue) -> Self {
        Self { bridge }
    }

    async fn drive<T>(&mut self, mut operation: impl OperationSteps<T>) -> Result<T> {
        loop {
            match operation.step() {
                UsbStep::WriteControl {
                    request_type,
                    request,
                    value,
                    index,
                    data,
                } => {
                    // Copy the bounded transfer before awaiting JavaScript.
                    // No shared view of reallocatable WASM memory escapes.
                    let data = Uint8Array::from(data);
                    invoke(
                        &self.bridge,
                        "writeControl",
                        &[
                            request_type.into(),
                            request.into(),
                            value.into(),
                            index.into(),
                            data.into(),
                        ],
                    )
                    .await?;
                }
                UsbStep::WriteBulk { data } => {
                    let data = Uint8Array::from(data);
                    invoke(&self.bridge, "writeBulk", &[data.into()]).await?;
                }
                UsbStep::ReadBulk { data } => {
                    let response = invoke(
                        &self.bridge,
                        "readBulk",
                        &[JsValue::from_f64(data.len() as f64)],
                    )
                    .await?;
                    let response = response
                        .dyn_into::<Uint8Array>()
                        .map_err(|_| Error::transport("WebUSB read must return a Uint8Array"))?;
                    if response.length() as usize != data.len() {
                        return Err(Error::transport(format!(
                            "Short WebUSB read: expected {} bytes, received {}",
                            data.len(),
                            response.length()
                        )));
                    }
                    response.copy_to(data);
                }
                UsbStep::Finished(result) => {
                    return result.map_err(|error| Error::transport(error.to_string()));
                }
            }
        }
    }
}

fn validate_transfer(length: usize, sector: usize) -> Result<()> {
    if !length.is_multiple_of(sector) || length / sector > u16::MAX as usize {
        return Err(Error::invalid(format!(
            "USB transfer must contain at most {} complete {sector}-byte sectors",
            u16::MAX
        )));
    }
    Ok(())
}

#[async_trait::async_trait(?Send)]
impl DeviceIo for WebUsbDevice {
    async fn is_maskrom(&mut self) -> Result<bool> {
        invoke(&self.bridge, "isMaskrom", &[])
            .await?
            .as_bool()
            .ok_or_else(|| Error::transport("Invalid Maskrom descriptor response"))
    }
    async fn test_unit_ready(&mut self) -> Result<()> {
        self.drive(operation::test_unit_ready()).await
    }
    async fn chip_info(&mut self) -> Result<ChipInfo> {
        self.drive(operation::chip_info()).await
    }
    async fn flash_id(&mut self) -> Result<FlashId> {
        self.drive(operation::flash_id()).await
    }
    async fn flash_info(&mut self) -> Result<FlashInfo> {
        self.drive(operation::flash_info()).await
    }
    async fn capability(&mut self) -> Result<Capability> {
        self.drive(operation::capability()).await
    }
    async fn read_secure_mode(&mut self) -> Result<bool> {
        self.drive(operation::secure_mode()).await
    }
    async fn read_com_log(&mut self, data: &mut [u8]) -> Result<()> {
        let data = data
            .try_into()
            .map_err(|_| Error::invalid("Serial log buffer must be exactly 65536 bytes"))?;
        self.drive(operation::read_com_log(data)).await
    }
    async fn switch_usb3(&mut self, tag: [u8; 8]) -> Result<bool> {
        self.drive(operation::switch_usb3(tag)).await?;
        let tag =
            std::str::from_utf8(&tag).map_err(|_| Error::invalid("USB3 marker is not ASCII"))?;
        invoke(&self.bridge, "switchUsb3Reconnect", &[tag.into()])
            .await?
            .as_bool()
            .ok_or_else(|| Error::transport("Invalid USB3 reconnect response"))
    }
    async fn storage(&mut self) -> Result<StorageIndex> {
        self.drive(operation::storage()).await
    }
    async fn switch_storage(&mut self, storage: StorageIndex) -> Result<()> {
        self.drive(operation::switch_storage(storage)).await
    }
    async fn read_lba(&mut self, start: u32, data: &mut [u8]) -> Result<u32> {
        validate_transfer(data.len(), 512)?;
        self.drive(operation::read_lba(start, data))
            .await
            .map(Into::into)
    }
    async fn write_lba(&mut self, start: u32, data: &[u8]) -> Result<u32> {
        validate_transfer(data.len(), 512)?;
        self.drive(operation::write_lba(start, data))
            .await
            .map(Into::into)
    }
    async fn erase_lba(&mut self, start: u32, count: u16) -> Result<()> {
        self.drive(operation::erase_lba(start, count)).await
    }
    async fn erase_force(&mut self, start: u32, count: u16) -> Result<()> {
        self.drive(operation::erase_force(start, count)).await
    }
    async fn write_maskrom_area(&mut self, area: u16, data: &[u8]) -> Result<()> {
        self.drive(operation::write_area(area, data)).await
    }
    async fn erase_block(&mut self, chip: u8, start: u32, count: u16, force: bool) -> Result<()> {
        self.drive(operation::erase_block(chip, start, count, force))
            .await
    }
    async fn read_sector(&mut self, chip: u8, start: u32, data: &mut [u8]) -> Result<u32> {
        validate_transfer(data.len(), 528)?;
        self.drive(operation::read_sector(chip, start, data))
            .await
            .map(Into::into)
    }
    async fn write_sector(&mut self, chip: u8, start: u32, data: &[u8]) -> Result<u32> {
        validate_transfer(data.len(), 528)?;
        self.drive(operation::write_sector(chip, start, data))
            .await
            .map(Into::into)
    }
    async fn reset_device(&mut self, opcode: ResetOpcode) -> Result<()> {
        self.drive(operation::reset_device(opcode)).await
    }
    async fn reconnect(&mut self) -> Result<()> {
        invoke(&self.bridge, "reconnect", &[]).await?;
        Ok(())
    }
    async fn sleep(&mut self, duration: Duration) -> Result<()> {
        invoke(
            &self.bridge,
            "sleep",
            &[JsValue::from_f64(duration.as_secs_f64() * 1000.0)],
        )
        .await?;
        Ok(())
    }
}
