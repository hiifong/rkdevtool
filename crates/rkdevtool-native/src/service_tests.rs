use super::*;
use rkdevtool_core::{Capability, ChipInfo, Error as CoreError, FlashId, FlashInfo};
use std::collections::{BTreeMap, VecDeque};
use tokio::sync::Semaphore;

#[test]
fn storage_selectors_preserve_existing_ui_numbering_and_require_explicit_raw_spi() {
    let expected = [
        StorageIndex::Nand,
        StorageIndex::Emmc,
        StorageIndex::Sd0,
        StorageIndex::Sd1,
        StorageIndex::MtdBlkSpiNor,
        StorageIndex::MtdBlkSpiNand,
        StorageIndex::Ram,
        StorageIndex::MtdBlkNand,
        StorageIndex::Sata,
        StorageIndex::Pcie,
    ];
    for (index, storage) in expected.into_iter().enumerate() {
        assert_eq!(parse_storage(&(index + 1).to_string()).unwrap(), storage);
    }
    assert_eq!(
        parse_storage("SPINAND").unwrap(),
        StorageIndex::MtdBlkSpiNand
    );
    assert_eq!(parse_storage("SPINOR").unwrap(), StorageIndex::MtdBlkSpiNor);
    assert_eq!(
        parse_storage("RAW-SPI-NAND").unwrap(),
        StorageIndex::SpiNand
    );
    assert_eq!(parse_storage("RAW-SPI-NOR").unwrap(), StorageIndex::SpiNor);
    assert!(parse_storage("0").is_err());
}

fn erase_all_request() -> OperationRequest {
    OperationRequest::Erase {
        device_id: BOARD.into(),
        partition: None,
        start: None,
        count: None,
        all: true,
    }
}

#[tokio::test]
async fn prepared_nand_erase_all_preserves_physical_block_erase_path() {
    let (_directory, service, state) = fixture();
    {
        let mut mock = state.lock().unwrap();
        mock.storage = StorageIndex::SpiNand;
        mock.flash_id = *b"NAND ";
        mock.direct_lba = false;
    }
    let plan = service.prepare(erase_all_request()).await.unwrap();
    assert!(state.lock().unwrap().block_erases.is_empty());
    assert!(state.lock().unwrap().lba_erases.is_empty());
    let task = service.start_plan(&plan.plan_id, None).await.unwrap();
    let result = finish(&service, &task).await;
    assert_eq!(result.state, TaskState::Completed);
    assert_eq!(
        result.result.unwrap()["bytes_written"],
        u64::from(SECTORS) * 512
    );
    let mock = state.lock().unwrap();
    assert_eq!(mock.block_erases, [(0, 16)]);
    assert!(mock.lba_erases.is_empty());
    assert!(mock.bytes.iter().all(|byte| *byte == 0xff));
}

#[tokio::test]
async fn whole_flash_nand_erase_plan_rejects_changed_geometry_before_erasing() {
    let (_directory, service, state) = fixture();
    {
        let mut mock = state.lock().unwrap();
        mock.storage = StorageIndex::SpiNand;
        mock.flash_id = *b"NAND ";
        mock.direct_lba = false;
    }
    let plan = service.prepare(erase_all_request()).await.unwrap();
    state.lock().unwrap().sectors -= 256;
    let task = service.start_plan(&plan.plan_id, None).await.unwrap();
    let result = finish(&service, &task).await;
    assert_eq!(result.state, TaskState::Failed);
    assert_eq!(result.error.unwrap().code, "invalid_input");
    let mock = state.lock().unwrap();
    assert!(mock.block_erases.is_empty());
    assert!(mock.lba_erases.is_empty());
}

#[tokio::test]
async fn emmc_erase_all_and_explicit_nand_sector_ranges_keep_lba_erasure() {
    let (_directory, service, state) = fixture();
    service.run(erase_all_request()).await.unwrap();
    assert_eq!(state.lock().unwrap().lba_erases, [(0, SECTORS as u16)]);
    assert!(state.lock().unwrap().block_erases.is_empty());
    {
        let mut mock = state.lock().unwrap();
        mock.storage = StorageIndex::SpiNand;
        mock.flash_id = *b"NAND ";
        mock.direct_lba = false;
        mock.lba_erases.clear();
    }
    service
        .run(OperationRequest::Erase {
            device_id: BOARD.into(),
            partition: None,
            start: Some(0),
            count: Some(u64::from(SECTORS)),
            all: false,
        })
        .await
        .unwrap();
    let mock = state.lock().unwrap();
    assert_eq!(mock.lba_erases, [(0, SECTORS as u16)]);
    assert!(mock.block_erases.is_empty());
}

#[tokio::test]
async fn named_erase_stops_a_legacy_grow_range_at_the_next_partition() {
    let (_directory, service, state) = fixture();
    let table = b"CMDLINE:mtdparts=:-@0x200(boot:grow),0x100@0x300(keep)\n";
    state.lock().unwrap().bytes[0x20 * 512..0x20 * 512 + table.len()].copy_from_slice(table);
    service
        .run(OperationRequest::Erase {
            device_id: BOARD.into(),
            partition: Some("boot".into()),
            start: None,
            count: None,
            all: false,
        })
        .await
        .unwrap();
    assert_eq!(state.lock().unwrap().lba_erases, [(0x200, 0x100)]);
}

#[tokio::test]
async fn blank_batch_storage_uses_initial_current_storage_even_after_an_explicit_row() {
    let (directory, service, state) = fixture();
    state.lock().unwrap().storage = StorageIndex::Sd0;
    let path = directory.path().join("boot.img");
    tokio::fs::write(&path, [0xa5; 512]).await.unwrap();
    let first = row("boot", &path, "80");
    let mut second = row("rootfs", &path, "100");
    second.storage.clear();
    let result = service.run(batch(vec![first, second])).await.unwrap();
    assert_eq!(result["images"].as_array().unwrap().len(), 2);
    assert_eq!(state.lock().unwrap().storage, StorageIndex::Sd0);
}

#[tokio::test]
async fn blank_batch_storage_inherits_loader_selection() {
    let (directory, service, state) = fixture();
    let loader_path = directory.path().join("MiniLoaderAll.bin");
    let image_path = directory.path().join("boot.img");
    tokio::fs::write(&loader_path, valid_loader())
        .await
        .unwrap();
    tokio::fs::write(&image_path, [0xa5; 512]).await.unwrap();
    let mut loader = row("Loader", &loader_path, "0");
    loader.storage = "SD1".into();
    let mut image = row("boot", &image_path, "80");
    image.storage.clear();
    let result = service.run(batch(vec![loader, image])).await.unwrap();
    assert_eq!(result["loader_downloaded"], true);
    assert_eq!(state.lock().unwrap().storage, StorageIndex::Sd1);
    assert_eq!(state.lock().unwrap().writes, [(128, 512)]);
}

const BOARD: &str = "mock-board-a";
const OTHER_BOARD: &str = "mock-board-b";
const SECTORS: u32 = 4096;
const WRITE_CHUNK: usize = 128 * 512;

/// Explicit handshakes keep concurrency tests independent of scheduler timing.
struct Gate {
    entered: Semaphore,
    release: Semaphore,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            entered: Semaphore::new(0),
            release: Semaphore::new(0),
        })
    }

    async fn pause(&self) {
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
    }

    async fn wait_until_entered(&self) {
        tokio::time::timeout(Duration::from_secs(2), self.entered.acquire())
            .await
            .expect("mock operation did not reach its gate")
            .unwrap()
            .forget();
    }

    fn resume(&self) {
        self.release.add_permits(1);
    }
}

enum ReadyBehavior {
    Pause(Arc<Gate>),
    Fail,
    Panic,
}

struct MockState {
    mode: String,
    storage: StorageIndex,
    sectors: u32,
    block_size: u16,
    flash_unavailable: bool,
    flash_probes: usize,
    flash_id: [u8; 5],
    direct_lba: bool,
    bytes: Vec<u8>,
    ready: VecDeque<ReadyBehavior>,
    first_write_gate: Option<Arc<Gate>>,
    corrupt_readback: bool,
    writes: Vec<(u32, usize)>,
    vendor_writes: Vec<(u32, Vec<u8>)>,
    vendor_short_write: bool,
    extra_capabilities: [u8; 8],
    secure_enabled: bool,
    secure_queries: usize,
    serial_log: Vec<u8>,
    log_reads: usize,
    log_gate: Option<Arc<Gate>>,
    usb3_speed: Option<bool>,
    usb3_tags: Vec<[u8; 8]>,
    lba_erases: Vec<(u32, u16)>,
    block_erases: Vec<(u32, u16)>,
    controls: Vec<u16>,
    resets: usize,
    reconnects: usize,
    maskrom_reconnects: usize,
    maskrom_reconnect_error: bool,
    maskrom_gate: Option<Arc<Gate>>,
    loader_control_error: bool,
    refreshed_geometry: Option<(StorageIndex, u32, u16)>,
    raw_ready: bool,
    usb_instance: u64,
    instance_available: bool,
    raw_pages: BTreeMap<u32, Vec<u8>>,
    raw_erases: Vec<(u32, u16)>,
    storage_switches: Vec<StorageIndex>,
    storage_switch_error: bool,
    steps: Vec<&'static str>,
    opens: Vec<String>,
    active_connections: usize,
}

impl Default for MockState {
    fn default() -> Self {
        Self {
            mode: "loader".into(),
            storage: StorageIndex::Emmc,
            sectors: SECTORS,
            block_size: 256,
            flash_unavailable: false,
            flash_probes: 0,
            flash_id: *b"EMMC ",
            direct_lba: true,
            bytes: vec![0; SECTORS as usize * 512],
            ready: VecDeque::new(),
            first_write_gate: None,
            corrupt_readback: false,
            writes: Vec::new(),
            vendor_writes: Vec::new(),
            vendor_short_write: false,
            extra_capabilities: [0; 8],
            secure_enabled: false,
            secure_queries: 0,
            serial_log: Vec::new(),
            log_reads: 0,
            log_gate: None,
            usb3_speed: Some(false),
            usb3_tags: Vec::new(),
            lba_erases: Vec::new(),
            block_erases: Vec::new(),
            controls: Vec::new(),
            resets: 0,
            reconnects: 0,
            maskrom_reconnects: 0,
            maskrom_reconnect_error: false,
            maskrom_gate: None,
            loader_control_error: false,
            refreshed_geometry: None,
            raw_ready: false,
            usb_instance: 1,
            instance_available: true,
            raw_pages: BTreeMap::new(),
            raw_erases: Vec::new(),
            storage_switches: Vec::new(),
            storage_switch_error: false,
            steps: Vec::new(),
            opens: Vec::new(),
            active_connections: 0,
        }
    }
}

struct MockProvider(Arc<Mutex<MockState>>);
struct MockDevice(Arc<Mutex<MockState>>);

#[async_trait::async_trait]
impl DeviceProvider for MockProvider {
    async fn list(&self) -> Result<Vec<DeviceDescriptor>> {
        let mode = self.0.lock().unwrap().mode.clone();
        Ok([BOARD, OTHER_BOARD]
            .into_iter()
            .map(|id| DeviceDescriptor {
                id: id.into(),
                mode: mode.clone(),
                label: format!("Mock {id}"),
            })
            .collect())
    }

    async fn open(&self, id: &str) -> Result<Connection> {
        if ![BOARD, OTHER_BOARD].contains(&id) {
            return Err(NativeError::new(
                "device_disconnected",
                "Unknown mock target",
            ));
        }
        let mut state = self.0.lock().unwrap();
        state.opens.push(id.into());
        state.active_connections += 1;
        Ok(Connection(Box::new(MockDevice(self.0.clone()))))
    }
}

impl Drop for MockDevice {
    fn drop(&mut self) {
        self.0.lock().unwrap().active_connections -= 1;
    }
}

#[async_trait::async_trait]
impl DeviceIo for MockDevice {
    async fn is_maskrom(&mut self) -> rkdevtool_core::Result<bool> {
        Ok(self.0.lock().unwrap().mode == "maskrom")
    }
    fn usb3_ready(&self) -> Option<bool> {
        self.0.lock().unwrap().usb3_speed
    }
    fn connection_instance(&self) -> Option<String> {
        let state = self.0.lock().unwrap();
        state
            .instance_available
            .then(|| format!("mock-instance-{}", state.usb_instance))
    }
    async fn test_unit_ready(&mut self) -> rkdevtool_core::Result<()> {
        let behavior = self.0.lock().unwrap().ready.pop_front();
        match behavior {
            Some(ReadyBehavior::Pause(gate)) => gate.pause().await,
            Some(ReadyBehavior::Fail) => return Err(CoreError::transport("Mock device failure")),
            Some(ReadyBehavior::Panic) => panic!("Mock device panic"),
            None => {}
        }
        Ok(())
    }

    async fn chip_info(&mut self) -> rkdevtool_core::Result<ChipInfo> {
        Ok(ChipInfo::from_bytes([0x35; 16]))
    }

    async fn flash_id(&mut self) -> rkdevtool_core::Result<FlashId> {
        Ok(FlashId::from_bytes(self.0.lock().unwrap().flash_id))
    }

    async fn flash_info(&mut self) -> rkdevtool_core::Result<FlashInfo> {
        let mut state = self.0.lock().unwrap();
        state.flash_probes += 1;
        if state.flash_unavailable {
            return Err(CoreError::transport("Maskrom has no flash interface"));
        }
        let mut bytes = [0; 11];
        bytes[..4].copy_from_slice(&state.sectors.to_le_bytes());
        bytes[4..6].copy_from_slice(&state.block_size.to_le_bytes());
        Ok(FlashInfo::from_bytes(bytes))
    }

    async fn capability(&mut self) -> rkdevtool_core::Result<Capability> {
        let state = self.0.lock().unwrap();
        let mut capabilities = state.extra_capabilities;
        capabilities[0] |= u8::from(state.direct_lba);
        capabilities[1] |= 1;
        Ok(Capability::from_bytes(capabilities))
    }

    async fn read_secure_mode(&mut self) -> rkdevtool_core::Result<bool> {
        let mut state = self.0.lock().unwrap();
        state.secure_queries += 1;
        Ok(state.secure_enabled)
    }

    async fn read_com_log(&mut self, data: &mut [u8]) -> rkdevtool_core::Result<()> {
        let gate = {
            let mut state = self.0.lock().unwrap();
            state.log_reads += 1;
            assert_eq!(data.len(), 65536);
            data.fill(0);
            data[..state.serial_log.len()].copy_from_slice(&state.serial_log);
            state.log_gate.take()
        };
        if let Some(gate) = gate {
            gate.pause().await;
        }
        Ok(())
    }

    async fn switch_usb3(&mut self, tag: [u8; 8]) -> rkdevtool_core::Result<bool> {
        let mut state = self.0.lock().unwrap();
        state.usb3_tags.push(tag);
        state.usb3_speed = Some(true);
        Ok(true)
    }

    async fn storage(&mut self) -> rkdevtool_core::Result<StorageIndex> {
        Ok(self.0.lock().unwrap().storage)
    }

    async fn switch_storage(&mut self, storage: StorageIndex) -> rkdevtool_core::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.storage_switches.push(storage);
        if state.storage_switch_error {
            return Err(CoreError::transport(
                "Firmware Loader cannot select the original storage",
            ));
        }
        state.storage = storage;
        Ok(())
    }

    async fn read_lba(&mut self, start: u32, data: &mut [u8]) -> rkdevtool_core::Result<u32> {
        let state = self.0.lock().unwrap();
        let offset = start as usize * 512;
        let bytes = state
            .bytes
            .get(offset..offset + data.len())
            .ok_or_else(|| CoreError::transport("Mock read outside storage"))?;
        data.copy_from_slice(bytes);
        if state.corrupt_readback && !state.writes.is_empty() && !data.is_empty() {
            data[0] ^= 1;
        }
        Ok(data.len() as u32)
    }

    async fn write_lba(&mut self, start: u32, data: &[u8]) -> rkdevtool_core::Result<u32> {
        if start == 0xfff0_0001 {
            let mut state = self.0.lock().unwrap();
            state.vendor_writes.push((start, data.to_vec()));
            return Ok(if state.vendor_short_write {
                data.len() - 1
            } else {
                data.len()
            } as u32);
        }
        let gate = {
            let mut state = self.0.lock().unwrap();
            let offset = start as usize * 512;
            state
                .bytes
                .get_mut(offset..offset + data.len())
                .ok_or_else(|| CoreError::transport("Mock write outside storage"))?
                .copy_from_slice(data);
            state.writes.push((start, data.len()));
            state.first_write_gate.take()
        };
        if let Some(gate) = gate {
            gate.pause().await;
        }
        Ok(data.len() as u32)
    }

    async fn erase_lba(&mut self, start: u32, count: u16) -> rkdevtool_core::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.lba_erases.push((start, count));
        state.bytes[start as usize * 512..(start as usize + count as usize) * 512].fill(0xff);
        Ok(())
    }

    async fn erase_force(&mut self, start: u32, count: u16) -> rkdevtool_core::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.block_erases.push((start, count));
        let block_bytes = state.block_size as usize * 512;
        state.bytes[start as usize * block_bytes..(start as usize + count as usize) * block_bytes]
            .fill(0xff);
        Ok(())
    }

    async fn write_maskrom_area(&mut self, area: u16, _: &[u8]) -> rkdevtool_core::Result<()> {
        let mut state = self.0.lock().unwrap();
        state
            .steps
            .push(if area == 0x471 { "ram471" } else { "ram472" });
        if state.loader_control_error {
            return Err(CoreError::transport("RAM Loader control transfer failed"));
        }
        state.controls.push(area);
        Ok(())
    }

    async fn erase_block(
        &mut self,
        _: u8,
        start: u32,
        count: u16,
        _: bool,
    ) -> rkdevtool_core::Result<()> {
        let mut state = self.0.lock().unwrap();
        if !state.raw_ready {
            return Err(CoreError::transport(
                "Existing Loader rejects raw NAND erase",
            ));
        }
        state.steps.push("idblock");
        state.raw_erases.push((start, count));
        let block_size = u32::from(state.block_size);
        state.raw_pages.retain(|sector, _| {
            *sector < start * block_size || *sector >= (start + u32::from(count)) * block_size
        });
        Ok(())
    }

    async fn read_sector(
        &mut self,
        _: u8,
        start: u32,
        bytes: &mut [u8],
    ) -> rkdevtool_core::Result<u32> {
        let state = self.0.lock().unwrap();
        let data = state
            .raw_pages
            .get(&start)
            .ok_or_else(|| CoreError::transport("Raw NAND sector was not written"))?;
        if data.len() != bytes.len() {
            return Err(CoreError::transport("Unexpected raw read length"));
        }
        bytes.copy_from_slice(data);
        Ok(bytes.len() as u32)
    }

    async fn write_sector(
        &mut self,
        _: u8,
        start: u32,
        bytes: &[u8],
    ) -> rkdevtool_core::Result<u32> {
        let mut state = self.0.lock().unwrap();
        if !state.raw_ready {
            return Err(CoreError::transport(
                "Existing Loader rejects raw NAND writes",
            ));
        }
        state.raw_pages.insert(start, bytes.to_vec());
        Ok(bytes.len() as u32)
    }

    async fn reset_device(&mut self, opcode: ResetOpcode) -> rkdevtool_core::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.resets += 1;
        state.usb_instance += 1;
        if opcode == ResetOpcode::Maskrom {
            state.steps.push("reset_maskrom");
            state.flash_unavailable = true;
            state.raw_ready = false;
            state.mode = "maskrom".into();
        } else {
            state.steps.push("reset_final");
        }
        Ok(())
    }

    async fn reconnect(&mut self) -> rkdevtool_core::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.reconnects += 1;
        state.usb_instance += 1;
        state.steps.push("loader_ready");
        state.mode = "loader".into();
        state.flash_unavailable = false;
        state.raw_ready = state.controls.contains(&0x472);
        if let Some((storage, sectors, block)) = state.refreshed_geometry.take() {
            state.storage = storage;
            state.sectors = sectors;
            state.block_size = block;
            state.bytes.resize(sectors as usize * 512, 0);
        }
        Ok(())
    }

    async fn reconnect_maskrom(&mut self) -> rkdevtool_core::Result<()> {
        let gate = self.0.lock().unwrap().maskrom_gate.take();
        if let Some(gate) = gate {
            gate.pause().await;
        }
        let mut state = self.0.lock().unwrap();
        state.maskrom_reconnects += 1;
        state.steps.push("maskrom_ready");
        if state.maskrom_reconnect_error {
            return Err(CoreError::transport(
                "Selected target did not re-enumerate in Maskrom",
            ));
        }
        Ok(())
    }

    async fn sleep(&mut self, _: Duration) -> rkdevtool_core::Result<()> {
        tokio::task::yield_now().await;
        Ok(())
    }
}

fn fixture() -> (tempfile::TempDir, NativeService, Arc<Mutex<MockState>>) {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(Mutex::new(MockState::default()));
    let service = NativeService::with_provider(
        directory.path().to_path_buf(),
        Arc::new(MockProvider(state.clone())),
    );
    (directory, service, state)
}

fn test_request(device: &str) -> OperationRequest {
    OperationRequest::Query {
        device_id: device.into(),
        query: DeviceQuery::Test,
    }
}

fn write_request(path: &Path) -> OperationRequest {
    OperationRequest::WriteImage {
        device_id: BOARD.into(),
        path: path.into(),
        partition: None,
        address: Some(128),
        storage: None,
        no_reboot: false,
        verify: true,
    }
}

fn row(name: &str, path: &Path, address: &str) -> ImageRow {
    ImageRow {
        enabled: true,
        storage: "EMMC".into(),
        address: address.into(),
        name: name.into(),
        path: path.into(),
    }
}

fn batch(rows: Vec<ImageRow>) -> OperationRequest {
    OperationRequest::DownloadImages {
        device_id: BOARD.into(),
        rows,
        force_by_address: true,
        no_reboot: false,
        verify: true,
    }
}

fn valid_loader() -> Vec<u8> {
    let mut bytes = vec![0; 224];
    bytes[..4].copy_from_slice(b"BOOT");
    bytes[4..6].copy_from_slice(&102u16.to_le_bytes());
    for (index, table) in [25, 31].into_iter().enumerate() {
        let offset = 102 + index * 57;
        bytes[table] = 1;
        bytes[table + 1..table + 5].copy_from_slice(&(offset as u32).to_le_bytes());
        bytes[table + 5] = 57;
        bytes[offset] = 57;
        bytes[offset + 45..offset + 49].copy_from_slice(&(216 + index as u32 * 4).to_le_bytes());
        bytes[offset + 49..offset + 53].copy_from_slice(&4u32.to_le_bytes());
    }
    bytes.extend_from_slice(&rkdevtool_formats::rkaf::update_crc(0, &bytes).to_le_bytes());
    bytes
}

fn single_member_rkaf(path: &str, payload: &[u8]) -> Vec<u8> {
    use rkdevtool_formats::rkaf::{RkafHeader, UPDATE_HEADER_SIZE};
    let mut header = RkafHeader::default();
    header.num_parts = 1;
    let part = &mut header.parts[0];
    part.name[..6].copy_from_slice(b"loader");
    part.full_path[..path.len()].copy_from_slice(path.as_bytes());
    part.part_offset = UPDATE_HEADER_SIZE as u32;
    part.part_byte_count = payload.len() as u32;
    part.padded_size = payload.len().div_ceil(2048) as u32;
    part.flash_offset = u32::MAX;
    let mut bytes = vec![0; UPDATE_HEADER_SIZE];
    bytes.extend_from_slice(payload);
    bytes.resize(bytes.len().next_multiple_of(2048), 0);
    header.length = bytes.len() as u32;
    bytes[..UPDATE_HEADER_SIZE].copy_from_slice(&header.encode().unwrap());
    bytes.extend_from_slice(&[0; 4]);
    bytes
}

fn wrap_rkfw(rkaf: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; 102];
    bytes[..4].copy_from_slice(b"RKFW");
    bytes[0x21..0x25].copy_from_slice(&102u32.to_le_bytes());
    bytes[0x25..0x29].copy_from_slice(&(rkaf.len() as u32).to_le_bytes());
    bytes.extend_from_slice(rkaf);
    bytes
}

fn flashing_loader() -> Vec<u8> {
    let mut bytes = vec![0; 102 + 4 * 57 + 16];
    bytes[..4].copy_from_slice(b"BOOT");
    bytes[4..6].copy_from_slice(&102u16.to_le_bytes());
    for (table, offset, count) in [(25, 102u32, 1), (31, 159, 1), (37, 216, 2)] {
        bytes[table] = count;
        bytes[table + 1..table + 5].copy_from_slice(&offset.to_le_bytes());
        bytes[table + 5] = 57;
    }
    for (index, name) in ["DDR", "UsbPlug", "FlashData", "FlashBoot"]
        .iter()
        .enumerate()
    {
        let offset = 102 + index * 57;
        bytes[offset] = 57;
        for (at, ch) in name.encode_utf16().enumerate() {
            bytes[offset + 5 + at * 2..offset + 7 + at * 2].copy_from_slice(&ch.to_le_bytes());
        }
        bytes[offset + 45..offset + 49].copy_from_slice(&(330 + index as u32 * 4).to_le_bytes());
        bytes[offset + 49..offset + 53].copy_from_slice(&4u32.to_le_bytes());
    }
    bytes[330..].fill(0x5a);
    bytes.extend_from_slice(&rkdevtool_formats::rkaf::update_crc(0, &bytes).to_le_bytes());
    bytes
}

fn flash_package(loader: Option<&[u8]>, image_sector: u32) -> Vec<u8> {
    use rkdevtool_formats::rkaf::{RkafHeader, UPDATE_HEADER_SIZE};
    let image = [0xa5; 512];
    let mut members = Vec::new();
    if let Some(loader) = loader {
        members.push(("loader", "MiniLoaderAll.bin", u32::MAX, loader));
    }
    members.push(("boot", "boot.img", image_sector, image.as_slice()));
    let mut header = RkafHeader::default();
    header.num_parts = members.len() as u32;
    let mut bytes = vec![0; UPDATE_HEADER_SIZE];
    for (index, (name, path, sector, payload)) in members.into_iter().enumerate() {
        let part = &mut header.parts[index];
        part.name[..name.len()].copy_from_slice(name.as_bytes());
        part.full_path[..path.len()].copy_from_slice(path.as_bytes());
        part.flash_offset = sector;
        part.flash_size = if sector == u32::MAX { 0 } else { 8 };
        part.part_offset = bytes.len() as u32;
        part.part_byte_count = payload.len() as u32;
        part.padded_size = payload.len().div_ceil(2048) as u32;
        bytes.extend_from_slice(payload);
        bytes.resize(bytes.len().next_multiple_of(2048), 0);
    }
    header.length = bytes.len() as u32;
    bytes[..UPDATE_HEADER_SIZE].copy_from_slice(&header.encode().unwrap());
    bytes.extend_from_slice(&[0; 4]);
    bytes
}

fn upgrade_request(path: PathBuf, no_reboot: bool) -> OperationRequest {
    OperationRequest::Upgrade {
        device_id: BOARD.into(),
        path,
        no_reboot,
        verify: true,
    }
}

fn use_nand(state: &Arc<Mutex<MockState>>) {
    let mut mock = state.lock().unwrap();
    mock.storage = StorageIndex::MtdBlkSpiNand;
    mock.flash_id = *b"NAND ";
    mock.direct_lba = false;
}

#[tokio::test]
async fn nand_firmware_prepare_requests_a_ram_loader_refresh_without_any_mutations() {
    let (directory, service, state) = fixture();
    use_nand(&state);
    let path = directory.path().join("update.img");
    tokio::fs::write(&path, flash_package(Some(&flashing_loader()), 128))
        .await
        .unwrap();
    let plan = service.prepare(upgrade_request(path, false)).await.unwrap();
    assert!(plan.needs_loader);
    assert_eq!(plan.summary["ready"], false);
    assert_eq!(plan.summary["reason"], "loader_refresh_required");
    let stored = service
        .inner
        .state()
        .plans
        .get(&plan.plan_id)
        .unwrap()
        .clone();
    assert!(stored.flash.is_none());
    assert!(stored.geometry.is_none());
    let mock = state.lock().unwrap();
    assert_eq!(mock.resets, 0);
    assert!(mock.controls.is_empty() && mock.writes.is_empty() && mock.raw_erases.is_empty());
}

#[tokio::test]
async fn explicitly_downloaded_package_loader_makes_a_nand_plan_ready_without_another_reset() {
    let (directory, service, state) = fixture();
    use_nand(&state);
    let path = directory.path().join("update.img");
    tokio::fs::write(&path, flash_package(Some(&flashing_loader()), 128))
        .await
        .unwrap();
    service
        .run(OperationRequest::Reboot {
            device_id: BOARD.into(),
            maskrom: true,
        })
        .await
        .unwrap();
    service
        .run(OperationRequest::DownloadLoader {
            device_id: BOARD.into(),
            path: path.clone(),
        })
        .await
        .unwrap();
    let plan = service.prepare(upgrade_request(path, true)).await.unwrap();
    assert!(!plan.needs_loader);
    assert_eq!(plan.summary["ready"], true);
    let task = service.start_plan(&plan.plan_id, None).await.unwrap();
    assert_eq!(finish(&service, &task).await.state, TaskState::Completed);
    let mock = state.lock().unwrap();
    assert_eq!(
        mock.resets, 1,
        "only explicit enter-Maskrom should reset the board"
    );
    assert_eq!(mock.maskrom_reconnects, 1);
    assert_eq!(mock.reconnects, 1);
    assert_eq!(mock.controls, [0x471, 0x472]);
    assert_eq!(mock.writes, [(128, 512)]);
}

#[tokio::test]
async fn loader_only_batch_reuses_the_same_firmware_loader_without_reset_or_ram_retransfer() {
    for stale_maskrom_descriptor in [false, true] {
        let (directory, service, state) = fixture();
        use_nand(&state);
        {
            let mut mock = state.lock().unwrap();
            mock.mode = "maskrom".into();
            mock.flash_unavailable = true;
        }
        let loader = flashing_loader();
        let loader_path = directory.path().join("download.bin");
        let firmware_path = directory.path().join("update.img");
        tokio::fs::write(&loader_path, &loader).await.unwrap();
        tokio::fs::write(&firmware_path, flash_package(Some(&loader), 128))
            .await
            .unwrap();
        let mut loader_row = row("Loader", &loader_path, "0");
        loader_row.storage = "SPINAND".into();
        let downloaded = service.run(batch(vec![loader_row])).await.unwrap();
        assert_eq!(downloaded["loader_downloaded"], true);
        assert_eq!(downloaded["rebooted"], false);
        {
            let mut mock = state.lock().unwrap();
            if stale_maskrom_descriptor {
                mock.mode = "maskrom".into();
            }
            // A working RAM Loader must not be sent Maskrom control writes again.
            mock.loader_control_error = true;
        }
        let plan = service
            .prepare(upgrade_request(firmware_path, true))
            .await
            .unwrap();
        assert!(!plan.needs_loader);
        assert_eq!(plan.summary["ready"], true);
        let task = service.start_plan(&plan.plan_id, None).await.unwrap();
        assert_eq!(finish(&service, &task).await.state, TaskState::Completed);
        let mock = state.lock().unwrap();
        assert_eq!(mock.resets, 0);
        assert_eq!(mock.maskrom_reconnects, 0);
        assert_eq!(mock.reconnects, 1);
        assert_eq!(mock.controls, [0x471, 0x472]);
        assert_eq!(mock.writes, [(128, 512)]);
    }
}

#[tokio::test]
async fn ram_loader_provenance_requires_same_instance_payload_and_physical_target() {
    let (directory, service, state) = fixture();
    use_nand(&state);
    {
        let mut mock = state.lock().unwrap();
        mock.mode = "maskrom".into();
        mock.flash_unavailable = true;
    }
    let loader = flashing_loader();
    let path = directory.path().join("update.img");
    let bare_loader = directory.path().join("MiniLoaderAll.bin");
    tokio::fs::write(&path, flash_package(Some(&loader), 128))
        .await
        .unwrap();
    tokio::fs::write(&bare_loader, &loader).await.unwrap();
    service
        .run(OperationRequest::DownloadLoader {
            device_id: BOARD.into(),
            path: bare_loader,
        })
        .await
        .unwrap();
    assert_eq!(
        service
            .prepare(upgrade_request(path.clone(), true))
            .await
            .unwrap()
            .summary["ready"],
        true
    );
    let other_target = OperationRequest::Upgrade {
        device_id: OTHER_BOARD.into(),
        path: path.clone(),
        no_reboot: true,
        verify: true,
    };
    assert_eq!(
        service.prepare(other_target).await.unwrap().summary["reason"],
        "loader_refresh_required"
    );
    let mut changed = loader;
    let (payload, crc) = changed.split_last_chunk_mut::<4>().unwrap();
    payload[330] ^= 0x5a;
    crc.copy_from_slice(&rkdevtool_formats::rkaf::update_crc(0, payload).to_le_bytes());
    let changed_path = directory.path().join("changed.img");
    tokio::fs::write(&changed_path, flash_package(Some(&changed), 128))
        .await
        .unwrap();
    assert_eq!(
        service
            .prepare(upgrade_request(changed_path, true))
            .await
            .unwrap()
            .summary["reason"],
        "loader_refresh_required"
    );
    state.lock().unwrap().usb_instance += 1;
    assert_eq!(
        service
            .prepare(upgrade_request(path, true))
            .await
            .unwrap()
            .summary["reason"],
        "loader_refresh_required"
    );
    let mock = state.lock().unwrap();
    assert_eq!(mock.resets, 0);
    assert!(mock.writes.is_empty() && mock.raw_erases.is_empty());
}

#[tokio::test]
async fn a_transport_without_an_instance_token_never_reuses_cached_ram_loader_provenance() {
    let (directory, service, state) = fixture();
    use_nand(&state);
    state.lock().unwrap().instance_available = false;
    {
        let mut mock = state.lock().unwrap();
        mock.mode = "maskrom".into();
        mock.flash_unavailable = true;
    }
    let path = directory.path().join("update.img");
    tokio::fs::write(&path, flash_package(Some(&flashing_loader()), 128))
        .await
        .unwrap();
    service
        .run(OperationRequest::DownloadLoader {
            device_id: BOARD.into(),
            path: path.clone(),
        })
        .await
        .unwrap();
    assert!(service.inner.state().ram_loaders.is_empty());
    assert_eq!(
        service
            .prepare(upgrade_request(path, true))
            .await
            .unwrap()
            .summary["reason"],
        "loader_refresh_required"
    );
}

#[tokio::test]
async fn explicit_enter_maskrom_does_not_complete_until_the_bound_interface_reenumerates() {
    let (_directory, service, state) = fixture();
    let gate = Gate::new();
    state.lock().unwrap().maskrom_gate = Some(gate.clone());
    let task = service
        .start(OperationRequest::Reboot {
            device_id: BOARD.into(),
            maskrom: true,
        })
        .await
        .unwrap();
    gate.wait_until_entered().await;
    assert!(!service.get_task(&task.task_id).unwrap().state.is_terminal());
    assert!(service.is_device_busy(BOARD));
    gate.resume();
    assert_eq!(finish(&service, &task).await.state, TaskState::Completed);
    state.lock().unwrap().maskrom_reconnect_error = true;
    let failed = service
        .run(OperationRequest::Reboot {
            device_id: BOARD.into(),
            maskrom: true,
        })
        .await
        .unwrap_err();
    assert!(failed.message.contains("re-enumerate"));
    let mock = state.lock().unwrap();
    assert!(mock.controls.is_empty() && mock.writes.is_empty());
}

#[tokio::test]
async fn nand_firmware_uses_the_packaged_ram_loader_before_raw_persistence() {
    for stale_maskrom_descriptor in [false, true] {
        let (directory, service, state) = fixture();
        use_nand(&state);
        if stale_maskrom_descriptor {
            state.lock().unwrap().mode = "maskrom".into();
        }
        let path = directory.path().join("update.img");
        tokio::fs::write(&path, flash_package(Some(&flashing_loader()), 128))
            .await
            .unwrap();
        let mut events = service.subscribe();
        let result = service.run(upgrade_request(path, true)).await.unwrap();
        // no_reboot preserves the final running Loader, while the initial
        // transition is required to load the firmware's NAND-capable usbplug.
        assert_eq!(result["rebooted"], false);
        let mock = state.lock().unwrap();
        assert_eq!(mock.resets, 1);
        assert_eq!(mock.maskrom_reconnects, 1);
        assert_eq!(mock.reconnects, 1);
        assert_eq!(
            &mock.steps[..5],
            &[
                "reset_maskrom",
                "maskrom_ready",
                "ram471",
                "ram472",
                "loader_ready"
            ]
        );
        assert!(mock.steps[5..].iter().all(|step| *step == "idblock"));
        assert!(!mock.raw_erases.is_empty());
        assert_eq!(mock.writes, [(128, 512)]);
        assert!(mock.opens.iter().all(|id| id == BOARD));
        drop(mock);
        assert!(std::iter::from_fn(|| events.try_recv().ok()).any(|event| {
            event
                .progress
                .is_some_and(|progress| progress.stage == "loader_refresh")
        }));
    }
}

#[tokio::test]
async fn nand_refresh_reprepares_against_the_new_loader_geometry() {
    let (directory, service, state) = fixture();
    use_nand(&state);
    state.lock().unwrap().refreshed_geometry = Some((StorageIndex::SpiNand, 1024, 128));
    let path = directory.path().join("update.img");
    tokio::fs::write(&path, flash_package(Some(&flashing_loader()), 2048))
        .await
        .unwrap();
    let plan = service.prepare(upgrade_request(path, false)).await.unwrap();
    let task = service.start_plan(&plan.plan_id, None).await.unwrap();
    let outcome = finish(&service, &task).await;
    assert_eq!(outcome.state, TaskState::Failed);
    let error = outcome.error.unwrap();
    assert_eq!(error.code, "invalid_input");
    assert!(error.message.contains("flash capacity"));
    let mock = state.lock().unwrap();
    assert_eq!(mock.resets, 1);
    assert_eq!(mock.maskrom_reconnects, 1);
    assert!(mock.writes.is_empty() && mock.raw_erases.is_empty());
}

#[tokio::test]
async fn failed_nand_maskrom_transition_or_ram_download_cannot_persist_or_reboot() {
    for fail_transition in [false, true] {
        let (directory, service, state) = fixture();
        use_nand(&state);
        {
            let mut mock = state.lock().unwrap();
            mock.maskrom_reconnect_error = fail_transition;
            mock.loader_control_error = !fail_transition;
        }
        let path = directory.path().join("update.img");
        tokio::fs::write(&path, flash_package(Some(&flashing_loader()), 128))
            .await
            .unwrap();
        assert!(service.run(upgrade_request(path, false)).await.is_err());
        let mock = state.lock().unwrap();
        assert_eq!(mock.resets, 1);
        assert!(mock.writes.is_empty() && mock.raw_erases.is_empty() && mock.lba_erases.is_empty());
        assert!(!mock.steps.contains(&"reset_final"));
    }
}

#[tokio::test]
async fn nand_upgrade_restores_the_selected_media_after_loader_defaults_to_emmc() {
    for reject_selection in [false, true] {
        let (directory, service, state) = fixture();
        use_nand(&state);
        {
            let mut mock = state.lock().unwrap();
            mock.refreshed_geometry = Some((StorageIndex::Emmc, SECTORS, 256));
            mock.storage_switch_error = reject_selection;
        }
        let path = directory.path().join("update.img");
        tokio::fs::write(&path, flash_package(Some(&flashing_loader()), 128))
            .await
            .unwrap();
        let result = service.run(upgrade_request(path, true)).await;
        let mock = state.lock().unwrap();
        assert_eq!(mock.storage_switches, [StorageIndex::MtdBlkSpiNand]);
        assert_eq!(mock.resets, 1);
        if reject_selection {
            assert!(result.is_err());
            assert!(mock.writes.is_empty() && mock.raw_erases.is_empty());
        } else {
            assert!(result.is_ok());
            assert_eq!(mock.storage, StorageIndex::MtdBlkSpiNand);
            assert!(!mock.raw_erases.is_empty());
            assert_eq!(mock.writes, [(128, 512)]);
        }
    }
}

#[tokio::test]
async fn cancelling_the_maskrom_transition_stops_before_ram_and_persistent_writes() {
    let (directory, service, state) = fixture();
    use_nand(&state);
    let gate = Gate::new();
    state.lock().unwrap().maskrom_gate = Some(gate.clone());
    let path = directory.path().join("update.img");
    tokio::fs::write(&path, flash_package(Some(&flashing_loader()), 128))
        .await
        .unwrap();
    let cancellation = CancellationToken::default();
    let task = service
        .start_with_cancellation(upgrade_request(path, false), cancellation.clone())
        .await
        .unwrap();
    gate.wait_until_entered().await;
    cancellation.cancel();
    gate.resume();
    let outcome = finish(&service, &task).await;
    assert_eq!(outcome.state, TaskState::Cancelled);
    let mock = state.lock().unwrap();
    assert_eq!(mock.resets, 1);
    assert!(mock.controls.is_empty() && mock.writes.is_empty() && mock.raw_erases.is_empty());
    assert!(!mock.steps.contains(&"reset_final"));
}

#[tokio::test]
async fn invalid_packaged_ram_entries_are_rejected_before_a_nand_reset() {
    let (directory, service, state) = fixture();
    use_nand(&state);
    let mut loader = flashing_loader();
    loader[159 + 45..159 + 49].copy_from_slice(&u32::MAX.to_le_bytes());
    let path = directory.path().join("bad-loader.img");
    tokio::fs::write(&path, flash_package(Some(&loader), 128))
        .await
        .unwrap();
    assert!(service
        .prepare(upgrade_request(path.clone(), false))
        .await
        .is_err());
    assert!(service.run(upgrade_request(path, false)).await.is_err());
    let mock = state.lock().unwrap();
    assert_eq!(mock.resets, 0);
    assert!(mock.controls.is_empty() && mock.writes.is_empty() && mock.raw_erases.is_empty());
}

#[tokio::test]
async fn nand_without_packaged_loader_and_emmc_keep_the_existing_loader() {
    for nand in [false, true] {
        let (directory, service, state) = fixture();
        if nand {
            use_nand(&state);
        }
        let loader = flashing_loader();
        let path = directory.path().join("update.img");
        tokio::fs::write(
            &path,
            flash_package((!nand).then_some(loader.as_slice()), 128),
        )
        .await
        .unwrap();
        let plan = service.prepare(upgrade_request(path, true)).await.unwrap();
        assert!(!plan.needs_loader);
        assert_eq!(plan.summary["ready"], true);
        let task = service.start_plan(&plan.plan_id, None).await.unwrap();
        assert_eq!(finish(&service, &task).await.state, TaskState::Completed);
        let mock = state.lock().unwrap();
        assert_eq!(mock.resets, 0);
        assert_eq!(mock.maskrom_reconnects, 0);
        assert!(mock.controls.is_empty());
        assert!(mock.writes.contains(&(128, 512)));
    }
}

#[tokio::test]
async fn firmware_container_loader_download_is_ram_only_for_rkaf_and_rkfw() {
    let package = single_member_rkaf("Image/MiniLoaderAll.bin", &valid_loader());
    for bytes in [package.clone(), wrap_rkfw(&package)] {
        let (directory, service, state) = fixture();
        {
            let mut mock = state.lock().unwrap();
            mock.mode = "maskrom".into();
            mock.flash_unavailable = true;
        }
        let path = directory.path().join("update.img");
        tokio::fs::write(&path, bytes).await.unwrap();
        let result = service
            .run(OperationRequest::DownloadLoader {
                device_id: BOARD.into(),
                path,
            })
            .await
            .unwrap();
        assert_eq!(result["loader_downloaded"], true);
        assert_eq!(result["rebooted"], false);
        let mock = state.lock().unwrap();
        assert_eq!(mock.controls, [0x471, 0x472]);
        assert_eq!(mock.reconnects, 1);
        assert!(mock.writes.is_empty());
        assert!(mock.block_erases.is_empty());
        assert!(mock.lba_erases.is_empty());
        assert_eq!(mock.resets, 0);
    }
}

#[tokio::test]
async fn firmware_without_loader_or_with_invalid_loader_bounds_never_transfers_boot_data() {
    use rkdevtool_formats::rkaf::{RkafHeader, UPDATE_HEADER_SIZE};
    let missing = single_member_rkaf("Image/boot.img", &[0xa5; 512]);
    let mut invalid = single_member_rkaf("MiniLoaderAll.bin", &valid_loader());
    let mut header = RkafHeader::decode(&invalid[..UPDATE_HEADER_SIZE]).unwrap();
    header.parts[0].part_offset = 0x100000;
    invalid[..UPDATE_HEADER_SIZE].copy_from_slice(&header.encode().unwrap());
    for (bytes, code) in [(missing, "needs_loader"), (invalid, "invalid_firmware")] {
        let (directory, service, state) = fixture();
        let path = directory.path().join("update.img");
        tokio::fs::write(&path, bytes).await.unwrap();
        let error = service
            .run(OperationRequest::DownloadLoader {
                device_id: BOARD.into(),
                path,
            })
            .await
            .unwrap_err();
        assert_eq!(error.code, code);
        let mock = state.lock().unwrap();
        assert!(mock.controls.is_empty());
        assert!(mock.writes.is_empty());
        assert_eq!(mock.reconnects, 0);
        assert_eq!(mock.resets, 0);
    }
}

#[tokio::test]
async fn packaged_loader_exceeding_memory_limit_is_rejected_before_boot_transfers() {
    use rkdevtool_formats::rkaf::{RkafHeader, UPDATE_HEADER_SIZE};
    use tokio::io::AsyncWriteExt;
    let (directory, service, state) = fixture();
    let path = directory.path().join("oversized-loader.img");
    let loader_size = 32 * 1024 * 1024 + 1u32;
    let padded_size = loader_size.div_ceil(2048);
    let mut header = RkafHeader::default();
    header.num_parts = 1;
    header.length = UPDATE_HEADER_SIZE as u32 + padded_size * 2048;
    let part = &mut header.parts[0];
    part.name[..6].copy_from_slice(b"loader");
    part.full_path[..17].copy_from_slice(b"MiniLoaderAll.bin");
    part.part_offset = UPDATE_HEADER_SIZE as u32;
    part.part_byte_count = loader_size;
    part.padded_size = padded_size;
    part.flash_offset = u32::MAX;
    let mut file = tokio::fs::File::create(&path).await.unwrap();
    file.set_len(u64::from(header.length) + 4).await.unwrap();
    file.write_all(&header.encode().unwrap()).await.unwrap();
    file.flush().await.unwrap();
    drop(file);
    let error = service
        .run(OperationRequest::DownloadLoader {
            device_id: BOARD.into(),
            path,
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, "invalid_firmware");
    assert!(error.message.contains("33554432-byte"));
    let mock = state.lock().unwrap();
    assert!(mock.controls.is_empty());
    assert!(mock.writes.is_empty());
    assert_eq!(mock.resets, 0);
}

async fn finish(service: &NativeService, task: &TaskSnapshot) -> TaskSnapshot {
    let result = tokio::time::timeout(Duration::from_secs(2), service.wait_task(&task.task_id))
        .await
        .expect("mock task did not reach a terminal state")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while service.is_device_busy(&task.device_id) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("terminal task did not release its device");
    result
}

#[tokio::test]
async fn device_reservations_reject_same_target_but_allow_other_targets() {
    let (_directory, service, state) = fixture();
    let gate = Gate::new();
    state
        .lock()
        .unwrap()
        .ready
        .push_back(ReadyBehavior::Pause(gate.clone()));
    let first = service.start(test_request(BOARD)).await.unwrap();
    gate.wait_until_entered().await;

    assert_eq!(
        service.start(test_request(BOARD)).await.unwrap_err().code,
        "device_busy"
    );
    let other = service.start(test_request(OTHER_BOARD)).await.unwrap();
    assert_eq!(finish(&service, &other).await.state, TaskState::Completed);
    assert!(service.is_device_busy(BOARD));

    gate.resume();
    assert_eq!(finish(&service, &first).await.state, TaskState::Completed);
    assert_eq!(state.lock().unwrap().opens, [BOARD, OTHER_BOARD]);
    assert_eq!(state.lock().unwrap().active_connections, 0);
}

#[tokio::test]
async fn device_error_releases_connection_and_reservation_for_retry() {
    let (_directory, service, state) = fixture();
    state.lock().unwrap().ready.push_back(ReadyBehavior::Fail);
    let task = service.start(test_request(BOARD)).await.unwrap();
    let result = finish(&service, &task).await;
    assert_eq!(result.state, TaskState::Failed);
    assert_eq!(result.error.unwrap().code, "transport");
    assert_eq!(state.lock().unwrap().active_connections, 0);

    let retry = service.start(test_request(BOARD)).await.unwrap();
    assert_eq!(finish(&service, &retry).await.state, TaskState::Completed);
}

#[tokio::test]
async fn worker_panic_becomes_terminal_failure_and_releases_target() {
    let (_directory, service, state) = fixture();
    state.lock().unwrap().ready.push_back(ReadyBehavior::Panic);
    let task = service.start(test_request(BOARD)).await.unwrap();
    let result = finish(&service, &task).await;
    assert_eq!(result.state, TaskState::Failed);
    assert_eq!(result.error.unwrap().code, "worker_panicked");
    assert_eq!(state.lock().unwrap().active_connections, 0);

    let retry = service.start(test_request(BOARD)).await.unwrap();
    assert_eq!(finish(&service, &retry).await.state, TaskState::Completed);
}

#[tokio::test]
async fn cancellation_stops_real_writes_at_next_block_and_emits_one_terminal_event() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("boot.img");
    tokio::fs::write(&path, vec![0xa5; WRITE_CHUNK * 3])
        .await
        .unwrap();
    let gate = Gate::new();
    state.lock().unwrap().first_write_gate = Some(gate.clone());
    let mut events = service.subscribe();
    let task = service.start(write_request(&path)).await.unwrap();
    gate.wait_until_entered().await;
    service.cancel_task(&task.task_id).unwrap();
    gate.resume();

    let result = finish(&service, &task).await;
    assert_eq!(result.state, TaskState::Cancelled);
    assert_eq!(result.error.unwrap().code, "cancelled");
    let mock = state.lock().unwrap();
    assert_eq!(mock.writes, [(128, WRITE_CHUNK)]);
    assert_eq!(mock.resets, 0);
    assert_eq!(mock.active_connections, 0);
    drop(mock);
    assert_eq!(
        service.cancel_task(&task.task_id).unwrap().state,
        TaskState::Cancelled
    );

    let mut previous = 0;
    let mut terminal = 0;
    while let Ok(event) = events.try_recv() {
        assert_eq!(event.task_id, task.task_id);
        assert!(event.sequence > previous);
        previous = event.sequence;
        if event.kind == "finished" {
            terminal += 1;
            assert_eq!(event.snapshot.unwrap().state, TaskState::Cancelled);
        }
    }
    assert_eq!(terminal, 1);
}

#[tokio::test]
async fn prepared_image_is_read_only_and_idempotent_execution_writes_and_resets_once() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("boot.img");
    let payload = vec![0x5a; 513];
    tokio::fs::write(&path, &payload).await.unwrap();
    let prepared = service.prepare(write_request(&path)).await.unwrap();
    assert_eq!(prepared.summary["ready"], true);
    assert!(state.lock().unwrap().writes.is_empty());
    assert_eq!(state.lock().unwrap().resets, 0);
    assert!(!service.is_device_busy(BOARD));

    let first = service
        .start_plan(&prepared.plan_id, Some("flash-once".into()))
        .await
        .unwrap();
    let repeated = service
        .start_plan(&prepared.plan_id, Some("flash-once".into()))
        .await
        .unwrap();
    assert_eq!(first.task_id, repeated.task_id);
    let result = finish(&service, &first).await;
    assert_eq!(result.state, TaskState::Completed);
    assert_eq!(result.result.as_ref().unwrap()["verified"], true);
    let repeated = service
        .start_plan(&prepared.plan_id, Some("flash-once".into()))
        .await
        .unwrap();
    assert_eq!(repeated.task_id, first.task_id);
    assert_eq!(repeated.state, TaskState::Completed);
    assert_eq!(
        service
            .start_plan(&prepared.plan_id, None)
            .await
            .unwrap_err()
            .code,
        "plan_not_found"
    );

    let mock = state.lock().unwrap();
    assert_eq!(mock.writes, [(128, 1024)]);
    assert_eq!(&mock.bytes[128 * 512..128 * 512 + payload.len()], payload);
    assert!(mock.bytes[128 * 512 + payload.len()..130 * 512]
        .iter()
        .all(|byte| *byte == 0));
    assert_eq!(mock.resets, 1);
    assert_eq!(mock.active_connections, 0);
}

#[tokio::test]
async fn prepared_input_content_change_is_rejected_even_when_length_is_unchanged() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("boot.img");
    tokio::fs::write(&path, [0xa5; 512]).await.unwrap();
    let prepared = service.prepare(write_request(&path)).await.unwrap();
    tokio::fs::write(&path, [0x5a; 512]).await.unwrap();
    let task = service.start_plan(&prepared.plan_id, None).await.unwrap();
    let result = finish(&service, &task).await;
    assert_eq!(result.state, TaskState::Failed);
    assert_eq!(result.error.as_ref().unwrap().code, "invalid_input");
    assert!(result.error.unwrap().message.contains("changed"));
    let mock = state.lock().unwrap();
    assert!(mock.writes.is_empty());
    assert!(mock.controls.is_empty());
    assert_eq!(mock.resets, 0);
    assert_eq!(mock.opens, [BOARD]);
}

#[tokio::test]
async fn prepared_target_geometry_change_is_rejected_before_writing() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("boot.img");
    tokio::fs::write(&path, [0xa5; 512]).await.unwrap();
    let prepared = service.prepare(write_request(&path)).await.unwrap();
    state.lock().unwrap().sectors -= 1;
    let task = service.start_plan(&prepared.plan_id, None).await.unwrap();
    let result = finish(&service, &task).await;
    assert_eq!(result.state, TaskState::Failed);
    assert_eq!(result.error.unwrap().code, "invalid_input");
    assert!(state.lock().unwrap().writes.is_empty());
    assert_eq!(state.lock().unwrap().resets, 0);
}

#[tokio::test]
async fn prepared_target_storage_change_is_rejected_before_writing() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("boot.img");
    tokio::fs::write(&path, [0xa5; 512]).await.unwrap();
    let prepared = service.prepare(write_request(&path)).await.unwrap();
    state.lock().unwrap().storage = StorageIndex::Sd0;
    let task = service.start_plan(&prepared.plan_id, None).await.unwrap();
    let result = finish(&service, &task).await;
    assert_eq!(result.state, TaskState::Failed);
    assert_eq!(result.error.unwrap().code, "invalid_input");
    assert!(state.lock().unwrap().writes.is_empty());
    assert_eq!(state.lock().unwrap().resets, 0);
}

#[tokio::test]
async fn working_loader_with_stale_maskrom_descriptor_prepares_as_ready() {
    let (directory, service, state) = fixture();
    state.lock().unwrap().mode = "maskrom".into();
    let path = directory.path().join("boot.img");
    tokio::fs::write(&path, [0xa5; 512]).await.unwrap();
    let prepared = service.prepare(write_request(&path)).await.unwrap();
    assert!(!prepared.needs_loader);
    assert_eq!(prepared.summary["ready"], true);
    let mock = state.lock().unwrap();
    assert!(mock.controls.is_empty());
    assert!(mock.writes.is_empty());
    assert_eq!(mock.resets, 0);
}

#[tokio::test]
async fn maskrom_prepare_reports_pending_loader_without_downloading_or_mutating_device() {
    let (directory, service, state) = fixture();
    {
        let mut mock = state.lock().unwrap();
        mock.mode = "maskrom".into();
        mock.flash_unavailable = true;
    }
    let path = directory.path().join("MiniLoaderAll.bin");
    tokio::fs::write(&path, valid_loader()).await.unwrap();
    let prepared = service
        .prepare(OperationRequest::Upgrade {
            device_id: BOARD.into(),
            path,
            no_reboot: false,
            verify: true,
        })
        .await
        .unwrap();
    assert!(prepared.needs_loader);
    assert_eq!(prepared.summary["ready"], false);
    assert_eq!(prepared.summary["reason"], "needs_loader");
    assert!(!service.is_device_busy(BOARD));
    let mock = state.lock().unwrap();
    assert_eq!(mock.opens, [BOARD]);
    assert!(mock.controls.is_empty());
    assert!(mock.writes.is_empty());
    assert_eq!(mock.resets, 0);
}

#[tokio::test]
async fn named_batch_prepares_the_table_first_and_never_uses_a_stale_address() {
    let (directory, service, state) = fixture();
    let image = directory.path().join("boot.img");
    let parameter = directory.path().join("parameter.txt");
    tokio::fs::write(&image, [0xa5; 512]).await.unwrap();
    tokio::fs::write(
        &parameter,
        b"TYPE:GPT\nCMDLINE:mtdparts=:-@0x200(boot:bootable)\n",
    )
    .await
    .unwrap();
    let named = |part: &str| OperationRequest::DownloadImages {
        device_id: BOARD.into(),
        rows: vec![
            row(part, &image, "0x100"),
            row("parameter", &parameter, "0x2000"),
        ],
        force_by_address: false,
        no_reboot: false,
        verify: true,
    };
    assert!(service.run(named("missing")).await.is_err());
    let plan = service.prepare(named("boot")).await.unwrap();
    assert!(state.lock().unwrap().writes.is_empty());
    let task = service.start_plan(&plan.plan_id, None).await.unwrap();
    let result = finish(&service, &task).await;
    assert!(result.error.is_none(), "{:?}", result.error);
    let mock = state.lock().unwrap();
    assert_eq!(
        mock.writes,
        [(0, 34 * 512), (SECTORS - 33, 33 * 512), (0x200, 512)]
    );
    assert_eq!(mock.resets, 1);
}

#[tokio::test]
async fn invalid_last_batch_image_prevents_all_flash_writes() {
    let (directory, service, state) = fixture();
    let first = directory.path().join("boot.img");
    let invalid = directory.path().join("invalid-sparse.img");
    tokio::fs::write(&first, [0xa5; 512]).await.unwrap();
    let mut malformed_sparse = [0; 28];
    malformed_sparse[..4].copy_from_slice(&0xed26_ff3au32.to_le_bytes());
    tokio::fs::write(&invalid, malformed_sparse).await.unwrap();
    let task = service
        .start(batch(vec![
            row("boot", &first, "80"),
            row("rootfs", &invalid, "100"),
        ]))
        .await
        .unwrap();
    assert_eq!(finish(&service, &task).await.state, TaskState::Failed);
    let mock = state.lock().unwrap();
    assert!(mock.writes.is_empty());
    assert!(mock.controls.is_empty());
    assert_eq!(mock.resets, 0);
}

#[tokio::test]
async fn overlapping_batch_targets_fail_before_writing_either_image() {
    let (directory, service, state) = fixture();
    let first = directory.path().join("boot.img");
    let second = directory.path().join("rootfs.img");
    tokio::fs::write(&first, [0xa5; 1024]).await.unwrap();
    tokio::fs::write(&second, [0x5a; 512]).await.unwrap();
    let task = service
        .start(batch(vec![
            row("boot", &first, "80"),
            row("rootfs", &second, "81"),
        ]))
        .await
        .unwrap();
    let result = finish(&service, &task).await;
    assert_eq!(result.state, TaskState::Failed);
    assert!(result.error.unwrap().message.contains("overlap"));
    assert!(state.lock().unwrap().writes.is_empty());
    assert_eq!(state.lock().unwrap().resets, 0);
}

#[tokio::test]
async fn loader_only_batch_downloads_to_ram_without_resetting_device() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("MiniLoaderAll.bin");
    tokio::fs::write(&path, valid_loader()).await.unwrap();
    let task = service
        .start(batch(vec![row("Loader", &path, "0")]))
        .await
        .unwrap();
    let result = finish(&service, &task).await;
    assert_eq!(result.state, TaskState::Completed);
    let result = result.result.unwrap();
    assert_eq!(result["loader_downloaded"], true);
    assert_eq!(result["rebooted"], false);
    assert_eq!(result["images"].as_array().unwrap().len(), 0);
    let mock = state.lock().unwrap();
    assert_eq!(mock.controls, [0x471, 0x472]);
    assert_eq!(mock.reconnects, 1);
    assert!(mock.writes.is_empty());
    assert_eq!(mock.resets, 0);
}

#[tokio::test]
async fn standalone_loader_download_never_resets_or_persists_idblock() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("download.bin");
    tokio::fs::write(&path, valid_loader()).await.unwrap();
    let task = service
        .start(OperationRequest::DownloadLoader {
            device_id: BOARD.into(),
            path,
        })
        .await
        .unwrap();
    let result = finish(&service, &task).await;
    assert_eq!(result.state, TaskState::Completed);
    assert_eq!(result.result.unwrap()["rebooted"], false);
    let mock = state.lock().unwrap();
    assert_eq!(mock.controls, [0x471, 0x472]);
    assert_eq!(mock.reconnects, 1);
    assert!(mock.writes.is_empty());
    assert_eq!(mock.resets, 0);
}

#[tokio::test]
async fn verification_failure_preserves_failure_state_and_prevents_reboot() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("boot.img");
    tokio::fs::write(&path, [0xa5; 512]).await.unwrap();
    state.lock().unwrap().corrupt_readback = true;
    let task = service.start(write_request(&path)).await.unwrap();
    let result = finish(&service, &task).await;
    assert_eq!(result.state, TaskState::Failed);
    assert_eq!(result.error.unwrap().code, "verification_failed");
    assert_eq!(
        service.get_task(&task.task_id).unwrap().state,
        TaskState::Failed
    );
    let mock = state.lock().unwrap();
    assert_eq!(mock.writes, [(128, 512)]);
    assert_eq!(mock.resets, 0);
    assert_eq!(mock.active_connections, 0);
}

#[test]
fn dropping_old_terminal_reservation_does_not_release_a_new_owner() {
    let (_directory, service, _state) = fixture();
    let mut old = service.reserve(BOARD).unwrap();
    let old_owner = old.owner.clone();
    let task_id = service.inner.id("test-task");
    insert_task(
        &mut service.inner.state(),
        task_id.clone(),
        BOARD,
        &old.owner,
        CancellationToken::default(),
    );
    old.task_id = Some(task_id.clone());

    service
        .inner
        .update(&task_id, None, None, None, Some(Ok(json!({"ready": true}))));
    assert!(!service.is_device_busy(BOARD));
    let new = service.reserve(BOARD).unwrap();
    assert_ne!(new.owner, old_owner);

    drop(old);
    assert!(service.is_device_busy(BOARD));
    assert_eq!(service.inner.state().busy.get(BOARD), Some(&new.owner));
    assert_eq!(service.reserve(BOARD).err().unwrap().code, "device_busy");
    assert_eq!(
        service.get_task(&task_id).unwrap().state,
        TaskState::Completed
    );

    drop(new);
    assert!(!service.is_device_busy(BOARD));
}

#[tokio::test]
async fn pre_cancelled_start_does_not_reserve_or_open_the_device() {
    let (_directory, service, state) = fixture();
    let cancellation = CancellationToken::default();
    cancellation.cancel();
    let error = service
        .start_with_cancellation(test_request(BOARD), cancellation)
        .await
        .unwrap_err();
    assert_eq!(error.code, "cancelled");
    assert!(!service.is_device_busy(BOARD));
    assert!(service.list_tasks().is_empty());
    assert!(state.lock().unwrap().opens.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn cancellation_while_file_validation_is_pending_prevents_task_creation() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("pending-input");
    assert!(std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap()
        .success());
    let cancellation = CancellationToken::default();
    let mut start =
        std::pin::pin!(service.start_with_cancellation(write_request(&path), cancellation.clone()));
    // A FIFO cannot finish opening until a writer connects, so this Pending
    // proves the request is inside validation before cancellation is signalled.
    assert!(futures::poll!(start.as_mut()).is_pending());
    cancellation.cancel();
    let writer =
        tokio::task::spawn_blocking(move || std::fs::OpenOptions::new().write(true).open(path));
    let error = tokio::time::timeout(Duration::from_secs(2), start)
        .await
        .unwrap()
        .unwrap_err();
    drop(writer.await.unwrap().unwrap());
    assert_eq!(error.code, "cancelled");
    assert!(!service.is_device_busy(BOARD));
    assert!(service.list_tasks().is_empty());
    assert!(state.lock().unwrap().opens.is_empty());
}

#[tokio::test]
async fn pre_cancelled_plan_start_preserves_the_plan_and_idempotency_key() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("boot.img");
    tokio::fs::write(&path, [0xa5; 512]).await.unwrap();
    let plan = service.prepare(write_request(&path)).await.unwrap();
    let opens = state.lock().unwrap().opens.len();
    let cancellation = CancellationToken::default();
    cancellation.cancel();
    let error = service
        .start_plan_with_cancellation(
            &plan.plan_id,
            Some("retry-after-cancel".into()),
            cancellation,
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, "cancelled");
    assert!(service.inner.state().plans.contains_key(&plan.plan_id));
    assert!(!service
        .inner
        .state()
        .keys
        .contains_key("retry-after-cancel"));
    assert!(!service.is_device_busy(BOARD));
    assert_eq!(state.lock().unwrap().opens.len(), opens);
    let task = service
        .start_plan(&plan.plan_id, Some("retry-after-cancel".into()))
        .await
        .unwrap();
    assert_eq!(finish(&service, &task).await.state, TaskState::Completed);
}

#[tokio::test]
async fn external_cancellation_token_is_shared_with_the_worker_and_task_record() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("boot.img");
    tokio::fs::write(&path, vec![0xa5; WRITE_CHUNK * 3])
        .await
        .unwrap();
    let gate = Gate::new();
    state.lock().unwrap().first_write_gate = Some(gate.clone());
    let cancellation = CancellationToken::default();
    let mut events = service.subscribe();
    let task = service
        .start_with_cancellation(write_request(&path), cancellation.clone())
        .await
        .unwrap();
    gate.wait_until_entered().await;
    cancellation.cancel();
    assert!(service.inner.state().tasks[&task.task_id]
        .cancellation
        .is_cancelled());
    gate.resume();
    let result = finish(&service, &task).await;
    assert_eq!(result.state, TaskState::Cancelled);
    assert_eq!(state.lock().unwrap().writes, [(128, WRITE_CHUNK)]);
    assert_eq!(state.lock().unwrap().resets, 0);
    service.cancel_task(&task.task_id).unwrap();
    let mut terminal_events = 0;
    while let Ok(event) = events.try_recv() {
        if event.kind == "finished" {
            terminal_events += 1;
        }
    }
    assert_eq!(terminal_events, 1);
}

#[tokio::test]
async fn idempotent_plan_retry_token_cannot_cancel_the_original_task() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("boot.img");
    tokio::fs::write(&path, vec![0xa5; WRITE_CHUNK * 2])
        .await
        .unwrap();
    let plan = service.prepare(write_request(&path)).await.unwrap();
    let gate = Gate::new();
    state.lock().unwrap().first_write_gate = Some(gate.clone());
    let original = CancellationToken::default();
    let first = service
        .start_plan_with_cancellation(
            &plan.plan_id,
            Some("original-task".into()),
            original.clone(),
        )
        .await
        .unwrap();
    gate.wait_until_entered().await;
    let retry_token = CancellationToken::default();
    let repeated = service
        .start_plan_with_cancellation(
            &plan.plan_id,
            Some("original-task".into()),
            retry_token.clone(),
        )
        .await
        .unwrap();
    assert_eq!(first.task_id, repeated.task_id);
    retry_token.cancel();
    assert!(!original.is_cancelled());
    assert!(!service.inner.state().tasks[&first.task_id]
        .cancellation
        .is_cancelled());
    gate.resume();
    assert_eq!(finish(&service, &first).await.state, TaskState::Completed);
    assert_eq!(state.lock().unwrap().resets, 1);
}

#[tokio::test]
async fn lagging_event_subscriber_can_recover_terminal_state_from_task_snapshot() {
    let (_directory, service, state) = fixture();
    let gate = Gate::new();
    state
        .lock()
        .unwrap()
        .ready
        .push_back(ReadyBehavior::Pause(gate.clone()));
    let mut subscriber = service.subscribe();
    let task = service.start(test_request(BOARD)).await.unwrap();
    gate.wait_until_entered().await;

    for completed in 0..EVENT_CAPACITY * 3 {
        service.inner.update(
            &task.task_id,
            None,
            Some(TaskProgress {
                stage: "stream_test".into(),
                completed: completed as u64,
                total: Some((EVENT_CAPACITY * 3) as u64),
                partition: None,
            }),
            None,
            None,
        );
    }
    gate.resume();
    assert_eq!(finish(&service, &task).await.state, TaskState::Completed);

    match subscriber.try_recv() {
        Err(broadcast::error::TryRecvError::Lagged(skipped)) => assert!(skipped > 0),
        result => panic!("Expected a lag notification, got {result:?}"),
    }
    let snapshot = service.get_task(&task.task_id).unwrap();
    assert_eq!(snapshot.state, TaskState::Completed);
    assert_eq!(snapshot.result.unwrap()["ready"], true);
    assert!(!service.is_device_busy(BOARD));

    let mut final_events = 0;
    while let Ok(event) = subscriber.try_recv() {
        if event.kind == "finished" {
            final_events += 1;
            assert_eq!(event.snapshot.unwrap().state, TaskState::Completed);
        }
    }
    assert_eq!(final_events, 1);
}

#[tokio::test]
async fn expired_plan_is_removed_without_opening_device_for_execution() {
    let (_directory, service, state) = fixture();
    let prepared = service.prepare(test_request(BOARD)).await.unwrap();
    service
        .inner
        .state()
        .plans
        .get_mut(&prepared.plan_id)
        .unwrap()
        .created = Instant::now() - PLAN_TTL - Duration::from_secs(1);

    let error = service
        .start_plan(&prepared.plan_id, Some("expired-plan".into()))
        .await
        .unwrap_err();
    assert_eq!(error.code, "plan_expired");
    assert!(!service.inner.state().plans.contains_key(&prepared.plan_id));
    assert!(service.list_tasks().is_empty());
    assert!(!service.is_device_busy(BOARD));
    assert_eq!(state.lock().unwrap().opens, [BOARD]);
}

#[tokio::test]
async fn idempotency_key_cannot_be_rebound_to_another_plan() {
    let (_directory, service, state) = fixture();
    let first = service.prepare(test_request(BOARD)).await.unwrap();
    let second = service.prepare(test_request(BOARD)).await.unwrap();
    let task = service
        .start_plan(&first.plan_id, Some("one-plan-only".into()))
        .await
        .unwrap();
    let error = service
        .start_plan(&second.plan_id, Some("one-plan-only".into()))
        .await
        .unwrap_err();
    assert_eq!(error.code, "idempotency_conflict");
    assert!(service.inner.state().plans.contains_key(&second.plan_id));
    assert_eq!(finish(&service, &task).await.state, TaskState::Completed);

    let second_task = service
        .start_plan(&second.plan_id, Some("second-plan".into()))
        .await
        .unwrap();
    assert_ne!(task.task_id, second_task.task_id);
    assert_eq!(
        finish(&service, &second_task).await.state,
        TaskState::Completed
    );
    assert_eq!(state.lock().unwrap().opens.len(), 4);
}

#[tokio::test]
async fn existing_export_file_is_preserved_without_opening_device() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("keep-existing.img");
    let original = b"existing backup must not be truncated\0";
    tokio::fs::write(&path, original).await.unwrap();
    let request = OperationRequest::Export {
        device_id: BOARD.into(),
        path: path.clone(),
        start: 0,
        count: Some(1),
    };

    assert_eq!(
        service.prepare(request.clone()).await.unwrap_err().code,
        "invalid_input"
    );
    assert_eq!(
        service.start(request).await.unwrap_err().code,
        "invalid_input"
    );
    assert_eq!(tokio::fs::read(&path).await.unwrap(), original);
    assert!(service.list_tasks().is_empty());
    assert!(!service.is_device_busy(BOARD));
    let mock = state.lock().unwrap();
    assert!(mock.opens.is_empty());
    assert!(mock.writes.is_empty());
    assert_eq!(mock.active_connections, 0);
}

fn device_log_record(payload: &[u8]) -> Vec<u8> {
    let mut record = b"DEBU".to_vec();
    record.extend_from_slice(&(payload.len() as u32 + 8).to_le_bytes());
    record.extend_from_slice(payload);
    record
}

#[tokio::test]
async fn formerly_external_actions_stream_tasks_on_the_exact_selected_target() {
    let (directory, service, state) = fixture();
    let payload = [0xff, 0, b'\r', b'\n', b'A'];
    {
        let mut mock = state.lock().unwrap();
        mock.mode = "maskrom".into();
        mock.extra_capabilities = [0xa0, 0x10, 0, 0, 0, 0, 0, 0];
        mock.secure_enabled = true;
        mock.serial_log = device_log_record(&payload);
    }
    // Shell metacharacters are ordinary path characters, never command text.
    let path = directory.path().join("device log; $(printf literal).bin");
    let requests = [
        (
            OperationRequest::Query {
                device_id: OTHER_BOARD.into(),
                query: DeviceQuery::SecureMode,
            },
            "secure_mode",
        ),
        (
            OperationRequest::ClearSerial {
                device_id: OTHER_BOARD.into(),
            },
            "clear_serial",
        ),
        (
            OperationRequest::ExportSerialLog {
                device_id: OTHER_BOARD.into(),
                path: path.clone(),
            },
            "serial_log",
        ),
        (
            OperationRequest::SwitchUsb3 {
                device_id: OTHER_BOARD.into(),
            },
            "switch_usb3",
        ),
    ];
    for (request, stage) in requests {
        let mut events = service.subscribe();
        let task = service.start(request).await.unwrap();
        assert_eq!(task.device_id, OTHER_BOARD);
        let outcome = finish(&service, &task).await;
        assert_eq!(
            outcome.state,
            TaskState::Completed,
            "{stage}: {:?}",
            outcome.error
        );
        let result = outcome.result.unwrap();
        match stage {
            "secure_mode" => assert_eq!(result["secure_mode"], true),
            "clear_serial" => assert_eq!(result["serial_cleared"], true),
            "serial_log" => assert_eq!(result["bytes_exported"], payload.len()),
            "switch_usb3" => {
                assert_eq!(result["usb3_requested"], true);
                assert_eq!(result["usb3_ready"], true);
                assert_eq!(result["reconnect_required"], false);
            }
            _ => unreachable!(),
        }
        let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        assert!(events.iter().any(|event| {
            event
                .progress
                .as_ref()
                .is_some_and(|progress| progress.stage == stage)
        }));
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == "finished")
                .count(),
            1
        );
        assert!(events.iter().all(|event| event.task_id == task.task_id));
        assert!(events
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence));
    }
    assert_eq!(tokio::fs::read(&path).await.unwrap(), payload);
    let mock = state.lock().unwrap();
    assert_eq!(mock.opens, [OTHER_BOARD; 4]);
    assert_eq!(mock.secure_queries, 1);
    assert_eq!(mock.log_reads, 1);
    assert_eq!(mock.vendor_writes.len(), 1);
    assert_eq!(mock.vendor_writes[0].0, 0xfff0_0001);
    assert_eq!(mock.vendor_writes[0].1.len(), 512);
    assert_eq!(&mock.vendor_writes[0].1[..4], &[1, 0, 0, 0]);
    assert!(mock.vendor_writes[0].1[4..].iter().all(|byte| *byte == 0));
    assert_eq!(mock.usb3_tags.len(), 1);
    assert!(mock.usb3_tags[0].iter().all(u8::is_ascii_hexdigit));
    assert!(mock.writes.is_empty() && mock.controls.is_empty());
    assert!(mock.lba_erases.is_empty() && mock.block_erases.is_empty());
    assert!(mock.bytes.iter().all(|byte| *byte == 0));
    assert_eq!(mock.bytes.len(), SECTORS as usize * 512);
    assert_eq!(mock.resets, 0);
    assert_eq!(mock.active_connections, 0);
}

#[tokio::test]
async fn serial_log_export_preserves_existing_files_before_opening_usb() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("keep-existing.log");
    let original = b"precious serial log\0";
    tokio::fs::write(&path, original).await.unwrap();
    let request = OperationRequest::ExportSerialLog {
        device_id: BOARD.into(),
        path: path.clone(),
    };
    assert_eq!(
        service.prepare(request.clone()).await.unwrap_err().code,
        "invalid_input"
    );
    assert_eq!(
        service.start(request).await.unwrap_err().code,
        "invalid_input"
    );
    assert_eq!(tokio::fs::read(&path).await.unwrap(), original);
    let empty = OperationRequest::ExportSerialLog {
        device_id: BOARD.into(),
        path: PathBuf::new(),
    };
    assert_eq!(
        service.start(empty).await.unwrap_err().code,
        "invalid_input"
    );
    assert!(service.list_tasks().is_empty());
    assert!(!service.is_device_busy(BOARD));
    let mock = state.lock().unwrap();
    assert!(mock.opens.is_empty());
    assert_eq!(mock.log_reads, 0);
}

#[cfg(unix)]
#[tokio::test]
async fn serial_log_export_rejects_dangling_symlinks_without_usb_access() {
    let (directory, service, state) = fixture();
    let destination = directory.path().join("missing-destination.log");
    let symlink = directory.path().join("existing-link.log");
    std::os::unix::fs::symlink(&destination, &symlink).unwrap();
    let request = OperationRequest::ExportSerialLog {
        device_id: BOARD.into(),
        path: symlink.clone(),
    };
    assert_eq!(
        service.start(request).await.unwrap_err().code,
        "invalid_input"
    );
    assert!(tokio::fs::symlink_metadata(symlink)
        .await
        .unwrap()
        .is_symlink());
    assert!(!destination.exists());
    assert!(state.lock().unwrap().opens.is_empty());
}

#[tokio::test]
async fn serial_log_create_new_protects_a_destination_created_after_prepare() {
    let (directory, service, state) = fixture();
    state.lock().unwrap().extra_capabilities[0] = 0x20;
    let path = directory.path().join("appeared-after-prepare.log");
    let plan = service
        .prepare(OperationRequest::ExportSerialLog {
            device_id: BOARD.into(),
            path: path.clone(),
        })
        .await
        .unwrap();
    let opens_before_execution = state.lock().unwrap().opens.len();
    assert!(!path.exists());
    tokio::fs::write(&path, b"created by another process")
        .await
        .unwrap();
    let task = service.start_plan(&plan.plan_id, None).await;
    match task {
        Err(error) => assert_eq!(error.code, "invalid_input"),
        Ok(task) => assert_eq!(finish(&service, &task).await.state, TaskState::Failed),
    }
    assert_eq!(
        tokio::fs::read(&path).await.unwrap(),
        b"created by another process"
    );
    assert_eq!(state.lock().unwrap().log_reads, 0);
    assert_eq!(state.lock().unwrap().opens.len(), opens_before_execution);
}

#[tokio::test]
async fn unsupported_or_wrong_mode_queries_never_issue_new_usb_commands() {
    let (directory, service, state) = fixture();
    let secure = OperationRequest::Query {
        device_id: BOARD.into(),
        query: DeviceQuery::SecureMode,
    };
    state.lock().unwrap().extra_capabilities[0] = 0x80;
    assert_eq!(
        service.run(secure.clone()).await.unwrap_err().code,
        "unsupported"
    );
    state.lock().unwrap().mode = "maskrom".into();
    state.lock().unwrap().extra_capabilities = [0; 8];
    assert_eq!(service.run(secure).await.unwrap_err().code, "unsupported");
    assert_eq!(
        service
            .run(OperationRequest::SwitchUsb3 {
                device_id: BOARD.into()
            })
            .await
            .unwrap_err()
            .code,
        "unsupported"
    );
    let path = directory.path().join("unsupported.log");
    assert_eq!(
        service
            .run(OperationRequest::ExportSerialLog {
                device_id: BOARD.into(),
                path: path.clone()
            })
            .await
            .unwrap_err()
            .code,
        "unsupported"
    );
    assert!(!path.exists());
    let mock = state.lock().unwrap();
    assert_eq!(mock.secure_queries, 0);
    assert_eq!(mock.log_reads, 0);
    assert!(mock.usb3_tags.is_empty() && mock.vendor_writes.is_empty());
    assert_eq!(mock.resets, 0);
}

#[tokio::test]
async fn short_vendor_serial_writes_fail_the_task_without_rebooting() {
    let (_directory, service, state) = fixture();
    state.lock().unwrap().vendor_short_write = true;
    let task = service
        .start(OperationRequest::ClearSerial {
            device_id: BOARD.into(),
        })
        .await
        .unwrap();
    let outcome = finish(&service, &task).await;
    assert_eq!(outcome.state, TaskState::Failed);
    assert_eq!(outcome.error.unwrap().code, "transport");
    assert_eq!(state.lock().unwrap().vendor_writes.len(), 1);
    assert_eq!(state.lock().unwrap().resets, 0);
}

#[tokio::test]
async fn new_device_tasks_reject_precancelled_requests_without_opening_usb() {
    let (directory, service, state) = fixture();
    let path = directory.path().join("cancelled.log");
    let requests = [
        OperationRequest::Query {
            device_id: BOARD.into(),
            query: DeviceQuery::SecureMode,
        },
        OperationRequest::ClearSerial {
            device_id: BOARD.into(),
        },
        OperationRequest::ExportSerialLog {
            device_id: BOARD.into(),
            path: path.clone(),
        },
        OperationRequest::SwitchUsb3 {
            device_id: BOARD.into(),
        },
    ];
    for request in requests {
        let cancellation = CancellationToken::default();
        cancellation.cancel();
        assert_eq!(
            service
                .start_with_cancellation(request, cancellation)
                .await
                .unwrap_err()
                .code,
            "cancelled"
        );
    }
    assert!(service.list_tasks().is_empty());
    assert!(!service.is_device_busy(BOARD));
    assert!(!path.exists());
    assert!(state.lock().unwrap().opens.is_empty());
}

#[tokio::test]
async fn cancelling_serial_log_read_does_not_export_payload_or_report_completion() {
    let (directory, service, state) = fixture();
    let gate = Gate::new();
    {
        let mut mock = state.lock().unwrap();
        mock.extra_capabilities[0] = 0x20;
        mock.serial_log = device_log_record(b"must not be exported");
        mock.log_gate = Some(gate.clone());
    }
    let path = directory.path().join("cancel-during-read.log");
    let mut events = service.subscribe();
    let task = service
        .start(OperationRequest::ExportSerialLog {
            device_id: BOARD.into(),
            path: path.clone(),
        })
        .await
        .unwrap();
    gate.wait_until_entered().await;
    service.cancel_task(&task.task_id).unwrap();
    gate.resume();
    let outcome = finish(&service, &task).await;
    assert_eq!(outcome.state, TaskState::Cancelled);
    assert_eq!(outcome.error.unwrap().code, "cancelled");
    assert!(!path.exists());
    let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == "finished")
            .count(),
        1
    );
    assert!(!events.iter().any(|event| {
        event
            .progress
            .as_ref()
            .is_some_and(|progress| progress.stage == "serial_log" && progress.completed > 0)
    }));
    assert_eq!(state.lock().unwrap().log_reads, 1);
    assert_eq!(state.lock().unwrap().active_connections, 0);
}

#[tokio::test]
async fn malformed_serial_log_record_fails_without_writing_untrusted_payload() {
    let (directory, service, state) = fixture();
    state.lock().unwrap().extra_capabilities[0] = 0x20;
    for (index, record) in [
        b"BAD!\x08\0\0\0".to_vec(),
        b"DEBU\x07\0\0\0".to_vec(),
        b"DEBU\xff\xff\xff\xff".to_vec(),
    ]
    .into_iter()
    .enumerate()
    {
        state.lock().unwrap().serial_log = record;
        let path = directory.path().join(format!("malformed-{index}.log"));
        let error = service
            .run(OperationRequest::ExportSerialLog {
                device_id: BOARD.into(),
                path: path.clone(),
            })
            .await
            .unwrap_err();
        assert_eq!(error.code, "invalid_input");
        assert!(!path.exists());
    }
    assert_eq!(state.lock().unwrap().log_reads, 3);
}

#[tokio::test]
async fn a_valid_empty_serial_log_creates_an_empty_output_file() {
    let (directory, service, state) = fixture();
    {
        let mut mock = state.lock().unwrap();
        mock.extra_capabilities[0] = 0x20;
        mock.serial_log = device_log_record(&[]);
    }
    let path = directory.path().join("valid-empty.log");
    let result = service
        .run(OperationRequest::ExportSerialLog {
            device_id: BOARD.into(),
            path: path.clone(),
        })
        .await
        .unwrap();
    assert_eq!(result["bytes_exported"], 0);
    assert!(tokio::fs::read(path).await.unwrap().is_empty());
    assert_eq!(state.lock().unwrap().log_reads, 1);
}

#[tokio::test]
async fn serial_log_never_overwrites_a_destination_created_during_usb_read() {
    let (directory, service, state) = fixture();
    let gate = Gate::new();
    {
        let mut mock = state.lock().unwrap();
        mock.extra_capabilities[0] = 0x20;
        mock.serial_log = device_log_record(b"new log must not replace another file");
        mock.log_gate = Some(gate.clone());
    }
    let path = directory.path().join("created-during-read.log");
    let task = service
        .start(OperationRequest::ExportSerialLog {
            device_id: BOARD.into(),
            path: path.clone(),
        })
        .await
        .unwrap();
    gate.wait_until_entered().await;
    assert!(!path.exists());
    tokio::fs::write(&path, b"precious concurrent output")
        .await
        .unwrap();
    gate.resume();
    let outcome = finish(&service, &task).await;
    assert_eq!(outcome.state, TaskState::Failed);
    assert_eq!(
        tokio::fs::read(path).await.unwrap(),
        b"precious concurrent output"
    );
    assert_eq!(state.lock().unwrap().log_reads, 1);
    assert_eq!(state.lock().unwrap().active_connections, 0);
}

#[tokio::test]
async fn maskrom_maintenance_plans_never_probe_flash_or_request_loader() {
    let (directory, service, state) = fixture();
    {
        let mut mock = state.lock().unwrap();
        mock.mode = "maskrom".into();
        mock.flash_unavailable = true;
        mock.extra_capabilities = [0xa0, 0x10, 0, 0, 0, 0, 0, 0];
        mock.secure_enabled = true;
        mock.serial_log = device_log_record(b"log available before RAM Loader");
    }
    let path = directory.path().join("maskrom-plan.log");
    let requests = [
        OperationRequest::Query {
            device_id: BOARD.into(),
            query: DeviceQuery::SecureMode,
        },
        OperationRequest::ClearSerial {
            device_id: BOARD.into(),
        },
        OperationRequest::ExportSerialLog {
            device_id: BOARD.into(),
            path: path.clone(),
        },
        OperationRequest::SwitchUsb3 {
            device_id: BOARD.into(),
        },
    ];
    let mut plans = Vec::new();
    for request in requests {
        let plan = service.prepare(request).await.unwrap();
        assert!(!plan.needs_loader);
        assert_eq!(plan.summary["ready"], true);
        plans.push(plan);
    }
    {
        let mock = state.lock().unwrap();
        assert_eq!(mock.flash_probes, 0);
        assert_eq!(mock.secure_queries, 0);
        assert_eq!(mock.log_reads, 0);
        assert!(mock.vendor_writes.is_empty() && mock.usb3_tags.is_empty());
    }
    for (index, plan) in plans.into_iter().enumerate() {
        let task = service.start_plan(&plan.plan_id, None).await.unwrap();
        let outcome = finish(&service, &task).await;
        assert_eq!(
            outcome.state,
            TaskState::Completed,
            "{index}: {:?}",
            outcome.error
        );
        if index == 0 {
            assert_eq!(outcome.result.unwrap()["secure_mode"], true);
        }
    }
    assert_eq!(
        tokio::fs::read(path).await.unwrap(),
        b"log available before RAM Loader"
    );
    let mock = state.lock().unwrap();
    assert_eq!(mock.flash_probes, 0);
    assert_eq!(mock.secure_queries, 1);
    assert_eq!(mock.resets, 0);
    assert_eq!(mock.active_connections, 0);
}
