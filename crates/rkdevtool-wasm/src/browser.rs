use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use js_sys::Function;
use rkdevtool_core::{
    CancellationToken, DeviceIo, DeviceSession, Error, ErrorCode, FlashOptions, OperationEvent,
    ResetOpcode, StorageIndex, ValidatedFlashPlan, WriteImageRequest,
};
use serde::Serialize;
use serde_json::json;
use wasm_bindgen::prelude::*;
use web_sys::Blob;

use crate::source::{integer, optional_integer, BlobSource, BrowserSink};
use crate::transport::WebUsbDevice;

type Session = DeviceSession<WebUsbDevice>;
const MAX_PLANS: usize = 128;

fn js<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    value
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|error| js_sys::Error::new(&error.to_string()).into())
}
fn failure(error: Error) -> JsValue {
    js(&error).unwrap_or_else(|_| js_sys::Error::new(&error.message).into())
}
fn invalid(message: impl Into<String>) -> JsValue {
    failure(Error::invalid(message))
}

/// Parse metadata from a File/Blob with bounded slices, including packages whose
/// member offsets wrap beyond 4 GiB. The package itself never enters memory.
#[wasm_bindgen(js_name = inspectFirmware)]
pub async fn inspect_firmware(blob: Blob) -> Result<JsValue, JsValue> {
    let mut source = BlobSource::new(blob).map_err(failure)?;
    let index = rkdevtool_formats::inspect(&mut source)
        .await
        .map_err(|error| failure(error.into()))?;
    js(&index)
}

struct Shared {
    session: Option<Session>,
    cancellation: CancellationToken,
    plans: HashMap<String, ValidatedFlashPlan>,
    next_plan: u64,
}

#[derive(serde::Deserialize)]
struct BrowserImageRequest {
    #[serde(flatten)]
    request: WriteImageRequest,
    parameter_plan_id: Option<String>,
}

/// Owns an exclusive session while an async JS invocation is outstanding. The
/// shared RefCell is never borrowed across await or an event callback, allowing
/// cancel() from an event handler without reentrant borrow panics.
struct Operation {
    session: Option<Session>,
    shared: Rc<RefCell<Shared>>,
}
impl Operation {
    fn session(&mut self) -> &mut Session {
        self.session.as_mut().expect("operation owns session")
    }
}
impl Drop for Operation {
    fn drop(&mut self) {
        self.shared.borrow_mut().session = self.session.take();
    }
}

/// A browser session is bound to a caller-selected physical target. `bridge`
/// must reopen that target or reject; it must never pick another board merely
/// because it is the sole currently authorized WebUSB device.
#[wasm_bindgen]
pub struct WebSession {
    shared: Rc<RefCell<Shared>>,
}

#[wasm_bindgen]
impl WebSession {
    #[wasm_bindgen(constructor)]
    pub fn new(
        bridge: JsValue,
        device_id: String,
        on_event: Function,
    ) -> Result<WebSession, JsValue> {
        if device_id.trim().is_empty() {
            return Err(invalid("A selected device ID is required"));
        }
        let session = DeviceSession::new(device_id, WebUsbDevice::new(bridge))
            .with_gpt_guid_provider(|| Ok(uuid::Uuid::new_v4().to_bytes_le()))
            .with_events(move |event: OperationEvent| {
                if let Ok(value) = js(&event) {
                    // The subscriber observes progress; its exception or promise
                    // cannot change a successful device transfer into a retry.
                    let _ = on_event.call1(&JsValue::UNDEFINED, &value);
                }
            });
        Ok(Self {
            shared: Rc::new(RefCell::new(Shared {
                session: Some(session),
                cancellation: CancellationToken::default(),
                plans: HashMap::new(),
                next_plan: 1,
            })),
        })
    }

    #[wasm_bindgen(getter)]
    pub fn busy(&self) -> bool {
        self.shared.borrow().session.is_none()
    }

    pub fn cancel(&self) {
        self.shared.borrow().cancellation.cancel();
    }

    /// Query the protocol directly, even when a stale USB descriptor still says
    /// Maskrom after RAM Loader has started.
    pub async fn query(&self, kind: String) -> Result<JsValue, JsValue> {
        let mut op = self.acquire()?;
        let session = op.session();
        let value = match kind.as_str() {
            "info" => json!(session.device_info().await.map_err(failure)?),
            "partitions" => json!({"partitions":session.partitions().await.map_err(failure)?}),
            "chip_info" => {
                json!({"chip":session.device_mut().chip_info().await.map_err(failure)?.inner()})
            }
            "flash_id" => {
                json!({"flash_id":session.device_mut().flash_id().await.map_err(failure)?.to_str()})
            }
            "flash_info" => {
                let flash = session.device_mut().flash_info().await.map_err(failure)?;
                json!({"sectors":flash.sectors(),"block_size_sectors":flash.block_size_sectors(),"size_bytes":flash.size(),"raw":flash.inner()})
            }
            "capability" => {
                json!({"capability":session.device_mut().capability().await.map_err(failure)?.inner()})
            }
            "secure_mode" => json!({"secure_mode":session.secure_mode().await.map_err(failure)?}),
            "storage" => {
                let storage = session.device_mut().storage().await.map_err(failure)?;
                json!({"index":u8::from(storage),"name":storage.to_string(),"label":rkdevtool_core::session::storage_name(storage)})
            }
            "test" => {
                session
                    .device_mut()
                    .test_unit_ready()
                    .await
                    .map_err(failure)?;
                json!({"ready":true})
            }
            _ => return Err(invalid(format!("Unknown query: {kind}"))),
        };
        js(&value)
    }

    #[wasm_bindgen(js_name = switchStorage)]
    pub async fn switch_storage(&self, storage: String) -> Result<(), JsValue> {
        self.acquire()?
            .session()
            .switch_storage(parse_storage(&storage).map_err(failure)?)
            .await
            .map_err(failure)
    }

    #[wasm_bindgen(js_name = clearSerial)]
    pub async fn clear_serial(&self) -> Result<JsValue, JsValue> {
        self.acquire()?
            .session()
            .clear_serial()
            .await
            .map_err(failure)?;
        js(&json!({"serial_cleared":true}))
    }

    #[wasm_bindgen(js_name = exportSerialLog)]
    pub async fn export_serial_log(&self, sink: JsValue) -> Result<JsValue, JsValue> {
        let mut sink = BrowserSink { bridge: sink };
        let bytes = self
            .acquire()?
            .session()
            .export_serial_log(&mut sink)
            .await
            .map_err(failure)?;
        js(&json!({"bytes_exported":bytes}))
    }

    #[wasm_bindgen(js_name = switchUsb3)]
    pub async fn switch_usb3(&self) -> Result<JsValue, JsValue> {
        // The marker is correlation data, not a device credential. Combine the
        // browser clock and a fresh random value to avoid reusing a prior tag.
        let nonce =
            (js_sys::Math::random() * f64::from(u32::MAX)) as u32 ^ js_sys::Date::now() as u32;
        let tag = format!("{nonce:08X}");
        let result = self
            .acquire()?
            .session()
            .switch_usb3(tag.as_bytes().try_into().unwrap())
            .await
            .map_err(failure)?;
        js(&result)
    }

    #[wasm_bindgen(js_name = downloadLoader)]
    pub async fn download_loader(&self, blob: Blob) -> Result<JsValue, JsValue> {
        let mut source = BlobSource::new(blob).map_err(failure)?;
        self.acquire()?
            .session()
            .download_loader(&mut source)
            .await
            .map_err(failure)?;
        js(&json!({"loader_downloaded":true,"rebooted":false}))
    }

    /// Complete preflight is read-only. It never starts RAM Loader implicitly.
    #[wasm_bindgen(js_name = prepareFirmware)]
    pub async fn prepare_firmware(
        &self,
        blob: Blob,
        verify: bool,
        no_reboot: bool,
    ) -> Result<JsValue, JsValue> {
        let mut source = BlobSource::new(blob).map_err(failure)?;
        let mut operation = self.acquire()?;
        let plan = operation
            .session()
            .prepare_flash(&mut source, FlashOptions { verify, no_reboot })
            .await
            .map_err(failure)?;
        self.store_plan(plan)
    }

    #[wasm_bindgen(js_name = prepareImage)]
    pub async fn prepare_image(&self, blob: Blob, request: JsValue) -> Result<JsValue, JsValue> {
        let request: BrowserImageRequest = serde_wasm_bindgen::from_value(request)
            .map_err(|error| invalid(format!("Invalid image request: {error}")))?;
        let mut source = BlobSource::new(blob).map_err(failure)?;
        let mut operation = self.acquire()?;
        // Only resolve a table from this session. Do not keep a RefCell
        // borrow alive across USB callbacks or an async read.
        let parameter = request
            .parameter_plan_id
            .map(|id| {
                self.shared
                    .borrow()
                    .plans
                    .get(&id)
                    .filter(|plan| plan.is_parameter())
                    .cloned()
                    .ok_or_else(|| invalid("Parameter plan was consumed or is unknown"))
            })
            .transpose()?;
        let plan = operation
            .session()
            .prepare_image_with_table(&mut source, request.request, parameter.as_ref())
            .await
            .map_err(failure)?;
        self.store_plan(plan)
    }

    /// A plan is consumed once. Core rechecks the complete content hash and the
    /// exact storage/geometry before any persistent write. Pending plans live
    /// only as long as this session, including slow multi-image operations.
    #[wasm_bindgen(js_name = executePlan)]
    pub async fn execute_plan(&self, blob: Blob, plan_id: String) -> Result<JsValue, JsValue> {
        let mut source = BlobSource::new(blob).map_err(failure)?;
        let mut operation = self.acquire()?;
        let plan = self
            .shared
            .borrow_mut()
            .plans
            .remove(&plan_id)
            .ok_or_else(|| invalid("Flash plan was consumed or is unknown"))?;
        let result = operation
            .session()
            .execute_flash(&mut source, plan)
            .await
            .map_err(failure)?;
        js(&result)
    }

    pub async fn erase(&self, start: f64, count: JsValue) -> Result<JsValue, JsValue> {
        let start = integer(start, "Start sector").map_err(failure)?;
        let count = optional_integer(&count, "Sector count").map_err(failure)?;
        let result = self
            .acquire()?
            .session()
            .erase(start, count)
            .await
            .map_err(failure)?;
        js(&result)
    }

    pub async fn reset(&self, maskrom: bool) -> Result<JsValue, JsValue> {
        self.acquire()?
            .session()
            .reset(if maskrom {
                ResetOpcode::Maskrom
            } else {
                ResetOpcode::Reset
            })
            .await
            .map_err(failure)?;
        js(&json!({"rebooted":true,"maskrom":maskrom}))
    }

    /// The caller provides a writable file stream, not an in-memory export
    /// accumulator. Each write is awaited before the next bounded USB read.
    #[wasm_bindgen(js_name = exportImage)]
    pub async fn export_image(
        &self,
        sink: JsValue,
        start: f64,
        count: JsValue,
    ) -> Result<JsValue, JsValue> {
        let start = integer(start, "Start sector").map_err(failure)?;
        let count = optional_integer(&count, "Sector count").map_err(failure)?;
        let mut sink = BrowserSink { bridge: sink };
        let result = self
            .acquire()?
            .session()
            .export(&mut sink, start, count)
            .await
            .map_err(failure)?;
        js(&result)
    }

    #[wasm_bindgen(js_name = forgetPlans)]
    pub fn forget_plans(&self) -> Result<(), JsValue> {
        if self.busy() {
            return Err(failure(Error::new(
                ErrorCode::DeviceBusy,
                "Wait for the current operation",
            )));
        }
        self.shared.borrow_mut().plans.clear();
        Ok(())
    }
}

impl WebSession {
    fn acquire(&self) -> Result<Operation, JsValue> {
        let mut shared = self.shared.borrow_mut();
        let session = shared.session.take().ok_or_else(|| {
            failure(Error::new(
                ErrorCode::DeviceBusy,
                "Another browser operation is running",
            ))
        })?;
        let cancellation = CancellationToken::default();
        shared.cancellation = cancellation.clone();
        Ok(Operation {
            session: Some(session.with_cancellation(cancellation)),
            shared: self.shared.clone(),
        })
    }
    fn store_plan(&self, flash: ValidatedFlashPlan) -> Result<JsValue, JsValue> {
        let mut shared = self.shared.borrow_mut();
        if shared.plans.len() >= MAX_PLANS {
            return Err(invalid(
                "Too many pending plans; clear old plans before preparing again",
            ));
        }
        let id = format!("browser-plan-{}", shared.next_plan);
        shared.next_plan += 1;
        let result = js(&json!({"plan_id":id,"summary":flash.summary()}))?;
        shared.plans.insert(id, flash);
        Ok(result)
    }
}

fn parse_storage(value: &str) -> rkdevtool_core::Result<StorageIndex> {
    Ok(match value.trim().to_ascii_uppercase().as_str() {
        "FLASH" | "NAND" | "1" => StorageIndex::Nand,
        "EMMC" | "2" => StorageIndex::Emmc,
        "SD" | "SD0" | "3" => StorageIndex::Sd0,
        "SD1" | "4" => StorageIndex::Sd1,
        "SPINOR" | "SPI_NOR" | "SPI-NOR" | "NOR" | "5" | "MTD-BLK-SPI-NOR" => {
            StorageIndex::MtdBlkSpiNor
        }
        "SPINAND" | "SPI_NAND" | "SPI-NAND" | "6" | "MTD-BLK-SPI-NAND" => {
            StorageIndex::MtdBlkSpiNand
        }
        "RAM" | "7" => StorageIndex::Ram,
        "USB" | "MTD-BLK-NAND" | "8" => StorageIndex::MtdBlkNand,
        "SATA" | "9" => StorageIndex::Sata,
        "PCIE" | "10" => StorageIndex::Pcie,
        "UFS" => StorageIndex::Ufs,
        "RAW-SPI-NOR" => StorageIndex::SpiNor,
        "RAW-SPI-NAND" => StorageIndex::SpiNand,
        _ => return Err(Error::invalid(format!("Unknown storage: {value}"))),
    })
}
