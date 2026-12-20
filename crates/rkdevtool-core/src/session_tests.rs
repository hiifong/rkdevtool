use super::*;
use futures::executor::block_on;
use rkdevtool_formats::rkaf::{RkafHeader, UPDATE_HEADER_SIZE};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Debug, PartialEq, Eq)]
enum LoaderStep {
    Transfer(u16),
    Sleep,
    Reconnect,
    FlashInfo,
    Event(String),
}

#[derive(Default)]
struct LoaderTrace {
    steps: Vec<LoaderStep>,
    events: Vec<OperationEvent>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RawOperation {
    Erase,
    Write,
    Read,
}

struct MockDevice {
    chip: [u8; 4],
    corrupt_at: Option<u32>,
    unreadable_at: Option<u32>,
    sectors: u32,
    block: u16,
    page: u8,
    sector_code: u8,
    storage: StorageIndex,
    data: Vec<u8>,
    writes: Vec<(u32, usize)>,
    vendor_writes: Vec<(u32, Vec<u8>)>,
    maskrom: bool,
    capabilities: [u8; 8],
    secure: bool,
    secure_queries: usize,
    serial_log: Vec<u8>,
    log_reads: usize,
    usb3_speed: Option<bool>,
    usb3_connected: bool,
    usb3_tags: Vec<[u8; 8]>,
    cancel_on_capability: Option<CancellationToken>,
    cancel_on_secure: Option<CancellationToken>,
    cancel_on_log: Option<CancellationToken>,
    raw_pages: BTreeMap<u32, Vec<u8>>,
    raw_writes: Vec<(u32, usize)>,
    erased_blocks: Vec<u32>,
    lba_erases: Vec<(u32, u16)>,
    bad_blocks: HashSet<u32>,
    raw_failure: Option<(RawOperation, u32, Error)>,
    controls: Vec<u16>,
    resets: usize,
    reconnects: usize,
    short_write: bool,
    short_read: bool,
    corrupt_readback: bool,
    cancel_on_write: Option<CancellationToken>,
    fail_control_area: Option<u16>,
    fail_reconnect: bool,
    loader_trace: Option<Arc<Mutex<LoaderTrace>>>,
}

impl MockDevice {
    fn new() -> Self {
        Self {
            chip: [0; 4],
            corrupt_at: None,
            unreadable_at: None,
            sectors: 16384,
            block: 256,
            page: 4,
            sector_code: 0,
            storage: StorageIndex::Emmc,
            data: vec![0; 16384 * 512],
            writes: Vec::new(),
            vendor_writes: Vec::new(),
            maskrom: false,
            capabilities: [1, 1, 0, 0, 0, 0, 0, 0],
            secure: false,
            secure_queries: 0,
            serial_log: Vec::new(),
            log_reads: 0,
            usb3_speed: None,
            usb3_connected: true,
            usb3_tags: Vec::new(),
            cancel_on_capability: None,
            cancel_on_secure: None,
            cancel_on_log: None,
            raw_pages: BTreeMap::new(),
            raw_writes: Vec::new(),
            erased_blocks: Vec::new(),
            lba_erases: Vec::new(),
            bad_blocks: HashSet::new(),
            raw_failure: None,
            controls: Vec::new(),
            resets: 0,
            reconnects: 0,
            short_write: false,
            short_read: false,
            corrupt_readback: false,
            cancel_on_write: None,
            fail_control_area: None,
            fail_reconnect: false,
            loader_trace: None,
        }
    }
    fn mutations(&self) -> usize {
        self.writes.len()
            + self.vendor_writes.len()
            + self.usb3_tags.len()
            + self.raw_writes.len()
            + self.erased_blocks.len()
            + self.lba_erases.len()
            + self.controls.len()
            + self.resets
    }
    fn trace_loader(&self, step: LoaderStep) {
        if let Some(trace) = &self.loader_trace {
            trace.lock().unwrap().steps.push(step);
        }
    }
    fn raw_error(&self, operation: RawOperation, block: u32) -> Option<Error> {
        self.raw_failure
            .as_ref()
            .filter(|(failed_operation, first_block, _)| {
                operation == *failed_operation && block >= *first_block
            })
            .map(|(_, _, error)| error.clone())
    }
}

#[async_trait::async_trait]
impl DeviceIo for MockDevice {
    async fn is_maskrom(&mut self) -> Result<bool> {
        Ok(self.maskrom)
    }
    fn usb3_ready(&self) -> Option<bool> {
        self.usb3_speed
    }
    async fn test_unit_ready(&mut self) -> Result<()> {
        Ok(())
    }
    async fn chip_info(&mut self) -> Result<ChipInfo> {
        let mut info = [0; 16];
        info[..4].copy_from_slice(&self.chip);
        Ok(ChipInfo::from_bytes(info))
    }
    async fn flash_id(&mut self) -> Result<FlashId> {
        Ok(FlashId::from_bytes(*b"EMMC "))
    }
    async fn flash_info(&mut self) -> Result<FlashInfo> {
        self.trace_loader(LoaderStep::FlashInfo);
        let mut raw = [0; 11];
        raw[..4].copy_from_slice(&self.sectors.to_le_bytes());
        raw[4..6].copy_from_slice(&self.block.to_le_bytes());
        raw[6] = self.page;
        raw[9] = self.sector_code;
        Ok(FlashInfo::from_bytes(raw))
    }
    async fn capability(&mut self) -> Result<Capability> {
        if let Some(token) = &self.cancel_on_capability {
            token.cancel();
        }
        Ok(Capability::from_bytes(self.capabilities))
    }
    async fn read_secure_mode(&mut self) -> Result<bool> {
        self.secure_queries += 1;
        if let Some(token) = &self.cancel_on_secure {
            token.cancel();
        }
        Ok(self.secure)
    }
    async fn read_com_log(&mut self, data: &mut [u8]) -> Result<()> {
        self.log_reads += 1;
        assert_eq!(data.len(), 65536);
        data.fill(0);
        data[..self.serial_log.len()].copy_from_slice(&self.serial_log);
        if let Some(token) = &self.cancel_on_log {
            token.cancel();
        }
        Ok(())
    }
    async fn switch_usb3(&mut self, tag: [u8; 8]) -> Result<bool> {
        self.usb3_tags.push(tag);
        Ok(self.usb3_connected)
    }
    async fn storage(&mut self) -> Result<StorageIndex> {
        Ok(self.storage)
    }
    async fn switch_storage(&mut self, storage: StorageIndex) -> Result<()> {
        self.storage = storage;
        Ok(())
    }
    async fn read_lba(&mut self, start: u32, data: &mut [u8]) -> Result<u32> {
        if self.unreadable_at == Some(start) {
            return Err(Error::transport("Mock LBA read failed"));
        }
        let offset = start as usize * 512;
        let bytes = self
            .data
            .get(offset..offset + data.len())
            .ok_or_else(|| Error::transport("Mock read outside storage"))?;
        data.copy_from_slice(bytes);
        if (self.corrupt_readback && !self.writes.is_empty()) || self.corrupt_at == Some(start) {
            data[0] ^= 1;
        }
        Ok(if self.short_read {
            data.len().saturating_sub(1)
        } else {
            data.len()
        } as u32)
    }
    async fn write_lba(&mut self, start: u32, data: &[u8]) -> Result<u32> {
        if start == 0xfff0_0001 {
            self.vendor_writes.push((start, data.to_vec()));
            if let Some(token) = &self.cancel_on_write {
                token.cancel();
            }
            return Ok(if self.short_write {
                data.len() - 1
            } else {
                data.len()
            } as u32);
        }
        let offset = start as usize * 512;
        self.data
            .get_mut(offset..offset + data.len())
            .ok_or_else(|| Error::transport("Mock write outside storage"))?
            .copy_from_slice(data);
        self.writes.push((start, data.len()));
        if let Some(token) = &self.cancel_on_write {
            token.cancel();
        }
        Ok(if self.short_write {
            data.len() - 1
        } else {
            data.len()
        } as u32)
    }
    async fn erase_lba(&mut self, start: u32, count: u16) -> Result<()> {
        self.lba_erases.push((start, count));
        self.erased_blocks.push(start);
        self.data[start as usize * 512..(start as usize + count as usize) * 512].fill(0xff);
        Ok(())
    }
    async fn erase_force(&mut self, start: u32, _count: u16) -> Result<()> {
        self.erased_blocks.push(start);
        Ok(())
    }
    async fn write_maskrom_area(&mut self, area: u16, _data: &[u8]) -> Result<()> {
        self.controls.push(area);
        self.trace_loader(LoaderStep::Transfer(area));
        if self.fail_control_area == Some(area) {
            Err(Error::transport("Mock RAM transfer failed"))
        } else {
            Ok(())
        }
    }
    async fn erase_block(
        &mut self,
        _chip: u8,
        start: u32,
        _count: u16,
        _force: bool,
    ) -> Result<()> {
        self.erased_blocks.push(start);
        if let Some(error) = self.raw_error(RawOperation::Erase, start) {
            return Err(error);
        }
        if self.bad_blocks.contains(&start) {
            Err(Error::transport("Mock bad block"))
        } else {
            Ok(())
        }
    }
    async fn read_sector(&mut self, _chip: u8, start: u32, data: &mut [u8]) -> Result<u32> {
        if let Some(error) = self.raw_error(RawOperation::Read, start / u32::from(self.block)) {
            return Err(error);
        }
        let bytes = self
            .raw_pages
            .get(&start)
            .ok_or_else(|| Error::transport("Unwritten raw NAND page"))?;
        data.copy_from_slice(bytes);
        Ok(if self.short_read {
            data.len() - 1
        } else {
            data.len()
        } as u32)
    }
    async fn write_sector(&mut self, _chip: u8, start: u32, data: &[u8]) -> Result<u32> {
        if let Some(error) = self.raw_error(RawOperation::Write, start / u32::from(self.block)) {
            return Err(error);
        }
        self.raw_pages.insert(start, data.to_vec());
        self.raw_writes.push((start, data.len()));
        Ok(if self.short_write {
            data.len() - 1
        } else {
            data.len()
        } as u32)
    }
    async fn reset_device(&mut self, _opcode: ResetOpcode) -> Result<()> {
        self.resets += 1;
        Ok(())
    }
    async fn reconnect(&mut self) -> Result<()> {
        self.reconnects += 1;
        self.trace_loader(LoaderStep::Reconnect);
        if self.fail_reconnect {
            Err(Error::transport("Mock reconnect failed"))
        } else {
            Ok(())
        }
    }
    async fn sleep(&mut self, _duration: Duration) -> Result<()> {
        self.trace_loader(LoaderStep::Sleep);
        Ok(())
    }
}

fn request(verify: bool, reboot: bool) -> WriteImageRequest {
    WriteImageRequest {
        name: "boot".into(),
        target: WriteTarget::Lba { start_sector: 128 },
        verify,
        reboot,
    }
}

fn sparse(total_blocks: u32, chunks: &[(u16, u32, Vec<u8>)]) -> MemorySource {
    let mut bytes = vec![0; 28];
    bytes[..4].copy_from_slice(&0xed26_ff3au32.to_le_bytes());
    bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
    bytes[8..10].copy_from_slice(&28u16.to_le_bytes());
    bytes[10..12].copy_from_slice(&12u16.to_le_bytes());
    bytes[12..16].copy_from_slice(&512u32.to_le_bytes());
    bytes[16..20].copy_from_slice(&total_blocks.to_le_bytes());
    bytes[20..24].copy_from_slice(&(chunks.len() as u32).to_le_bytes());
    for (kind, blocks, payload) in chunks {
        bytes.extend_from_slice(&kind.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&blocks.to_le_bytes());
        bytes.extend_from_slice(&(12 + payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
    }
    MemorySource(bytes)
}

fn package(entries: &[(&str, u32, Vec<u8>)]) -> MemorySource {
    package_with_paths(
        &entries
            .iter()
            .map(|(name, start, bytes)| (*name, *name, *start, bytes.as_slice()))
            .collect::<Vec<_>>(),
    )
}

fn package_with_paths<T: AsRef<[u8]>>(entries: &[(&str, &str, u32, T)]) -> MemorySource {
    let mut header = RkafHeader::default();
    header.num_parts = entries.len() as u32;
    let mut bytes = vec![0; UPDATE_HEADER_SIZE];
    for (index, (name, path, start, payload)) in entries.iter().enumerate() {
        let payload = payload.as_ref();
        let part = &mut header.parts[index];
        part.name[..name.len()].copy_from_slice(name.as_bytes());
        part.full_path[..path.len()].copy_from_slice(path.as_bytes());
        part.part_offset = bytes.len() as u32;
        part.part_byte_count = payload.len() as u32;
        part.padded_size = payload.len().div_ceil(2048) as u32;
        part.flash_offset = *start;
        bytes.extend_from_slice(payload);
        bytes.resize(bytes.len().next_multiple_of(2048), 0);
    }
    header.length = bytes.len() as u32;
    bytes[..UPDATE_HEADER_SIZE].copy_from_slice(&header.encode().unwrap());
    bytes.extend_from_slice(&[0; 4]);
    MemorySource(bytes)
}

fn update_loader_crc(bytes: &mut [u8]) {
    let (payload, trailer) = bytes.split_at_mut(bytes.len() - 4);
    trailer.copy_from_slice(&formats::rkaf::update_crc(0, payload).to_le_bytes());
}

fn loader() -> MemorySource {
    let mut bytes = vec![0; 224];
    bytes[..4].copy_from_slice(b"BOOT");
    bytes[4..6].copy_from_slice(&102u16.to_le_bytes());
    for (index, table) in [25, 31].into_iter().enumerate() {
        let offset = 102 + index * 57;
        bytes[table] = 1;
        bytes[table + 1..table + 5].copy_from_slice(&(offset as u32).to_le_bytes());
        bytes[table + 5] = 57;
        bytes[offset] = 57;
        for (at, word) in ["DDR", "UsbPlug"][index].encode_utf16().enumerate() {
            bytes[offset + 5 + at * 2..offset + 7 + at * 2].copy_from_slice(&word.to_le_bytes());
        }
        bytes[offset + 45..offset + 49].copy_from_slice(&(216 + index as u32 * 4).to_le_bytes());
        bytes[offset + 49..offset + 53].copy_from_slice(&4u32.to_le_bytes());
    }
    bytes.extend_from_slice(&formats::rkaf::update_crc(0, &bytes).to_le_bytes());
    MemorySource(bytes)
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
    bytes.extend_from_slice(&formats::rkaf::update_crc(0, &bytes).to_le_bytes());
    bytes
}

fn traced_loader_session(
    mut device: MockDevice,
) -> (DeviceSession<MockDevice>, Arc<Mutex<LoaderTrace>>) {
    let trace = Arc::new(Mutex::new(LoaderTrace::default()));
    device.loader_trace = Some(trace.clone());
    let event_trace = trace.clone();
    let session = DeviceSession::new("a", device).with_events(move |event: OperationEvent| {
        let mut trace = event_trace.lock().unwrap();
        trace.steps.push(LoaderStep::Event(event.stage.clone()));
        trace.events.push(event);
    });
    (session, trace)
}

fn uboot_env_image() -> Vec<u8> {
    let variables = b"blkdevparts=mmcblk0:32K(env),512K@32K(idblock),512K(uboot_a),512K(uboot_b),256K(misc),32M(boot_a),32M(boot_b),512M(system_a),512M(system_b),64M(userdata),1G(media),-(disk)\0sys_bootargs= rk_dm_root=1 rk_dma_heap_cma=96M\0sd_parts=mmcblk0:16K@512(env),512K@32K(idblock),4M(uboot)\0\0";
    let mut image = vec![0; 32 * 1024];
    // CRC from a real RV1106 environment, including all trailing padding.
    image[..4].copy_from_slice(&0x864a_a59du32.to_le_bytes());
    image[4..4 + variables.len()].copy_from_slice(variables);
    image
}

#[test]
fn reads_uboot_env_partitions_from_lba_zero_without_mutating_the_device() {
    block_on(async {
        let mut device = MockDevice::new();
        device.sectors = 0x0080_0000;
        let env = uboot_env_image();
        device.data[..env.len()].copy_from_slice(&env);
        let mut session = DeviceSession::new("a", device);
        let partitions = session.partitions().await.unwrap();
        let ranges: Vec<_> = partitions
            .iter()
            .map(|part| (part.name.as_str(), part.start_sector, part.sector_count))
            .collect();
        assert_eq!(
            ranges,
            [
                ("env", 0, Some(0x40)),
                ("idblock", 0x40, Some(0x400)),
                ("uboot_a", 0x440, Some(0x400)),
                ("uboot_b", 0x840, Some(0x400)),
                ("misc", 0xc40, Some(0x200)),
                ("boot_a", 0xe40, Some(0x10000)),
                ("boot_b", 0x10e40, Some(0x10000)),
                ("system_a", 0x20e40, Some(0x100000)),
                ("system_b", 0x120e40, Some(0x100000)),
                ("userdata", 0x220e40, Some(0x20000)),
                ("media", 0x240e40, Some(0x200000)),
                ("disk", 0x440e40, None),
            ]
        );
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

fn spi_nand_env_image() -> Vec<u8> {
    let variables = b"mtdparts=spi-nand0:256K(env),256K@256K(idblock),512K(uboot),4M(boot),30M(oem),10M(userdata),210M(rootfs)\0sys_bootargs= ubi.mtd=6 root=ubi0:rootfs rootfstype=ubifs rk_dma_heap_cma=66M\0sd_parts=mmcblk0:16K@512(env),512K@32K(idblock),4M(uboot)\0\0";
    let mut env = vec![0; 256 * 1024];
    env[..4].copy_from_slice(&0x7b64_e37cu32.to_le_bytes());
    env[4..4 + variables.len()].copy_from_slice(variables);
    env
}

#[test]
fn reads_spi_nand_env_partitions_with_byte_units_and_a_larger_environment() {
    block_on(async {
        let env = spi_nand_env_image();
        let mut device = MockDevice::new();
        device.storage = StorageIndex::SpiNand;
        device.sectors = 0x7fc00;
        device.data[..env.len()].copy_from_slice(&env);
        let mut session = DeviceSession::new("a", device);
        let partitions = session.partitions().await.unwrap();
        assert_eq!(
            partitions
                .iter()
                .map(|part| (part.name.as_str(), part.start_sector, part.sector_count))
                .collect::<Vec<_>>(),
            [
                ("env", 0, Some(0x200)),
                ("idblock", 0x200, Some(0x200)),
                ("uboot", 0x400, Some(0x400)),
                ("boot", 0x800, Some(0x2000)),
                ("oem", 0x2800, Some(0xf000)),
                ("userdata", 0x11800, Some(0x5000)),
                ("rootfs", 0x16800, Some(0x69000)),
            ]
        );
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn crc_checked_env_precedes_an_unmarked_parameter_scan_inside_its_data() {
    block_on(async {
        for (table, checksum, boot_start, boot_count, rootfs_start) in [
            (
                "mtdparts=spi-nand0:512K@32K(boot),-(rootfs)",
                0xbe59_2bd7u32,
                64,
                1024,
                1088,
            ),
            (
                "mtdparts=spi-nand0:512@1024(boot),512@1536(rootfs)",
                0x89fe_bd03,
                2,
                1,
                3,
            ),
        ] {
            let mut device = MockDevice::new();
            let mut env = vec![0; 32 * 1024];
            env[4..16 * 1024].fill(b'a');
            env[4..12].copy_from_slice(b"padding=");
            // Place the real table after LBA 0x20, inside a larger environment.
            let offset = 16 * 1024 + 1;
            env[offset..offset + table.len()].copy_from_slice(table.as_bytes());
            env[..4].copy_from_slice(&checksum.to_le_bytes());
            device.data[..env.len()].copy_from_slice(&env);
            let mut session = DeviceSession::new("a", device);
            let partitions = session.partitions().await.unwrap();
            assert_eq!(partitions.len(), 2);
            assert_eq!(partitions[0].name, "boot");
            assert_eq!(partitions[0].start_sector, boot_start);
            assert_eq!(partitions[0].sector_count, Some(boot_count));
            assert_eq!(partitions[1].name, "rootfs");
            assert_eq!(partitions[1].start_sector, rootfs_start);
            assert_eq!(session.device_mut().mutations(), 0);

            // A damaged environment must not bypass its CRC through the raw
            // legacy probe and reinterpret byte addresses as hex sectors.
            env[0] ^= 1;
            let mut device = MockDevice::new();
            device.data[..env.len()].copy_from_slice(&env);
            let mut session = DeviceSession::new("a", device);
            assert!(session.partitions().await.is_err());
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn invalid_env_crc_and_ranges_are_rejected_without_mutating_the_device() {
    block_on(async {
        for corrupt_crc in [false, true] {
            let mut device = MockDevice::new();
            let mut env = uboot_env_image();
            if corrupt_crc {
                device.sectors = 0x0080_0000;
                env[0] ^= 1;
            }
            device.data[..env.len()].copy_from_slice(&env);
            let mut session = DeviceSession::new("a", device);
            let error = session.partitions().await.unwrap_err();
            if !corrupt_crc {
                assert!(error.message.contains("outside flash"), "{error}");
            }
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn ufs_gpt_converts_between_logical_and_rockusb_sectors() {
    block_on(async {
        let mut device = MockDevice::new();
        device.storage = StorageIndex::Ufs;
        device.sector_code = 208;
        let param =
            b"TYPE: GPT\nCMDLINE:mtdparts=:0x100@0x100(boot:bootable),-@0x200(rootfs:grow)\n";
        let mut source = package(&[
            ("parameter", 0, param.to_vec()),
            ("boot", 0x100, vec![0x77; 4096]),
        ]);
        let mut session = DeviceSession::new("ufs", device);
        let plan = session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .unwrap();
        let tables = plan.gpt.as_ref().unwrap();
        assert_eq!(tables.primary.len(), 6 * 4096);
        assert_eq!(tables.backup.len(), 5 * 4096);
        assert_eq!(tables.backup_start_sector, 16384 - 40);
        assert_eq!(&tables.primary[4096..4104], b"EFI PART");
        assert_eq!(&tables.backup[16384..16392], b"EFI PART");
        assert_eq!(&tables.primary[8192..], &tables.backup[..16384]);
        assert_eq!(tables.primary[8192 + 48], 4);
        assert_eq!(&tables.primary[8192 + 32..8192 + 40], &32u64.to_le_bytes());
        session.device_mut().sector_code = 201;
        assert!(session
            .execute_flash(&mut source, plan.clone())
            .await
            .is_err());
        assert_eq!(session.device_mut().mutations(), 0);
        session.device_mut().sector_code = 208;
        session.execute_flash(&mut source, plan).await.unwrap();
        assert_eq!(session.device_mut().data[0x100 * 512], 0x77);
        let parts = session.partitions().await.unwrap();
        assert_eq!(parts[0].start_sector, 0x100);
        assert_eq!(parts[0].sector_count, Some(0x100));
        assert_eq!(parts[1].sector_count, Some(16384 - 40 - 0x200));
    });
}

#[test]
fn ufs_invalid_or_misaligned_geometry_never_writes() {
    block_on(async {
        for (code, start) in [(208, 0x101), (207, 0x100)] {
            let mut device = MockDevice::new();
            device.storage = StorageIndex::Ufs;
            device.sector_code = code;
            let param = format!("TYPE: GPT\nCMDLINE:mtdparts=:-@{start:#x}(boot)\n");
            let mut source = package(&[
                ("parameter", 0, param.into_bytes()),
                ("boot", start, vec![0; 4096]),
            ]);
            let mut session = DeviceSession::new("ufs", device);
            assert!(session
                .prepare_flash(&mut source, FlashOptions::default())
                .await
                .is_err());
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn standalone_gpt_parameter_writes_tables_not_text_at_uboot() {
    block_on(async {
        let mut device = MockDevice::new();
        device.data[0x2000 * 512] = 0x55;
        let mut session = DeviceSession::new("board", device);
        let mut parameter = MemorySource(
            b"TYPE:GPT\nCMDLINE:mtdparts=:0x100@0x2000(uboot),-@0x2400(boot:bootable)\n".to_vec(),
        );
        let req = WriteImageRequest {
            name: "parameter".into(),
            target: WriteTarget::Partition {
                name: "parameter".into(),
            },
            verify: true,
            reboot: false,
        };
        let plan = session.prepare_image(&mut parameter, req).await.unwrap();
        assert!(plan.summary.writes_gpt);
        assert_eq!(session.device_mut().mutations(), 0);
        let result = session.execute_flash(&mut parameter, plan).await.unwrap();
        assert_eq!(result.bytes_written, 67 * 512);
        assert_eq!(session.device_mut().data[0x2000 * 512], 0x55);
        assert_eq!(session.device_mut().data[0x4b0], 4);
        assert_eq!(session.partitions().await.unwrap()[1].start_sector, 0x2400);
    });
}

#[test]
fn batch_resolves_and_rechecks_the_new_table_before_writing_any_partition() {
    block_on(async {
        let mut session = DeviceSession::new("board", MockDevice::new());
        let request = |name: &str| WriteImageRequest {
            name: name.into(),
            target: WriteTarget::Partition { name: name.into() },
            verify: true,
            reboot: false,
        };
        let mut old = MemorySource(b"TYPE:GPT\nCMDLINE:mtdparts=:-@0x2000(boot)\n".to_vec());
        session
            .write_image(&mut old, request("parameter"))
            .await
            .unwrap();
        let mut parameter = MemorySource(b"TYPE:GPT\nCMDLINE:mtdparts=:-@0x2400(boot)\n".to_vec());
        let mut boot = MemorySource(vec![0x6a; 512]);
        let table = session
            .prepare_image(&mut parameter, request("Parameter"))
            .await
            .unwrap();
        let before = session.device_mut().mutations();
        let image = session
            .prepare_image_with_table(&mut boot, request("boot"), Some(&table))
            .await
            .unwrap();
        assert_eq!(image.summary.images[0].start_sector, 0x2400);
        assert_eq!(
            image.summary.images[0].partition_sectors,
            Some(0x4000 - 33 - 0x2400)
        );
        assert!(session
            .prepare_image_with_table(&mut parameter, request("parameter"), Some(&table))
            .await
            .is_err());
        assert!(session
            .execute_flash(&mut boot, image.clone())
            .await
            .is_err());
        session.device_mut().storage = StorageIndex::Sd0;
        assert!(session
            .prepare_image_with_table(&mut boot, request("boot"), Some(&table))
            .await
            .is_err());
        session.device_mut().storage = StorageIndex::Emmc;
        assert_eq!(session.device_mut().mutations(), before);
        session.execute_flash(&mut parameter, table).await.unwrap();
        session.execute_flash(&mut boot, image).await.unwrap();
        assert_eq!(session.device_mut().data[0x2000 * 512], 0);
        assert_eq!(session.device_mut().data[0x2400 * 512], 0x6a);
    });
}

#[test]
fn damaged_parameter_cannot_supply_gpt_or_partition_addresses() {
    block_on(async {
        let mut session = DeviceSession::new("board", MockDevice::new());
        for prefix in ["TYPE:GPT\n", ""] {
            let text = format!("{prefix}CMDLINE:mtdparts=:-@0x800(boot)\n");
            let mut record = formats::encode_parameter_record(text.as_bytes()).unwrap();
            *record.last_mut().unwrap() ^= 1;
            let mut req = request(false, false);
            req.target = WriteTarget::Partition {
                name: "parameter".into(),
            };
            let mut input = MemorySource(record.clone());
            let result = session.prepare_image(&mut input, req).await;
            assert!(result.unwrap_err().message.contains("PARM checksum"));

            let mut firmware = package(&[
                ("parameter", 0, record.clone()),
                ("boot", 0x800, vec![1; 512]),
            ]);
            let result = session
                .prepare_flash(&mut firmware, FlashOptions::default())
                .await;
            assert!(result.unwrap_err().message.contains("PARM checksum"));

            session.device_mut().data[..record.len()].copy_from_slice(&record);
            assert!(session
                .partition_range("boot")
                .await
                .unwrap_err()
                .message
                .contains("PARM checksum"));
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn ambiguous_or_unreadable_package_parameter_is_not_a_legacy_layout() {
    block_on(async {
        let text = b"TYPE:GPT\nCMDLINE:mtdparts=:-@0x800(boot)\n";
        let mut session = DeviceSession::new("board", MockDevice::new());
        for mut source in [
            package(&[
                ("parameter", 0, b"no layout".to_vec()),
                ("boot", 0x800, vec![1; 512]),
            ]),
            package(&[
                ("parameter", 0, text.to_vec()),
                ("parameter", 0, b"bad".to_vec()),
                ("boot", 0x800, vec![1; 512]),
            ]),
        ] {
            assert!(session
                .prepare_flash(&mut source, FlashOptions::default())
                .await
                .is_err());
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn legacy_extra_image_cannot_target_an_unwritten_partition() {
    block_on(async {
        for flags in [1, 5] {
            let mut device = MockDevice::new();
            device.capabilities[0] = flags;
            let mut session = DeviceSession::new("legacy", device);
            for offset in [0x800, 0x810, 0xa01] {
                let mut source = package(&[
                    (
                        "parameter",
                        0,
                        b"CMDLINE:mtdparts=:0x100@0x800(keep),-@0xa00(data)\n".to_vec(),
                    ),
                    ("other", offset, vec![0x66; 512]),
                ]);
                let result = session
                    .prepare_flash(&mut source, FlashOptions::default())
                    .await;
                assert!(result.unwrap_err().message.contains("different partition"));
                assert_eq!(session.device_mut().mutations(), 0);
            }
        }
    });
}

#[test]
fn standalone_legacy_parameter_wraps_text_once_and_reserves_eight_slots() {
    block_on(async {
        for (flags, base) in [(1, 0usize), (5, 0x2000)] {
            let mut device = MockDevice::new();
            device.capabilities[0] = flags;
            let mut session = DeviceSession::new("legacy", device);
            let request = WriteImageRequest {
                name: "parameter".into(),
                target: WriteTarget::Partition {
                    name: "parameter".into(),
                },
                verify: true,
                reboot: false,
            };
            let text = b"CMDLINE:mtdparts=:-@0x800(boot)\n";
            let mut encoded = b"PARM".to_vec();
            encoded.extend_from_slice(&(text.len() as u32).to_le_bytes());
            encoded.extend_from_slice(text);
            encoded.extend_from_slice(&formats::rkaf::update_crc(0, text).to_le_bytes());
            for input in [text.to_vec(), encoded.clone()] {
                let mut source = MemorySource(input);
                let result = session
                    .write_image(&mut source, request.clone())
                    .await
                    .unwrap();
                assert_eq!(result.bytes_written, 8 * 512);
                for slot in 0..8 {
                    let start = (base + slot * 0x100) * 512;
                    assert_eq!(
                        &session.device_mut().data[start..start + encoded.len()],
                        encoded
                    );
                }
                assert_eq!(
                    session.partitions().await.unwrap()[0].start_sector,
                    (base + 0x800) as u64
                );
            }
            let before = session.device_mut().mutations();
            *encoded.last_mut().unwrap() ^= 1;
            for input in [
                encoded,
                b"CMDLINE:mtdparts=:-@0x4(boot)\n".to_vec(),
                b"no partitions".to_vec(),
            ] {
                assert!(session
                    .prepare_image(&mut MemorySource(input), request.clone())
                    .await
                    .is_err());
            }
            assert_eq!(session.device_mut().mutations(), before);
            let mut raw = MemorySource(text.to_vec());
            session
                .write_image(
                    &mut raw,
                    WriteImageRequest {
                        target: WriteTarget::Lba {
                            start_sector: 0x123,
                        },
                        ..request
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                &session.device_mut().data[0x123 * 512..0x123 * 512 + text.len()],
                text
            );
        }
    });
}

#[test]
fn damaged_gpt_cannot_supply_a_write_address() {
    block_on(async {
        for factor in [1, 8] {
            let parts =
                formats::parse_gpt_parameter(b"TYPE:GPT\nCMDLINE:mtdparts=:-@0x100(boot:bootable)")
                    .unwrap()
                    .unwrap();
            let tables = formats::build_gpt_tables_for_device(&parts, 16384, factor).unwrap();
            let block = factor as usize * 512;
            for offset in [block + 16, block * 2 + 32] {
                let mut dev = MockDevice::new();
                dev.sector_code = 200 + factor as u8;
                dev.data[..tables.primary.len()].copy_from_slice(&tables.primary);
                dev.data[offset] ^= 1;
                let mut session = DeviceSession::new("gpt", dev);
                let mut req = request(false, false);
                req.target = WriteTarget::Partition {
                    name: "boot".into(),
                };
                let err = session
                    .prepare_image(&mut MemorySource(vec![1; 512]), req)
                    .await
                    .unwrap_err();
                assert!(err.message.contains("CRC"), "{err}");
                assert_eq!(session.device_mut().mutations(), 0);
            }
        }
    });
}

#[test]
fn missing_or_unreadable_gpt_header_never_reactivates_stale_parameter_addresses() {
    block_on(async {
        let parts = formats::parse_gpt_parameter(b"TYPE:GPT\nCMDLINE:mtdparts=:-@0x400(boot)")
            .unwrap()
            .unwrap();
        let stale = formats::encode_parameter_record(b"CMDLINE:mtdparts=:-@0x100(boot)\n").unwrap();
        for factor in [1, 8] {
            let tables = formats::build_gpt_tables_for_device(&parts, 16384, factor).unwrap();
            for read_error in [true, false] {
                let mut device = MockDevice::new();
                device.sector_code = 200 + factor as u8;
                device.data[..tables.primary.len()].copy_from_slice(&tables.primary);
                let offset = LEGACY_BASE as usize * SECTOR;
                device.data[offset..offset + stale.len()].copy_from_slice(&stale);
                if read_error {
                    device.unreadable_at = Some(factor);
                } else {
                    device.data[factor as usize * SECTOR] ^= 1;
                }
                let mut session = DeviceSession::new("gpt", device);
                assert!(session.partition_range("boot").await.is_err());
                let mut req = request(false, false);
                req.target = WriteTarget::Partition {
                    name: "boot".into(),
                };
                assert!(session
                    .prepare_image(&mut MemorySource(vec![5; 512]), req)
                    .await
                    .is_err());
                assert_eq!(session.device_mut().mutations(), 0);
            }
        }
    });
}

#[test]
fn valid_crc_does_not_make_an_unsafe_gpt_writable() {
    block_on(async {
        let parts = formats::parse_gpt_parameter(
            b"TYPE:GPT\nCMDLINE:mtdparts=:0x100@0x100(uboot),-@0x200(boot)",
        )
        .unwrap()
        .unwrap();
        for (first, last) in [(1, 100), (0x180, 0x220), (0x200, 16383)] {
            let mut tables = formats::build_gpt_tables(&parts, 16384).unwrap();
            let (header, entries) = tables.primary.split_at_mut(1024);
            entries[160..168].copy_from_slice(&(first as u64).to_le_bytes());
            entries[168..176].copy_from_slice(&(last as u64).to_le_bytes());
            let header = &mut header[512..];
            header[88..92].copy_from_slice(&formats::crc32(entries).to_le_bytes());
            header[16..20].fill(0);
            let crc = formats::crc32(&header[..92]);
            header[16..20].copy_from_slice(&crc.to_le_bytes());
            let mut dev = MockDevice::new();
            dev.data[..tables.primary.len()].copy_from_slice(&tables.primary);
            let mut session = DeviceSession::new("unsafe", dev);
            let mut req = request(false, false);
            req.target = WriteTarget::Partition {
                name: "boot".into(),
            };
            assert!(session
                .prepare_image(&mut MemorySource(vec![5; 512]), req)
                .await
                .is_err());
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn gpt_and_parameter_partition_tables_remain_supported() {
    block_on(async {
        let parameter = b"CMDLINE:mtdparts=rk29xxnand:0x20@0x100(boot),-@0x120(rootfs)\n";
        let partitions = formats::parse_parameter_partitions(parameter)
            .unwrap()
            .unwrap();
        for format in ["gpt", "parm", "raw"] {
            let mut device = MockDevice::new();
            if format == "gpt" {
                let tables = formats::build_gpt_tables(&partitions, device.sectors).unwrap();
                device.data[..tables.primary.len()].copy_from_slice(&tables.primary);
            } else if format == "parm" {
                let offset = 0x2000 * SECTOR;
                let record = formats::encode_parameter_record(parameter).unwrap();
                device.data[offset..offset + record.len()].copy_from_slice(&record);
            } else {
                let offset = 0x20 * SECTOR;
                device.data[offset..offset + parameter.len()].copy_from_slice(parameter);
            }
            let mut session = DeviceSession::new("a", device);
            let read = session.partitions().await.unwrap();
            assert_eq!(read.len(), 2);
            assert_eq!(read[0].name, "boot");
            assert_eq!(read[0].start_sector, 0x100);
            assert_eq!(read[0].sector_count, Some(0x20));
            assert_eq!(read[1].name, "rootfs");
            assert_eq!(read[1].start_sector, 0x120);
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[derive(Clone, Copy)]
enum HashReadFailure {
    Error,
    Empty,
    Oversized,
}

struct PatternSource {
    length: u64,
    reads: Vec<(u64, usize)>,
    failure: Option<HashReadFailure>,
    cancel_on_read: Option<(u64, CancellationToken)>,
}

impl PatternSource {
    fn new(length: u64) -> Self {
        Self {
            length,
            reads: Vec::new(),
            failure: None,
            cancel_on_read: None,
        }
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl ByteSource for PatternSource {
    fn len(&self) -> u64 {
        self.length
    }

    async fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> formats::Result<usize> {
        self.reads.push((offset, buffer.len()));
        if offset >= HASH_CHUNK as u64 {
            match self.failure {
                Some(HashReadFailure::Error) => {
                    return Err(formats::Error::new("Source read failed"));
                }
                Some(HashReadFailure::Empty) => return Ok(0),
                Some(HashReadFailure::Oversized) => return Ok(buffer.len() + 1),
                None => {}
            }
        }
        let count = (self.length.saturating_sub(offset)).min(buffer.len() as u64) as usize;
        buffer[..count].fill(0x5a);
        if let Some((cancel_offset, token)) = &self.cancel_on_read {
            if offset >= *cancel_offset {
                token.cancel();
            }
        }
        Ok(count)
    }
}

#[test]
fn preflight_and_recheck_report_real_source_bytes_as_distinct_stages() {
    block_on(async {
        let mut source = MemorySource(vec![0x5a; 2 * HASH_CHUNK + 37]);
        let total = source.len();
        let expected = format!("{:x}", Sha256::digest(&source.0));
        let (mut session, trace) = traced_loader_session(MockDevice::new());
        let plan = session
            .prepare_image(&mut source, request(false, false))
            .await
            .unwrap();
        assert_eq!(plan.summary().source_sha256, expected);
        assert_eq!(session.device_mut().mutations(), 0);
        session.execute_flash(&mut source, plan).await.unwrap();
        assert!(session
            .device_mut()
            .writes
            .iter()
            .all(|(_, bytes)| *bytes <= CHUNK));

        let trace = trace.lock().unwrap();
        let events = &trace.events;
        assert_eq!(events[0].stage, "prepare");
        assert_eq!((events[0].completed, events[0].total), (0, None));
        assert_eq!(events[0].target.as_deref(), Some("boot"));
        for stage in ["hash_source", "check_source"] {
            let progress: Vec<_> = events.iter().filter(|event| event.stage == stage).collect();
            assert_eq!(progress.first().unwrap().completed, 0);
            assert_eq!(progress.last().unwrap().completed, total);
            assert!(
                progress
                    .iter()
                    .all(|event| event.total == Some(total)
                        && event.target.as_deref() == Some("boot"))
            );
            assert!(progress
                .iter()
                .any(|event| event.completed > 0 && event.completed < total));
            assert!(progress
                .windows(2)
                .all(|pair| pair[0].completed < pair[1].completed));
        }
        let prepared = events
            .iter()
            .position(|event| event.stage == "prepared")
            .unwrap();
        let recheck = events
            .iter()
            .position(|event| event.stage == "check_source" && event.completed == 0)
            .unwrap();
        assert!(prepared < recheck);
        assert!(events
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence));
    });
}

#[test]
fn corrupt_package_checksum_is_rejected_before_any_flash_operation() {
    block_on(async {
        let mut session = DeviceSession::new("checksum", MockDevice::new());
        let mut rkaf = package(&[("boot", 0x400, vec![0x33; 512])]);
        let len = rkaf.0.len() - 4;
        let crc = formats::rkaf::update_crc(0, &rkaf.0[..len]);
        rkaf.0[len..].copy_from_slice(&crc.to_le_bytes());
        assert!(session
            .prepare_flash(&mut rkaf, FlashOptions::default())
            .await
            .is_ok());
        rkaf.0[2048] ^= 1;
        let err = session
            .prepare_flash(&mut rkaf, FlashOptions::default())
            .await
            .unwrap_err();
        assert!(err.message.contains("RKAF") && err.message.contains("CRC"));
        rkaf.0[2048] ^= 1;
        let mut rkfw = vec![0; 102];
        rkfw[..4].copy_from_slice(b"RKFW");
        rkfw[33..37].copy_from_slice(&102u32.to_le_bytes());
        rkfw[37..41].copy_from_slice(&(rkaf.len() as u32).to_le_bytes());
        rkfw.extend(rkaf.0);
        rkfw.extend_from_slice(b"11111111111111111111111111111111");
        let err = session
            .prepare_flash(&mut MemorySource(rkfw), FlashOptions::default())
            .await
            .unwrap_err();
        assert!(err.message.contains("RKFW") && err.message.contains("MD5"));
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn firmware_preflight_announces_validation_before_hashing_the_package() {
    block_on(async {
        let mut source = package(&[("boot", 128, vec![0x5a; 512])]);
        let total = source.len();
        let (mut session, trace) = traced_loader_session(MockDevice::new());
        session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .unwrap();
        assert_eq!(session.device_mut().mutations(), 0);
        let trace = trace.lock().unwrap();
        let events = &trace.events;
        assert_eq!(events[0].stage, "prepare");
        assert_eq!((events[0].completed, events[0].total), (0, None));
        let hash: Vec<_> = events
            .iter()
            .filter(|event| event.stage == "hash_source")
            .collect();
        assert_eq!(hash.first().unwrap().completed, 0);
        assert_eq!(hash.last().unwrap().completed, total);
        assert!(hash
            .iter()
            .all(|event| event.target.is_none() && event.total == Some(total)));
        let prepared = events.last().unwrap();
        assert_eq!(prepared.stage, "prepared");
        assert_eq!((prepared.completed, prepared.total), (1, Some(1)));
    });
}

#[test]
fn successive_images_keep_their_progress_targets_and_totals_distinct() {
    block_on(async {
        let (mut session, trace) = traced_loader_session(MockDevice::new());
        for (name, sector, size) in [("boot", 128, 512), ("rootfs", 256, 2048)] {
            let mut source = MemorySource(vec![0x5a; size]);
            let plan = session
                .prepare_image(
                    &mut source,
                    WriteImageRequest {
                        name: name.into(),
                        target: WriteTarget::Lba {
                            start_sector: sector,
                        },
                        verify: false,
                        reboot: false,
                    },
                )
                .await
                .unwrap();
            session.execute_flash(&mut source, plan).await.unwrap();
        }
        let trace = trace.lock().unwrap();
        for (name, size) in [("boot", 512), ("rootfs", 2048)] {
            for stage in ["hash_source", "check_source"] {
                let progress: Vec<_> = trace
                    .events
                    .iter()
                    .filter(|event| event.stage == stage && event.target.as_deref() == Some(name))
                    .collect();
                assert_eq!(progress.len(), 2);
                assert_eq!(progress[0].completed, 0);
                assert_eq!(
                    (progress[1].completed, progress[1].total),
                    (size, Some(size))
                );
            }
        }
        let completed: Vec<_> = trace
            .events
            .iter()
            .filter(|event| event.stage == "completed")
            .map(|event| (event.target.as_deref(), event.completed, event.total))
            .collect();
        assert_eq!(
            completed,
            [
                (Some("boot"), 512, Some(512)),
                (Some("rootfs"), 2048, Some(2048)),
            ]
        );
    });
}

#[test]
fn large_source_hashing_uses_megabyte_reads_and_bounded_byte_progress() {
    block_on(async {
        let total = 128 * HASH_CHUNK as u64 + 511;
        let mut source = PatternSource::new(total);
        let (mut session, trace) = traced_loader_session(MockDevice::new());
        session
            .hash_source(&mut source, "hash_source", Some("rootfs"), None, None)
            .await
            .unwrap();
        assert_eq!(source.reads.len(), 129);
        let mut expected_offset = 0;
        for (offset, bytes) in &source.reads {
            assert_eq!(*offset, expected_offset);
            assert_eq!(*bytes as u64, (total - offset).min(HASH_CHUNK as u64));
            expected_offset += *bytes as u64;
        }
        assert_eq!(expected_offset, total);
        let trace = trace.lock().unwrap();
        let events = &trace.events;
        assert!((3..=102).contains(&events.len()));
        assert_eq!(events.first().unwrap().completed, 0);
        assert_eq!(events.last().unwrap().completed, total);
        assert!(events.iter().all(|event| event.stage == "hash_source"
            && event.target.as_deref() == Some("rootfs")
            && event.total == Some(total)));
        assert!(events
            .windows(2)
            .all(|pair| pair[0].completed < pair[1].completed));
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn cancelled_hashing_never_completes_the_stage_or_mutates_the_device() {
    block_on(async {
        for execute in [false, true] {
            let total = 2 * HASH_CHUNK as u64 + 37;
            let token = CancellationToken::default();
            let mut source = PatternSource::new(total);
            let (session, trace) = traced_loader_session(MockDevice::new());
            let mut session = session.with_cancellation(token.clone());
            let error = if execute {
                let plan = session
                    .prepare_image(&mut source, request(false, true))
                    .await
                    .unwrap();
                source.cancel_on_read = Some((2 * HASH_CHUNK as u64, token));
                session.execute_flash(&mut source, plan).await.unwrap_err()
            } else {
                source.cancel_on_read = Some((2 * HASH_CHUNK as u64, token));
                session
                    .prepare_image(&mut source, request(false, true))
                    .await
                    .unwrap_err()
            };
            assert_eq!(error.code, ErrorCode::Cancelled);
            assert_eq!(session.device_mut().mutations(), 0);
            let stage = if execute {
                "check_source"
            } else {
                "hash_source"
            };
            let trace = trace.lock().unwrap();
            assert!(trace
                .events
                .iter()
                .any(|event| event.stage == stage && event.completed == 0));
            assert!(!trace
                .events
                .iter()
                .any(|event| event.stage == stage && event.completed == total));
            assert!(!trace.events.iter().any(|event| event.stage == "completed"));
        }
    });
}

#[test]
fn failed_or_short_source_reads_never_complete_hashing_or_begin_writes() {
    block_on(async {
        for execute in [false, true] {
            for failure in [
                HashReadFailure::Error,
                HashReadFailure::Empty,
                HashReadFailure::Oversized,
            ] {
                let total = 2 * HASH_CHUNK as u64 + 37;
                let mut source = PatternSource::new(total);
                let (mut session, trace) = traced_loader_session(MockDevice::new());
                let error = if execute {
                    let plan = session
                        .prepare_image(&mut source, request(false, true))
                        .await
                        .unwrap();
                    source.failure = Some(failure);
                    session.execute_flash(&mut source, plan).await.unwrap_err()
                } else {
                    source.failure = Some(failure);
                    session
                        .prepare_image(&mut source, request(false, true))
                        .await
                        .unwrap_err()
                };
                assert!(error.message.contains("read"));
                assert_eq!(session.device_mut().mutations(), 0);
                let stage = if execute {
                    "check_source"
                } else {
                    "hash_source"
                };
                let trace = trace.lock().unwrap();
                assert!(!trace
                    .events
                    .iter()
                    .any(|event| event.stage == stage && event.completed == total));
                assert!(!trace.events.iter().any(|event| event.stage == "completed"));
            }
        }
    });
}

#[test]
fn modified_source_recheck_never_claims_success_or_starts_persistent_writes() {
    block_on(async {
        let mut source = MemorySource(vec![0x5a; 2 * HASH_CHUNK + 37]);
        let total = source.len();
        let (mut session, trace) = traced_loader_session(MockDevice::new());
        let plan = session
            .prepare_image(&mut source, request(false, true))
            .await
            .unwrap();
        *source.0.last_mut().unwrap() ^= 1;
        let error = session.execute_flash(&mut source, plan).await.unwrap_err();
        assert!(error.message.contains("changed after preflight"));
        assert_eq!(session.device_mut().mutations(), 0);
        let trace = trace.lock().unwrap();
        let events: Vec<_> = trace
            .events
            .iter()
            .filter(|event| event.stage == "check_source")
            .collect();
        assert_eq!(events.first().unwrap().completed, 0);
        assert!(events
            .iter()
            .any(|event| event.completed > 0 && event.completed < total));
        assert!(events.iter().all(|event| event.completed < total));
        assert!(!trace.events.iter().any(|event| event.stage == "completed"));
    });
}

#[test]
fn raw_writes_pad_only_the_last_sector_and_verify_before_reboot() {
    block_on(async {
        let bytes = vec![0xa5; CHUNK + 1];
        let mut source = MemorySource(bytes.clone());
        let mut session = DeviceSession::new("board-a", MockDevice::new());
        let plan = session
            .prepare_image(&mut source, request(true, true))
            .await
            .unwrap();
        assert_eq!(session.device_mut().mutations(), 0);
        let result = session.execute_flash(&mut source, plan).await.unwrap();
        let device = session.device_mut();
        assert_eq!(device.writes, [(128, CHUNK), (256, 512)]);
        assert_eq!(&device.data[128 * 512..128 * 512 + bytes.len()], bytes);
        assert!(device.data[256 * 512 + 1..257 * 512]
            .iter()
            .all(|byte| *byte == 0));
        assert!(result.verified && result.rebooted);
        assert_eq!(device.resets, 1);
    });
}

#[test]
fn firmware_progress_keeps_each_successful_stage_and_partition_distinct() {
    block_on(async {
        let parameter =
            b"TYPE: GPT\nCMDLINE:mtdparts=rk29xxnand:0x1000@0x2000(uboot),-@0x3000(rootfs:grow)\n"
                .to_vec();
        let mut source = package(&[
            ("parameter", 0, parameter),
            ("uboot", 0x2000, vec![0x77; 512]),
            ("rootfs", 0x3000, vec![0x66; CHUNK + 512]),
        ]);
        let (mut session, trace) = traced_loader_session(MockDevice::new());
        let mut plan = session
            .prepare_flash(
                &mut source,
                FlashOptions {
                    no_reboot: false,
                    verify: true,
                },
            )
            .await
            .unwrap();
        // A prepared IDBlock exercises persistence progress without coupling this
        // event-order regression to the Loader container fixture's boot format.
        plan.idblock = Some(IdBlock::Direct(
            DirectIdBlock::plan(vec![0xaa; 512], None, false, 16384, &[]).unwrap(),
        ));
        session.execute_flash(&mut source, plan).await.unwrap();
        assert_eq!(session.device_mut().resets, 1);
        let trace = trace.lock().unwrap();
        let events = &trace.events;
        let end = |stage: &str, target: Option<&str>| {
            events
                .iter()
                .position(|event| {
                    event.stage == stage
                        && event.target.as_deref() == target
                        && event
                            .total
                            .is_some_and(|total| total > 0 && event.completed == total)
                })
                .unwrap()
        };
        let begin = |stage: &str, target: Option<&str>| {
            events
                .iter()
                .position(|event| {
                    event.stage == stage
                        && event.target.as_deref() == target
                        && event.completed == 0
                })
                .unwrap()
        };
        assert!(begin("write_idblock", None) < end("write_idblock", None));
        assert!(end("write_idblock", None) < begin("write_gpt", None));
        assert!(end("write_gpt", None) < begin("write_partition", Some("uboot")));
        for name in ["uboot", "rootfs"] {
            assert!(begin("write_partition", Some(name)) < end("write_partition", Some(name)));
            assert!(begin("verify_partition", Some(name)) < end("verify_partition", Some(name)));
        }
        assert!(end("verify_partition", Some("uboot")) < begin("write_partition", Some("rootfs")));
        assert!(end("verify_partition", Some("rootfs")) < begin("reboot", None));
        assert!(begin("reboot", None) < end("reboot", None));
        assert!(end("reboot", None) < end("completed", None));
    });
}

#[test]
fn failed_persistence_table_or_partition_stages_never_report_completion_or_reboot() {
    block_on(async {
        for stage in ["write_idblock", "write_gpt", "write_partition"] {
            let mut device = MockDevice::new();
            device.short_write = stage == "write_gpt";
            device.corrupt_readback = stage != "write_gpt";
            let (mut session, trace) = traced_loader_session(device);
            if stage == "write_partition" {
                session
                    .write_image(&mut MemorySource(vec![0x44; 512]), request(true, true))
                    .await
                    .unwrap_err();
            } else {
                let mut source = package(&[
                    (
                        "parameter",
                        0,
                        b"TYPE: GPT\nCMDLINE:mtdparts=rk29xxnand:-@0x2000(rootfs:grow)\n".to_vec(),
                    ),
                    ("rootfs", 0x2000, vec![0x44; 512]),
                ]);
                let mut plan = session
                    .prepare_flash(
                        &mut source,
                        FlashOptions {
                            no_reboot: false,
                            verify: true,
                        },
                    )
                    .await
                    .unwrap();
                if stage == "write_idblock" {
                    plan.idblock = Some(IdBlock::Direct(
                        DirectIdBlock::plan(vec![0xaa; 512], None, false, 16384, &[]).unwrap(),
                    ));
                }
                session.execute_flash(&mut source, plan).await.unwrap_err();
            }
            assert_eq!(session.device_mut().resets, 0);
            let trace = trace.lock().unwrap();
            assert!(trace
                .events
                .iter()
                .any(|event| event.stage == stage && event.completed == 0));
            assert!(!trace.events.iter().any(|event| {
                event.stage == stage
                    && event
                        .total
                        .is_some_and(|total| total > 0 && event.completed == total)
            }));
            assert!(!trace
                .events
                .iter()
                .any(|event| ["reboot", "completed"].contains(&event.stage.as_str())));
            assert!(!trace
                .events
                .iter()
                .any(|event| event.stage == "verify_partition" && event.completed > 0));
        }
    });
}

#[test]
fn sparse_tail_holes_complete_logical_writes_without_claiming_readback_of_unwritten_bytes() {
    block_on(async {
        let mut source = sparse(3, &[(0xcac1, 1, vec![0x55; 512]), (0xcac3, 2, vec![])]);
        let (mut session, trace) = traced_loader_session(MockDevice::new());
        session
            .write_image(&mut source, request(true, false))
            .await
            .unwrap();
        assert_eq!(session.device_mut().writes.len(), 1);
        let trace = trace.lock().unwrap();
        let written = trace
            .events
            .iter()
            .rev()
            .find(|event| event.stage == "write_partition")
            .unwrap();
        assert_eq!((written.completed, written.total), (1536, Some(1536)));
        let verified = trace
            .events
            .iter()
            .rev()
            .find(|event| event.stage == "verify_partition")
            .unwrap();
        assert_eq!((verified.completed, verified.total), (512, Some(512)));
    });
}

#[test]
fn invalid_last_image_rejects_the_whole_firmware_before_any_write() {
    block_on(async {
        let mut source = package(&[
            ("boot", 128, vec![1; 512]),
            ("rootfs", 16383, vec![2; 1024]),
        ]);
        let mut session = DeviceSession::new("a", MockDevice::new());
        assert!(session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .is_err());
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn real_partition_image_overlaps_are_rejected_before_any_write() {
    block_on(async {
        let mut source = package(&[("boot", 128, vec![1; 1024]), ("misc", 129, vec![2; 512])]);
        let mut session = DeviceSession::new("a", MockDevice::new());
        assert!(session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .unwrap_err()
            .message
            .contains("overlap"));
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn explicit_idblock_is_written_once_and_preserves_the_packaged_ram_loader() {
    block_on(async {
        for (name, path, storage) in [
            ("IdBlOcK", "Image/bootrom.bin", StorageIndex::Emmc),
            ("bootloader", "Image/IDBLOCK.IMG", StorageIndex::SpiNor),
        ] {
            let loader = flashing_loader();
            let explicit = vec![0xa5; 1024];
            let mut source = package_with_paths(&[
                ("loader", "Image/download.bin", u32::MAX, loader.clone()),
                (name, path, 0x40, explicit.clone()),
                ("boot", "Image/boot.img", 128, vec![0x77; 512]),
            ]);
            let mut device = MockDevice::new();
            device.storage = storage;
            let mut session = DeviceSession::new("a", device);
            let plan = session
                .prepare_flash(
                    &mut source,
                    FlashOptions {
                        no_reboot: true,
                        verify: true,
                    },
                )
                .await
                .unwrap();
            assert_eq!(session.device_mut().mutations(), 0);
            assert!(plan.summary.writes_loader);
            assert_eq!(plan.summary.images.len(), 2);
            assert!(plan.idblock.is_none());
            session.execute_flash(&mut source, plan).await.unwrap();
            let device = session.device_mut();
            assert_eq!(device.writes, [(0x40, 1024), (128, 512)]);
            assert_eq!(&device.data[0x40 * 512..0x42 * 512], explicit);
            assert!(device.raw_writes.is_empty());
            assert!(device.controls.is_empty());
            assert_eq!(device.resets, 0);

            let mut ram_session = DeviceSession::new("a", MockDevice::new());
            ram_session
                .download_loader(&mut MemorySource(loader))
                .await
                .unwrap();
            let device = ram_session.device_mut();
            assert_eq!(device.controls, [0x471, 0x472]);
            assert!(device.writes.is_empty());
            assert!(device.raw_writes.is_empty());
            assert_eq!(device.resets, 0);
        }
    });
}

#[test]
fn explicit_idblock_without_a_packaged_loader_is_reported_as_a_loader_write() {
    block_on(async {
        let mut source = package(&[("idblock", 0x40, vec![0xa5; 1024])]);
        let mut session = DeviceSession::new("a", MockDevice::new());
        let plan = session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .unwrap();
        assert!(plan.summary.writes_loader);
        assert!(plan.idblock.is_none());
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn missing_explicit_idblock_still_generates_and_writes_the_loader() {
    block_on(async {
        let loader = flashing_loader();
        let expected = formats::boot::build_loader_idblock(&loader, true)
            .unwrap()
            .0;
        let mut source = package(&[
            ("download.bin", u32::MAX, loader),
            ("boot", 128, vec![0x77; 512]),
        ]);
        let mut session = DeviceSession::new("a", MockDevice::new());
        let plan = session
            .prepare_flash(
                &mut source,
                FlashOptions {
                    no_reboot: true,
                    verify: true,
                },
            )
            .await
            .unwrap();
        assert!(plan.summary.writes_loader);
        assert_eq!(
            plan.idblock.as_ref().map(|idb| match idb {
                IdBlock::Direct(p) => p.bytes.as_slice(),
                IdBlock::RawNand(b) => b.as_slice(),
            }),
            Some(expected.as_slice())
        );
        assert_eq!(session.device_mut().mutations(), 0);
        session.execute_flash(&mut source, plan).await.unwrap();
        let device = session.device_mut();
        assert_eq!(
            device.writes,
            [(0x40, expected.len()), (0x440, expected.len()), (128, 512)]
        );
        assert_eq!(
            &device.data[0x440 * 512..0x440 * 512 + expected.len()],
            expected
        );
        assert_eq!(
            &device.data[0x40 * 512..0x40 * 512 + expected.len()],
            expected
        );
    });
}

#[test]
fn firmware_rechecks_chip_and_direct_lba_before_mutating() {
    block_on(async {
        let mut loader = flashing_loader();
        loader[21..25].copy_from_slice(b"6753");
        update_loader_crc(&mut loader);
        let mut source = package(&[
            ("download.bin", u32::MAX, loader),
            (
                "parameter",
                0,
                b"TYPE:GPT\nCMDLINE:mtdparts=:-@0x2000(boot:bootable)".to_vec(),
            ),
            ("boot", 0x2000, vec![1; 512]),
        ]);
        let mut session = DeviceSession::new("board", MockDevice::new());
        session.device_mut().chip = *b"8653";
        assert!(session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .is_err());
        session.device_mut().chip = *b"6753";
        session.device_mut().capabilities[0] = 0;
        assert!(session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .is_err());
        session.device_mut().capabilities[0] = 1;
        let plan = session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .unwrap();
        session.device_mut().chip = *b"8653";
        assert!(session
            .execute_flash(&mut source, plan.clone())
            .await
            .is_err());
        assert_eq!(session.device_mut().mutations(), 0);
        session.device_mut().chip = *b"6753";
        session.device_mut().corrupt_at = Some(0x440);
        assert!(session.execute_flash(&mut source, plan).await.is_err());
        assert_eq!(session.device_mut().writes.len(), 2);
        assert_eq!(session.device_mut().resets, 0);
    });
}

#[test]
fn direct_idblock_respects_device_block_alignment_and_unwritten_partitions() {
    block_on(async {
        for conflict in [true, false] {
            let mut device = MockDevice::new();
            device.capabilities[0] |= 0x40;
            device.block = 128;
            let layout = if conflict {
                "0x10@0x100(reserved),"
            } else {
                ""
            };
            let parameter = format!("TYPE: GPT\nCMDLINE: mtdparts=:{layout}0x100@0x2000(boot)");
            let mut source = package(&[
                ("download.bin", u32::MAX, flashing_loader()),
                ("parameter", 0, parameter.into_bytes()),
                ("boot", 0x2000, vec![1; 512]),
            ]);
            let mut session = DeviceSession::new("board", device);
            let plan = session
                .prepare_flash(&mut source, FlashOptions::default())
                .await;
            if conflict {
                assert!(plan.is_err());
                assert_eq!(session.device_mut().mutations(), 0);
            } else {
                session
                    .execute_flash(&mut source, plan.unwrap())
                    .await
                    .unwrap();
                assert_eq!(
                    &session.device_mut().writes[..2],
                    &[(128, 65536), (256, 65536)]
                );
            }
        }
    });
}

#[test]
fn unrelated_images_and_misplaced_idblocks_cannot_override_generated_metadata() {
    block_on(async {
        for (name, path, start) in [
            ("misc", "Image/misc.img", 0x40),
            ("idblock", "Image/idblock.img", 0x41),
        ] {
            let mut source = package_with_paths(&[
                ("loader", "download.bin", u32::MAX, flashing_loader()),
                (name, path, start, vec![0xa5; 512]),
            ]);
            let mut session = DeviceSession::new("a", MockDevice::new());
            let error = session
                .prepare_flash(&mut source, FlashOptions::default())
                .await
                .unwrap_err();
            assert!(error.message.contains("overlaps IDBlock or GPT metadata"));
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn idblock_override_uses_the_final_partition_address() {
    block_on(async {
        let parameter = b"CMDLINE:mtdparts=rk29xxnand:0x20@0x41(idblock)\n".to_vec();
        let mut source = package(&[
            ("download.bin", u32::MAX, flashing_loader()),
            ("idblock", 0x40, vec![0xa5; 512]),
            ("parameter", 0, parameter),
        ]);
        let mut session = DeviceSession::new("a", MockDevice::new());
        let error = session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .unwrap_err();
        assert!(error.message.contains("overlaps IDBlock or GPT metadata"));
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn env_at_zero_keeps_packaged_nand_idblock_and_never_erases_raw_blocks() {
    block_on(async {
        for include_idblock in [true, false] {
            let mut entries = vec![
                ("download.bin", u32::MAX, flashing_loader()),
                ("env", 0, spi_nand_env_image()),
                ("uboot", 0x400, vec![0x33; 512]),
            ];
            if include_idblock {
                entries.push(("idblock", 0x200, vec![0xa5; 1024]));
            }
            let mut source = package(&entries);
            let mut device = MockDevice::new();
            device.storage = StorageIndex::SpiNand;
            device.capabilities[0] = 5;
            device.sectors = 0x7fc00;
            let mut session = DeviceSession::new("rv1106", device);
            let plan = session
                .prepare_flash(&mut source, FlashOptions::default())
                .await
                .unwrap();
            assert!(plan.idblock.is_none());
            assert_eq!(plan.summary.writes_loader, include_idblock);
            session.execute_flash(&mut source, plan).await.unwrap();
            let device = session.device_mut();
            assert!(device.raw_writes.is_empty() && device.erased_blocks.is_empty());
            assert_eq!(device.data[0x400 * 512], 0x33);
            assert_eq!(
                device.data[0x200 * 512],
                if include_idblock { 0xa5 } else { 0 }
            );
        }
    });
}

#[test]
fn env_metadata_cannot_redirect_idblock_or_coexist_with_gpt() {
    block_on(async {
        for case in ["crc", "conflict", "gpt", "no-direct"] {
            let mut env = spi_nand_env_image();
            if case == "crc" {
                env[0] ^= 1;
            }
            let mut entries = vec![
                ("env", 0, env),
                (
                    "idblock",
                    if case == "conflict" { 0x300 } else { 0x200 },
                    vec![1; 512],
                ),
            ];
            if case == "gpt" {
                entries.push((
                    "parameter",
                    0,
                    b"TYPE: GPT\nCMDLINE:mtdparts=:-@0x800(boot)".to_vec(),
                ));
            }
            let mut device = MockDevice::new();
            device.storage = StorageIndex::SpiNand;
            device.sectors = 0x7fc00;
            if case == "no-direct" {
                device.capabilities[0] = 0;
            }
            let mut session = DeviceSession::new("rv1106", device);
            let mut source = package(&entries);
            assert!(
                session
                    .prepare_flash(&mut source, FlashOptions::default())
                    .await
                    .is_err(),
                "{case}"
            );
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn legacy_parameter_uses_only_the_declared_eight_slots() {
    block_on(async {
        for reserved in [0u32, 0x800, 7, 0x1000] {
            let mut source = package(&[
                (
                    "parameter",
                    0,
                    b"CMDLINE:mtdparts=:-@0x800(boot)\n".to_vec(),
                ),
                ("boot", 0x800, vec![0x66; 512]),
            ]);
            source.0[232..236].copy_from_slice(&reserved.to_le_bytes());
            let mut device = MockDevice::new();
            device.capabilities[0] = 5;
            let mut session = DeviceSession::new("legacy", device);
            let result = session
                .prepare_flash(&mut source, FlashOptions::default())
                .await;
            if matches!(reserved, 7 | 0x1000) {
                assert!(result.is_err());
                assert_eq!(session.device_mut().mutations(), 0);
                continue;
            }
            let plan = result.unwrap();
            let count = if reserved == 0 { 1 } else { 8 };
            assert_eq!(plan.summary.images.len(), count + 1);
            session.execute_flash(&mut source, plan).await.unwrap();
            for i in 0..count {
                assert_eq!(
                    session.device_mut().writes[i],
                    (0x2000 + i as u32 * 0x100, 512)
                );
            }
            assert_eq!(session.device_mut().writes[count], (0x2800, 512));
        }
    });
}

#[test]
fn legacy_parameter_round_trip_keeps_the_same_physical_partition_start() {
    block_on(async {
        for (flags, base) in [(1, 0), (5, 0x2000)] {
            let mut device = MockDevice::new();
            device.capabilities[0] = flags;
            let mut session = DeviceSession::new("legacy", device);
            let text = b"CMDLINE:mtdparts=:-@0x800(boot)\n";
            let parm = formats::encode_parameter_record(text).unwrap();
            let mut source = package(&[("parameter", 0, parm), ("boot", 0x800, vec![7; 512])]);
            let plan = session
                .prepare_flash(&mut source, FlashOptions::default())
                .await
                .unwrap();
            session.execute_flash(&mut source, plan).await.unwrap();
            assert_eq!(
                session.partitions().await.unwrap()[0].start_sector,
                base + 0x800
            );
        }
    });
}

#[test]
fn legacy_parameter_applies_first_4m_only_to_relative_addresses() {
    block_on(async {
        for (flags, base) in [(1, 0u64), (5, 0x2000)] {
            let mut device = MockDevice::new();
            device.capabilities[0] = flags;
            let mut session = DeviceSession::new("legacy", device);
            let mut source = package(&[
                (
                    "parameter",
                    0,
                    b"CMDLINE:mtdparts=rk29xxnand:0x80@0x800(boot),-@0x900(data)\n".to_vec(),
                ),
                ("boot", 0x800, vec![0x5a; 512]),
                ("data", 0x900, vec![0xa5; 512]),
            ]);
            let plan = session
                .prepare_flash(&mut source, FlashOptions::default())
                .await
                .unwrap();
            let images = &plan.summary.images;
            assert_eq!(images[0].start_sector, base);
            assert_eq!(images[1].start_sector, base + 0x800);
            assert_eq!(images[2].partition_sectors, Some(0x4000 - base - 0x900));
            session.device_mut().capabilities[0] ^= 4;
            assert!(session.execute_flash(&mut source, plan).await.is_err());
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn explicit_idblock_does_not_replace_raw_nand_boot_copies() {
    block_on(async {
        let loader = flashing_loader();
        let expected = formats::boot::build_loader_idblock(&loader, true)
            .unwrap()
            .0;
        let mut source = package(&[
            ("download.bin", u32::MAX, loader),
            ("idblock", 0x40, vec![0xa5; 1024]),
        ]);
        let mut device = MockDevice::new();
        device.storage = StorageIndex::SpiNand;
        let mut session = DeviceSession::new("a", device);
        let plan = session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .unwrap();
        assert!(plan.summary.writes_loader);
        assert_eq!(
            plan.idblock.as_ref().map(|idb| match idb {
                IdBlock::Direct(p) => p.bytes.as_slice(),
                IdBlock::RawNand(b) => b.as_slice(),
            }),
            Some(expected.as_slice())
        );
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn explicit_idblock_preserves_gpt_and_partition_overlap_protection() {
    block_on(async {
        for (name, start) in [("metadata", 1), ("misc", 0x40)] {
            let parameter =
                b"TYPE: GPT\nCMDLINE:mtdparts=rk29xxnand:0x1000@0x2000(boot)\n".to_vec();
            let mut source = package(&[
                ("download.bin", u32::MAX, flashing_loader()),
                ("idblock", 0x40, vec![0xa5; 1024]),
                ("parameter", 0, parameter),
                (name, start, vec![0x55; 512]),
            ]);
            let mut session = DeviceSession::new("a", MockDevice::new());
            let error = session
                .prepare_flash(&mut source, FlashOptions::default())
                .await
                .unwrap_err();
            assert!(error.message.contains("overlap"));
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn sparse_chunks_cannot_exceed_declared_output_or_partition_before_writing() {
    block_on(async {
        let mut source = sparse(1, &[(0xcac1, 2, vec![1; 1024])]);
        let mut session = DeviceSession::new("a", MockDevice::new());
        let error = session
            .prepare_image(&mut source, request(false, false))
            .await
            .unwrap_err();
        assert!(error.message.contains("declared output"));
        assert_eq!(session.device_mut().mutations(), 0);
        let mut truncated = MemorySource(0xed26_ff3au32.to_le_bytes().to_vec());
        assert!(session
            .prepare_image(&mut truncated, request(false, false))
            .await
            .is_err());
    });
}

#[test]
fn sparse_raw_fill_and_holes_keep_their_logical_offsets() {
    block_on(async {
        let mut source = sparse(
            3,
            &[
                (0xcac1, 1, vec![0x55; 512]),
                (0xcac3, 1, vec![]),
                (0xcac2, 1, vec![1, 2, 3, 4]),
            ],
        );
        let mut session = DeviceSession::new("a", MockDevice::new());
        session
            .write_image(&mut source, request(true, false))
            .await
            .unwrap();
        let device = session.device_mut();
        assert_eq!(device.writes, [(128, 512), (130, 512)]);
        assert_eq!(device.lba_erases, [(128, 3)]);
        assert!(device.data[129 * 512..130 * 512]
            .iter()
            .all(|byte| *byte == 0xff));
        assert_eq!(
            &device.data[130 * 512..130 * 512 + 8],
            &[1, 2, 3, 4, 1, 2, 3, 4]
        );
    });
}

#[test]
fn changed_source_target_and_storage_invalidate_the_plan_without_writing() {
    block_on(async {
        let mut session = DeviceSession::new("a", MockDevice::new());
        let mut source = MemorySource(vec![1; 512]);
        let plan = session
            .prepare_image(&mut source, request(false, false))
            .await
            .unwrap();
        source.0[0] = 2;
        assert!(session
            .execute_flash(&mut source, plan.clone())
            .await
            .unwrap_err()
            .message
            .contains("changed"));
        source.0[0] = 1;
        session.device_mut().storage = StorageIndex::Sd0;
        assert!(session
            .execute_flash(&mut source, plan.clone())
            .await
            .unwrap_err()
            .message
            .contains("storage"));
        assert_eq!(session.device_mut().mutations(), 0);
        let mut other = DeviceSession::new("b", MockDevice::new());
        assert!(other
            .execute_flash(&mut source, plan)
            .await
            .unwrap_err()
            .message
            .contains("target"));
        assert_eq!(other.device_mut().mutations(), 0);
    });
}

#[test]
fn storage_aliases_and_erase_geometry_changes_invalidate_the_plan() {
    block_on(async {
        for (original, replacement) in [
            (StorageIndex::SpiNor, StorageIndex::MtdBlkSpiNor),
            (StorageIndex::SpiNand, StorageIndex::MtdBlkSpiNand),
        ] {
            assert_eq!(storage_name(original), storage_name(replacement));
            let mut device = MockDevice::new();
            device.storage = original;
            let mut session = DeviceSession::new("a", device);
            let mut source = MemorySource(vec![1; 512]);
            let plan = session
                .prepare_image(&mut source, request(false, false))
                .await
                .unwrap();
            session.device_mut().storage = replacement;
            assert!(session
                .execute_flash(&mut source, plan)
                .await
                .unwrap_err()
                .message
                .contains("storage"));
            assert_eq!(session.device_mut().mutations(), 0);
        }
        for change_capacity in [true, false] {
            let mut device = MockDevice::new();
            device.storage = StorageIndex::MtdBlkSpiNand;
            let mut session = DeviceSession::new("a", device);
            let mut source = MemorySource(vec![1; 512]);
            let plan = session
                .prepare_image(&mut source, request(false, false))
                .await
                .unwrap();
            if change_capacity {
                session.device_mut().sectors += 1;
            } else {
                session.device_mut().block *= 2;
            }
            assert!(session
                .execute_flash(&mut source, plan)
                .await
                .unwrap_err()
                .message
                .contains("geometry"));
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn short_writes_and_failed_readback_never_report_success_or_reboot() {
    block_on(async {
        for short in [true, false] {
            let mut device = MockDevice::new();
            device.short_write = short;
            device.corrupt_readback = !short;
            let mut session = DeviceSession::new("a", device);
            let mut source = MemorySource(vec![1; 512]);
            let error = session
                .write_image(&mut source, request(true, true))
                .await
                .unwrap_err();
            assert_eq!(
                error.code,
                if short {
                    ErrorCode::Transport
                } else {
                    ErrorCode::VerificationFailed
                }
            );
            assert_eq!(session.device_mut().resets, 0);
        }
    });
}

#[test]
fn cancellation_stops_at_the_next_block_boundary_without_reboot() {
    block_on(async {
        let token = CancellationToken::default();
        let mut device = MockDevice::new();
        device.cancel_on_write = Some(token.clone());
        let mut session = DeviceSession::new("a", device).with_cancellation(token);
        let mut source = MemorySource(vec![1; CHUNK + 512]);
        let error = session
            .write_image(&mut source, request(false, true))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Cancelled);
        assert_eq!(session.device_mut().writes.len(), 1);
        assert_eq!(session.device_mut().resets, 0);
    });
}

#[test]
fn loader_download_is_ram_only_and_reconnects_the_bound_device() {
    block_on(async {
        let (mut session, trace) = traced_loader_session(MockDevice::new());
        let mut source = loader();
        session.download_loader(&mut source).await.unwrap();
        let device = session.device_mut();
        assert_eq!(device.controls, [0x471, 0x472]);
        assert_eq!(device.reconnects, 1);
        assert_eq!(device.mutations(), device.controls.len());

        let trace = trace.lock().unwrap();
        assert_eq!(
            trace.steps,
            [
                LoaderStep::Event("download_loader".into()),
                LoaderStep::Transfer(0x471),
                LoaderStep::Event("download_loader".into()),
                LoaderStep::Event("download_loader".into()),
                LoaderStep::Transfer(0x472),
                LoaderStep::Event("download_loader".into()),
                LoaderStep::Event("loader_transferred".into()),
                LoaderStep::Event("waiting_for_loader".into()),
                LoaderStep::Sleep,
                LoaderStep::Reconnect,
                LoaderStep::FlashInfo,
                LoaderStep::Event("loader_ready".into()),
            ]
        );
        assert_eq!(
            trace
                .events
                .iter()
                .map(|event| event.sequence)
                .collect::<Vec<_>>(),
            [1, 2, 3, 4, 5, 6, 7]
        );
        for (events, name) in trace.events[..4]
            .as_chunks::<2>()
            .0
            .iter()
            .zip(["DDR", "UsbPlug"])
        {
            assert!(events.iter().all(|event| event.stage == "download_loader"
                && event.target.as_deref() == Some(name)
                && event.total == Some(4)));
            assert_eq!(events[0].completed, 0);
            assert_eq!(events[1].completed, 4);
            assert_eq!(events[0].message, format!("Downloading {name}"));
            assert_eq!(events[1].message, format!("{name} downloaded"));
        }
        let transferred = &trace.events[4];
        assert_eq!(transferred.target, None);
        assert_eq!(transferred.completed, 1);
        assert_eq!(transferred.total, Some(1));
        assert_eq!(
            transferred.message,
            "RAM Loader transfer completed; waiting for USB connection"
        );
        assert!(transferred.error.is_none());
        let waiting = &trace.events[5];
        assert_eq!(waiting.stage, "waiting_for_loader");
        assert_eq!(waiting.target, None);
        assert_eq!(waiting.total, None);
        assert_eq!(waiting.completed, 0);
    });
}

#[test]
fn unnamed_ram_entries_have_distinct_progress_targets() {
    block_on(async {
        let (mut session, trace) = traced_loader_session(MockDevice::new());
        let mut source = loader();
        for offset in [102, 159] {
            source.0[offset + 5..offset + 45].fill(0);
        }
        update_loader_crc(&mut source.0);
        session.download_loader(&mut source).await.unwrap();
        let trace = trace.lock().unwrap();
        let targets: Vec<_> = trace
            .events
            .iter()
            .filter(|event| event.stage == "download_loader")
            .map(|event| event.target.as_deref().unwrap())
            .collect();
        assert_eq!(
            targets,
            [
                "RAM 0x471 #1",
                "RAM 0x471 #1",
                "RAM 0x472 #1",
                "RAM 0x472 #1"
            ]
        );
    });
}

#[test]
fn loader_readiness_retries_do_not_claim_transfer_percentages_or_completion() {
    block_on(async {
        let mut device = MockDevice::new();
        device.sectors = 0;
        let (mut session, trace) = traced_loader_session(device);
        let error = session.download_loader(&mut loader()).await.unwrap_err();
        assert_eq!(error.message, "Loader reports empty flash");
        let trace = trace.lock().unwrap();
        let waiting: Vec<_> = trace
            .events
            .iter()
            .filter(|event| event.stage == "waiting_for_loader")
            .collect();
        assert_eq!(waiting.len(), 121);
        assert!(waiting.iter().all(|event| event.total.is_none()));
        assert!(trace
            .events
            .iter()
            .all(|event| event.stage != "loader_ready"));
    });
}

#[test]
fn failed_ram_transfer_never_reports_loader_transferred_or_reconnects() {
    block_on(async {
        for area in [0x471, 0x472] {
            let mut device = MockDevice::new();
            device.fail_control_area = Some(area);
            let (mut session, trace) = traced_loader_session(device);
            let error = session.download_loader(&mut loader()).await.unwrap_err();
            assert_eq!(error.code, ErrorCode::Transport);
            assert!(error
                .message
                .contains(&format!("area 0x{area:03x}, index 0, 4 bytes")));
            assert!(error.message.ends_with("Mock RAM transfer failed"));
            let device = session.device_mut();
            assert_eq!(device.reconnects, 0);
            assert_eq!(device.mutations(), device.controls.len());

            let trace = trace.lock().unwrap();
            let mut expected = vec![
                LoaderStep::Event("download_loader".into()),
                LoaderStep::Transfer(0x471),
            ];
            if area == 0x472 {
                expected.extend([
                    LoaderStep::Event("download_loader".into()),
                    LoaderStep::Event("download_loader".into()),
                    LoaderStep::Transfer(0x472),
                ]);
            }
            assert_eq!(trace.steps, expected);
            assert!(trace
                .events
                .iter()
                .all(|event| event.stage == "download_loader"));
            let failed = trace.events.last().unwrap();
            assert_eq!(
                failed.target.as_deref(),
                Some(if area == 0x471 { "DDR" } else { "UsbPlug" })
            );
            assert_eq!((failed.completed, failed.total), (0, Some(4)));
        }
    });
}

#[test]
fn reconnect_failure_preserves_transfer_checkpoint_without_reporting_loader_ready() {
    block_on(async {
        let mut device = MockDevice::new();
        device.fail_reconnect = true;
        let (mut session, trace) = traced_loader_session(device);
        let error = session.download_loader(&mut loader()).await.unwrap_err();
        assert_eq!(error.message, "Mock reconnect failed");
        let device = session.device_mut();
        assert_eq!(device.controls, [0x471, 0x472]);
        assert_eq!(device.reconnects, 1);
        assert_eq!(device.mutations(), device.controls.len());

        let trace = trace.lock().unwrap();
        assert_eq!(
            trace.steps,
            [
                LoaderStep::Event("download_loader".into()),
                LoaderStep::Transfer(0x471),
                LoaderStep::Event("download_loader".into()),
                LoaderStep::Event("download_loader".into()),
                LoaderStep::Transfer(0x472),
                LoaderStep::Event("download_loader".into()),
                LoaderStep::Event("loader_transferred".into()),
                LoaderStep::Event("waiting_for_loader".into()),
                LoaderStep::Sleep,
                LoaderStep::Reconnect,
            ]
        );
        assert_eq!(trace.events.len(), 6);
        assert_eq!(trace.events[4].sequence, 5);
        assert_eq!(trace.events[4].stage, "loader_transferred");
        assert_eq!(trace.events[5].stage, "waiting_for_loader");
        assert_eq!(trace.events[5].total, None);
    });
}

#[test]
fn damaged_loader_is_rejected_before_ram_transfer_and_idblock_generation() {
    block_on(async {
        let mut data = flashing_loader();
        data[330] ^= 1;
        let mut session = DeviceSession::new("board", MockDevice::new());
        let error = session
            .download_loader(&mut MemorySource(data.clone()))
            .await
            .unwrap_err();
        assert!(error.message.contains("CRC"));
        assert!(formats::boot::build_loader_idblock(&data, true)
            .unwrap_err()
            .contains("CRC"));
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn malformed_later_loader_entry_is_rejected_before_any_control_transfer() {
    block_on(async {
        let mut session = DeviceSession::new("a", MockDevice::new());
        let mut source = loader();
        source.0[159 + 49..159 + 53].copy_from_slice(&999u32.to_le_bytes());
        assert!(session.download_loader(&mut source).await.is_err());
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn loader_validation_can_reject_a_late_entry_before_a_host_changes_device_mode() {
    let mut source = loader();
    validate_loader(&source.0).unwrap();
    source.0[159 + 49..159 + 53].copy_from_slice(&999u32.to_le_bytes());
    let error = validate_loader(&source.0).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "Loader entry data is truncated");
    assert!(validate_loader(&source.0[..40])
        .unwrap_err()
        .message
        .contains("header"));
}

#[test]
fn maskrom_transition_and_final_reset_have_distinct_progress_stages_in_one_session() {
    block_on(async {
        let (mut session, trace) = traced_loader_session(MockDevice::new());
        session.reset(ResetOpcode::Maskrom).await.unwrap();
        session.reset(ResetOpcode::Reset).await.unwrap();
        assert_eq!(session.device_mut().resets, 2);
        assert_eq!(session.device_mut().mutations(), 2);
        let trace = trace.lock().unwrap();
        let stages: Vec<_> = trace
            .events
            .iter()
            .map(|event| (event.stage.as_str(), event.completed, event.total))
            .collect();
        assert_eq!(
            stages,
            [
                ("enter_maskrom", 0, Some(1)),
                ("enter_maskrom", 1, Some(1)),
                ("reboot", 0, Some(1)),
                ("reboot", 1, Some(1)),
            ]
        );
        assert!(trace.events.iter().all(|event| event.target.is_none()));
    });
}

#[test]
fn aligned_grow_reserves_the_full_vendor_tail_before_any_write() {
    block_on(async {
        for prefix in [
            "GROW_ALIGN: 1\nCMDLINE:mtdparts=:",
            "CMDLINE:mtdparts=:0x100@0x100(cache),",
        ] {
            let parameter = format!("TYPE:GPT\n{prefix}-@0x2800(user:grow)\n").into_bytes();
            let mut source = package(&[
                ("parameter", 0, parameter),
                ("user", 0x2800, vec![0xa5; (16384 - 0x2800 - 63) * 512]),
            ]);
            let mut session = DeviceSession::new("test", MockDevice::new());
            assert!(session
                .prepare_flash(&mut source, FlashOptions::default())
                .await
                .is_err());
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn ssfw_writes_only_the_selected_storage_member() {
    block_on(async {
        let mut bytes = vec![0; 2048];
        bytes[..4].copy_from_slice(b"SSFW");
        bytes[8..12].copy_from_slice(&64u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&2u32.to_le_bytes());
        for (i, (mask, name, value)) in [(2u32, "mmc.img", 0x22), (0x100, "nand.img", 0x55)]
            .into_iter()
            .enumerate()
        {
            let child = package(&[("boot", 128, vec![value; 512])]);
            let offset = bytes.len() as u64;
            let entry = &mut bytes[64 + i * 64..128 + i * 64];
            entry[..8].copy_from_slice(&offset.to_le_bytes());
            entry[8..16].copy_from_slice(&child.len().to_le_bytes());
            entry[16..20].copy_from_slice(&mask.to_le_bytes());
            entry[32..32 + name.len()].copy_from_slice(name.as_bytes());
            bytes.extend(child.0);
        }
        let mut source = MemorySource(bytes);
        for (storage, expected) in [
            (StorageIndex::Emmc, 0x22),
            (StorageIndex::MtdBlkSpiNand, 0x55),
            (StorageIndex::SpiNand, 0x55),
            (StorageIndex::Ufs, 0),
        ] {
            let mut device = MockDevice::new();
            device.storage = storage;
            let mut session = DeviceSession::new("multi", device);
            let plan = session
                .prepare_flash(&mut source, FlashOptions::default())
                .await;
            if expected == 0 {
                assert!(plan.unwrap_err().message.contains("SSFW"));
                assert_eq!(session.device_mut().mutations(), 0);
            } else {
                let plan = plan.unwrap();
                assert_eq!(plan.summary().images.len(), 1);
                assert_eq!(plan.summary().source_size, source.len());
                assert!(!plan.summary().warnings.is_empty());
                session.execute_flash(&mut source, plan).await.unwrap();
                assert_eq!(session.device_mut().data[128 * 512], expected);
                assert_eq!(session.device_mut().writes, [(128, 512)]);
                assert_eq!(session.device_mut().storage, storage);
            }
        }
    });
}

#[test]
fn rkaf_limits_and_unwritten_gpt_partitions_are_never_overrun() {
    block_on(async {
        for (name, lba, size) in [
            ("boot", 0x1000, 1u32),
            ("extra", 0xfff, 0),
            ("extra", 0x1001, 0),
        ] {
            let mut source = package(&[
                (
                    "parameter",
                    0,
                    b"TYPE:GPT\nCMDLINE:mtdparts=:0x100@0x1000(boot),-@0x2000(data)".to_vec(),
                ),
                (name, lba, vec![1; 1024]),
            ]);
            let pos = 140 + 112 + 92;
            source.0[pos..pos + 4].copy_from_slice(&size.to_le_bytes());
            let mut session = DeviceSession::new("safe", MockDevice::new());
            assert!(
                session
                    .prepare_flash(&mut source, FlashOptions::default())
                    .await
                    .is_err(),
                "{name}: {lba:#x}"
            );
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn conflicting_rkaf_and_gpt_addresses_are_rejected_before_mutation() {
    block_on(async {
        let mut source = package(&[
            (
                "parameter",
                0,
                b"TYPE: GPT\nCMDLINE:mtdparts=:-@0x2000(rootfs:grow)".to_vec(),
            ),
            ("rootfs", 0x2100, vec![1; 512]),
        ]);
        let mut session = DeviceSession::new("mock", MockDevice::new());
        let err = session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .unwrap_err();
        assert!(err.message.contains("rootfs") && err.message.contains("0x2100"));
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn gpt_grow_image_cannot_overwrite_the_backup_table() {
    block_on(async {
        let parameter = b"TYPE: GPT\nCMDLINE:mtdparts=rk29xxnand:-@0x2800(rootfs:grow)\n".to_vec();
        let oversized = vec![0; (16384 - 0x2800) * 512];
        let mut source = package(&[("parameter", 0, parameter), ("rootfs", 0x2800, oversized)]);
        let mut session = DeviceSession::new("a", MockDevice::new());
        assert!(session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .unwrap_err()
            .message
            .contains("partition"));
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn rk3506_gpt_writes_no_legacy_parameter_copy() {
    block_on(async {
        let parameter =
            b"TYPE: GPT\nCMDLINE:mtdparts=rk29xxnand:0x2000@0x2000(uboot),-@0x4000(rootfs:grow)\n"
                .to_vec();
        let mut device = MockDevice::new();
        device.sectors = 32768;
        device.data.resize(32768 * 512, 0);
        let mut source = package(&[
            ("parameter", 0, parameter),
            ("uboot", 0x2000, vec![0x77; 512]),
            ("rootfs", 0x4000, vec![0x66; 512]),
        ]);
        let mut session = DeviceSession::new("rk3506", device);
        let plan = session
            .prepare_flash(
                &mut source,
                FlashOptions {
                    no_reboot: true,
                    verify: true,
                },
            )
            .await
            .unwrap();
        assert_eq!(plan.summary.images.len(), 2);
        assert!(plan.summary.warnings.is_empty());
        session.execute_flash(&mut source, plan).await.unwrap();
        assert_eq!(
            &session.device_mut().data[0x2000 * 512..0x2001 * 512],
            &[0x77; 512]
        );
        assert_eq!(&session.device_mut().data[512..520], b"EFI PART");
    });
}

#[test]
fn filesystem_erase_follows_signatures_and_respects_partition_boundaries() {
    block_on(async {
        let mut dhara = vec![0; 0x8000];
        dhara[0x7800..0x7804].copy_from_slice(b"Dha\0");
        let parameter = b"TYPE: GPT\nCMDLINE:mtdparts=:0x100@0x3000(custom),\
            0x180@0x3100(a),0x180@0x3280(b),-@0x3400(untouched)\n";
        let mut source = package(&[
            ("parameter", 0, parameter.to_vec()),
            ("custom", 0x3000, dhara),
            ("a", 0x3100, vec![0x85, 0x19, 0x01, 0xe0]),
            ("b", 0x3280, vec![0x85, 0x19, 0x03, 0x20]),
        ]);
        let mut device = MockDevice::new();
        device.storage = StorageIndex::MtdBlkSpiNand;
        let mut session = DeviceSession::new("raw", device);
        let plan = session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .unwrap();
        session.execute_flash(&mut source, plan).await.unwrap();
        assert_eq!(
            session.device_mut().erased_blocks,
            [48, 0x3100, 0x3200, 0x3280, 0x3380]
        );
        assert_eq!(
            session.device_mut().lba_erases,
            [(0x3100, 256), (0x3200, 128), (0x3280, 256), (0x3380, 128)]
        );
    });
}

#[test]
fn sparse_trailing_data_is_not_written_or_erased() {
    block_on(async {
        let mut source = sparse(1, &[(0xcac3, 1, vec![])]);
        source.0.extend_from_slice(b"extra");
        let mut session = DeviceSession::new("sparse", MockDevice::new());
        assert!(session
            .prepare_image(&mut source, request(false, false))
            .await
            .is_err());
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn sparse_erases_only_its_expanded_image_and_known_partition_footer() {
    block_on(async {
        let img = sparse(
            3,
            &[
                (0xcac1, 1, vec![1; 512]),
                (0xcac3, 1, vec![]),
                (0xcac2, 1, vec![0; 4]),
            ],
        );
        let mut source = package(&[
            (
                "parameter",
                0,
                b"TYPE: GPT\nCMDLINE:mtdparts=:0x200@0x3000(system),-@0x3200(keep)\n".to_vec(),
            ),
            ("system", 0x3000, img.0),
        ]);
        let mut device = MockDevice::new();
        device.data.fill(0x55);
        let mut session = DeviceSession::new("android", device);
        let plan = session
            .prepare_flash(
                &mut source,
                FlashOptions {
                    verify: true,
                    no_reboot: true,
                },
            )
            .await
            .unwrap();
        let system = &plan.summary.images[0];
        assert_eq!(
            system.erase_ranges,
            [
                SectorRange {
                    start_sector: 0x3000,
                    sector_count: 3
                },
                SectorRange {
                    start_sector: 0x31c0,
                    sector_count: 64
                }
            ]
        );
        let mut other = system.clone();
        other.erase_ranges.clear();
        other.start_sector = 0x31ff;
        assert!(system.overlaps(&other) && other.overlaps(system));
        other.start_sector = 0x3200;
        assert!(!system.overlaps(&other));
        other.start_sector = 0x3003;
        assert!(!other.overlaps(system));
        session.execute_flash(&mut source, plan).await.unwrap();
        let d = session.device_mut();
        assert_eq!(d.lba_erases, [(0x3000, 3), (0x31c0, 64)]);
        assert_eq!(d.data[0x3000 * 512], 1);
        assert_eq!(d.data[0x3001 * 512], 0xff);
        assert_eq!(d.data[0x3002 * 512], 0);
        assert_eq!(d.data[0x3003 * 512], 0x55);
        assert_eq!(d.data[0x3200 * 512], 0x55);
    });
}

#[test]
fn invalid_ubi_page_layout_is_rejected_before_erase_or_write() {
    block_on(async {
        for (page, size, offset) in [(4, 512, 4096u32), (0, 512, 2048), (4, 19, 0)] {
            let mut ubi = vec![0; size];
            ubi[..4].copy_from_slice(b"UBI#");
            if size >= 20 {
                ubi[16..20].copy_from_slice(&offset.to_be_bytes());
            }
            let mut device = MockDevice::new();
            device.page = page;
            device.storage = StorageIndex::SpiNand;
            let mut session = DeviceSession::new("test", device);
            let mut source = package(&[("test", 0x3000, ubi.clone())]);
            let err = session
                .prepare_flash(&mut source, FlashOptions::default())
                .await
                .unwrap_err();
            assert!(err.message.contains("UBI"));
            let mut image = MemorySource(ubi);
            assert!(session
                .prepare_image(&mut image, request(true, false))
                .await
                .unwrap_err()
                .message
                .contains("UBI"));
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn ubi_erase_respects_unpacked_partitions_and_explicit_grow_bounds() {
    block_on(async {
        let parameter = b"CMDLINE:mtdparts=rk29xxnand:-@0x3000(custom-volume:grow),\
            0x100@0x3100(unpacked),-@0x3200(tail:grow)\n"
            .to_vec();
        let mut ubi = vec![0; 512];
        ubi[..4].copy_from_slice(b"UBI#");
        ubi[16..20].copy_from_slice(&2048u32.to_be_bytes());
        let mut source = package(&[
            ("parameter", 0, parameter),
            ("custom-volume", 0x3000, ubi.clone()),
            ("tail", 0x3200, ubi),
        ]);
        let mut device = MockDevice::new();
        device.storage = StorageIndex::MtdBlkSpiNand;
        let mut session = DeviceSession::new("a", device);
        let plan = session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .unwrap();
        assert_eq!(
            plan.images
                .iter()
                .find(|image| image.summary.name == "custom-volume")
                .unwrap()
                .erases,
            [EraseRange::NandBlocks {
                start: 48,
                count: 1
            }]
        );
        assert_eq!(
            plan.images
                .iter()
                .find(|image| image.summary.name == "tail")
                .unwrap()
                .erases,
            [EraseRange::NandBlocks {
                start: 50,
                count: 14
            }]
        );
        assert_eq!(session.device_mut().mutations(), 0);
    });
}

#[test]
fn partial_ubi_package_without_a_safe_end_does_not_guess_an_erase_range() {
    block_on(async {
        let mut ubi = vec![0; 512];
        ubi[..4].copy_from_slice(b"UBI#");
        ubi[16..20].copy_from_slice(&2048u32.to_be_bytes());
        let mut source = package(&[("custom-volume", 0x3000, ubi)]);
        let mut device = MockDevice::new();
        device.storage = StorageIndex::MtdBlkSpiNand;
        let mut session = DeviceSession::new("a", device);
        let plan = session
            .prepare_flash(&mut source, FlashOptions::default())
            .await
            .unwrap();
        assert!(plan.images[0].erases.is_empty());
    });
}

#[test]
fn raw_nand_loader_uses_verified_raw_copies_and_skips_bad_blocks() {
    block_on(async {
        let mut device = MockDevice::new();
        device.storage = StorageIndex::SpiNand;
        device.bad_blocks.insert(0);
        let mut session = DeviceSession::new("a", device);
        session
            .write_idblock(&IdBlock::RawNand(vec![0xaa; 128 * 512]), 256, 16384)
            .await
            .unwrap();
        let device = session.device_mut();
        assert_eq!(device.erased_blocks, [0, 1, 2, 3, 4, 5]);
        assert!(device.writes.is_empty());
        assert_eq!(device.raw_writes.len(), 5 * 8);
        assert!(device
            .raw_writes
            .iter()
            .all(|(start, len)| *start + (*len / 528) as u32 <= 0x800));
    });
}

#[test]
fn exhausted_nand_idblock_candidates_retain_the_failed_operation_and_original_error() {
    block_on(async {
        for (operation, first_failed_block, code, message, operation_name) in [
            (
                RawOperation::Erase,
                1,
                ErrorCode::Unsupported,
                "Erase command was rejected",
                "Erase",
            ),
            (
                RawOperation::Write,
                0,
                ErrorCode::DeviceDisconnected,
                "USB interface disappeared",
                "Write",
            ),
            (
                RawOperation::Read,
                0,
                ErrorCode::Transport,
                "Read status tag mismatch",
                "Read",
            ),
        ] {
            let mut device = MockDevice::new();
            device.raw_failure = Some((operation, first_failed_block, Error::new(code, message)));
            let (mut session, trace) = traced_loader_session(device);
            let error = session
                .write_idblock(&IdBlock::RawNand(vec![0xaa; 128 * 512]), 256, 16384)
                .await
                .unwrap_err();
            assert_eq!(error.code, code);
            assert!(error.message.contains(message));
            assert!(error.message.contains(operation_name));
            assert!(error.message.contains("chip 0"));
            assert!(error
                .message
                .contains(&format!("verified {first_failed_block}/")));
            let last_block = session.device_mut().erased_blocks.last().copied().unwrap();
            assert!(error
                .message
                .contains(&format!("starting at physical block {last_block}")));
            if operation != RawOperation::Erase {
                assert!(error
                    .message
                    .contains(&format!("sector 0x{:08x}", last_block * 256)));
            }
            assert_eq!(session.device_mut().resets, 0);
            assert!(session.device_mut().writes.is_empty());
            let trace = trace.lock().unwrap();
            let retries: Vec<_> = trace
                .events
                .iter()
                .filter(|event| event.stage == "idblock_retry")
                .collect();
            assert!(!retries.is_empty());
            assert!(retries.last().unwrap().message.contains(message));
            assert!(retries.last().unwrap().message.contains("IDBlock copy"));
            assert!(!trace
                .events
                .iter()
                .any(|event| event.stage == "write_idblock" && event.completed > 0));
        }
    });
}

#[test]
fn short_nand_idblock_transfers_report_direction_and_location_without_completion() {
    block_on(async {
        for read in [false, true] {
            let mut device = MockDevice::new();
            device.short_read = read;
            device.short_write = !read;
            let (mut session, trace) = traced_loader_session(device);
            let error = session
                .write_idblock(&IdBlock::RawNand(vec![0xaa; 128 * 512]), 256, 16384)
                .await
                .unwrap_err();
            assert_eq!(
                error.code,
                if read {
                    ErrorCode::VerificationFailed
                } else {
                    ErrorCode::Transport
                }
            );
            assert!(error.message.contains(if read {
                "Short IDBlock read"
            } else {
                "Short IDBlock write"
            }));
            assert!(error.message.contains("chip 0 physical block"));
            assert!(error.message.contains("sector 0x"));
            assert!(error.message.contains("8447/8448 bytes"));
            assert_eq!(session.device_mut().resets, 0);
            assert!(!trace
                .lock()
                .unwrap()
                .events
                .iter()
                .any(|event| event.stage == "write_idblock" && event.completed > 0));
        }
    });
}

struct BufferSink(Vec<u8>);
#[async_trait::async_trait]
impl ByteSink for BufferSink {
    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.0.extend_from_slice(bytes);
        Ok(())
    }
}

#[test]
fn export_short_read_fails_without_emitting_partial_data_as_complete() {
    block_on(async {
        let mut device = MockDevice::new();
        device.short_read = true;
        let mut session = DeviceSession::new("a", device);
        let mut sink = BufferSink(Vec::new());
        assert!(session.export(&mut sink, 0, Some(1)).await.is_err());
        assert!(sink.0.is_empty());
    });
}

#[test]
fn secure_mode_requires_maskrom_and_capability_before_querying_status() {
    block_on(async {
        for (maskrom, capability) in [(false, 0x80), (true, 0), (true, 0x40)] {
            let mut device = MockDevice::new();
            device.maskrom = maskrom;
            device.capabilities[0] = capability;
            let mut session = DeviceSession::new("selected-board", device);
            assert_eq!(
                session.secure_mode().await.unwrap_err().code,
                ErrorCode::Unsupported
            );
            assert_eq!(session.device_mut().secure_queries, 0);
            assert_eq!(session.device_mut().mutations(), 0);
        }
        for enabled in [false, true] {
            let mut device = MockDevice::new();
            device.maskrom = true;
            device.capabilities[0] = 0x80;
            device.secure = enabled;
            let mut session = DeviceSession::new("selected-board", device);
            assert_eq!(session.secure_mode().await.unwrap(), enabled);
            assert_eq!(session.device_mut().secure_queries, 1);
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn clear_serial_writes_only_the_vendor_item_and_rejects_short_writes() {
    block_on(async {
        for short in [false, true] {
            let mut device = MockDevice::new();
            device.short_write = short;
            device.data.fill(0xa5);
            let mut session = DeviceSession::new("selected-board", device);
            let result = session.clear_serial().await;
            if short {
                assert_eq!(result.unwrap_err().code, ErrorCode::Transport);
            } else {
                result.unwrap();
            }
            let device = session.device_mut();
            assert_eq!(device.vendor_writes.len(), 1);
            let (lba, payload) = &device.vendor_writes[0];
            assert_eq!(*lba, 0xfff0_0001);
            assert_eq!(payload.len(), 512);
            assert_eq!(&payload[..4], &[1, 0, 0, 0]);
            assert!(payload[4..].iter().all(|byte| *byte == 0));
            assert!(device.data.iter().all(|byte| *byte == 0xa5));
            assert!(device.writes.is_empty() && device.controls.is_empty());
            assert_eq!(device.data.len(), 16384 * 512);
            assert_eq!(device.resets, 0);
        }
    });
}

fn serial_log_record(payload: &[u8]) -> Vec<u8> {
    let mut record = b"DEBU".to_vec();
    record.extend_from_slice(&(8 + payload.len() as u32).to_le_bytes());
    record.extend_from_slice(payload);
    record
}

#[test]
fn serial_log_exports_only_declared_raw_payload_and_reports_progress() {
    block_on(async {
        for payload in [
            Vec::new(),
            vec![0, 0xff, b'\r', b'\n', b'A'],
            vec![0xa5; 65528],
        ] {
            let mut device = MockDevice::new();
            device.capabilities[0] = 0x20;
            device.serial_log = serial_log_record(&payload);
            let (mut session, trace) = traced_loader_session(device);
            let mut sink = BufferSink(Vec::new());
            assert_eq!(
                session.export_serial_log(&mut sink).await.unwrap(),
                payload.len() as u64
            );
            assert_eq!(sink.0, payload);
            assert_eq!(session.device_mut().log_reads, 1);
            assert_eq!(session.device_mut().mutations(), 0);
            let trace = trace.lock().unwrap();
            let finished = trace.events.last().unwrap();
            assert_eq!(finished.stage, "serial_log");
            assert_eq!(finished.completed, payload.len() as u64);
            assert_eq!(finished.total, Some(payload.len() as u64));
        }
    });
}

#[test]
fn malformed_serial_log_headers_never_write_to_the_sink() {
    block_on(async {
        for (signature, length) in [
            (*b"FAIL", 8),
            (*b"DEBU", 0),
            (*b"DEBU", 7),
            (*b"DEBU", 65537),
            (*b"DEBU", u32::MAX),
        ] {
            let mut device = MockDevice::new();
            device.capabilities[0] = 0x20;
            device.serial_log = signature.to_vec();
            device.serial_log.extend_from_slice(&length.to_le_bytes());
            let mut session = DeviceSession::new("selected-board", device);
            let mut sink = BufferSink(Vec::new());
            assert_eq!(
                session.export_serial_log(&mut sink).await.unwrap_err().code,
                ErrorCode::InvalidInput
            );
            assert!(sink.0.is_empty());
            assert_eq!(session.device_mut().log_reads, 1);
            assert_eq!(session.device_mut().mutations(), 0);
        }
    });
}

#[test]
fn serial_log_and_usb3_require_their_specific_capability_bits() {
    block_on(async {
        let mut device = MockDevice::new();
        device.capabilities = [0x40, 0x02, 0, 0, 0, 0, 0, 0];
        let mut session = DeviceSession::new("selected-board", device);
        let mut sink = BufferSink(Vec::new());
        assert_eq!(
            session.export_serial_log(&mut sink).await.unwrap_err().code,
            ErrorCode::Unsupported
        );
        assert_eq!(
            session.switch_usb3(*b"0123ABCD").await.unwrap_err().code,
            ErrorCode::Unsupported
        );
        assert_eq!(session.device_mut().log_reads, 0);
        assert_eq!(session.device_mut().mutations(), 0);
        assert!(sink.0.is_empty());
    });
}

#[test]
fn usb3_rejects_bad_markers_and_exposes_browser_reconnection_state() {
    block_on(async {
        let mut device = MockDevice::new();
        device.capabilities[1] = 0x10;
        device.usb3_connected = false;
        let mut session = DeviceSession::new("selected-board", device);
        assert_eq!(
            session.switch_usb3(*b"NOT-HEX!").await.unwrap_err().code,
            ErrorCode::InvalidInput
        );
        assert!(session.device_mut().usb3_tags.is_empty());
        let result = session.switch_usb3(*b"0123ABCD").await.unwrap();
        assert!(result.usb3_requested);
        assert!(result.reconnect_required);
        assert_eq!(result.usb3_ready, None);
        assert_eq!(result.reconnect_tag.as_deref(), Some("0123ABCD"));
        assert_eq!(session.device_mut().usb3_tags, [*b"0123ABCD"]);
        assert_eq!(session.device_mut().resets, 0);
        session.device_mut().usb3_speed = Some(true);
        session.device_mut().capabilities.fill(0);
        let already = session.switch_usb3(*b"DEADBEEF").await.unwrap();
        assert!(!already.usb3_requested && !already.reconnect_required);
        assert_eq!(already.usb3_ready, Some(true));
        assert_eq!(session.device_mut().usb3_tags.len(), 1);
    });
}

#[test]
fn new_device_operations_stop_before_usb_when_cancelled() {
    block_on(async {
        let cancellation = CancellationToken::default();
        cancellation.cancel();
        let mut device = MockDevice::new();
        device.maskrom = true;
        device.capabilities = [0xa0, 0x10, 0, 0, 0, 0, 0, 0];
        let mut session =
            DeviceSession::new("selected-board", device).with_cancellation(cancellation);
        let mut sink = BufferSink(Vec::new());
        assert_eq!(
            session.secure_mode().await.unwrap_err().code,
            ErrorCode::Cancelled
        );
        assert_eq!(
            session.clear_serial().await.unwrap_err().code,
            ErrorCode::Cancelled
        );
        assert_eq!(
            session.export_serial_log(&mut sink).await.unwrap_err().code,
            ErrorCode::Cancelled
        );
        assert_eq!(
            session.switch_usb3(*b"0123ABCD").await.unwrap_err().code,
            ErrorCode::Cancelled
        );
        assert_eq!(session.device_mut().secure_queries, 0);
        assert_eq!(session.device_mut().log_reads, 0);
        assert_eq!(session.device_mut().mutations(), 0);
        assert!(sink.0.is_empty());
    });
}

#[test]
fn cancellation_after_capability_or_log_read_prevents_followup_io() {
    block_on(async {
        for operation in 0..3 {
            let cancellation = CancellationToken::default();
            let mut device = MockDevice::new();
            device.maskrom = true;
            device.capabilities = [0xa0, 0x10, 0, 0, 0, 0, 0, 0];
            device.cancel_on_capability = Some(cancellation.clone());
            let mut session =
                DeviceSession::new("selected-board", device).with_cancellation(cancellation);
            let mut sink = BufferSink(Vec::new());
            let code = match operation {
                0 => session.secure_mode().await.unwrap_err().code,
                1 => session.export_serial_log(&mut sink).await.unwrap_err().code,
                2 => session.switch_usb3(*b"0123ABCD").await.unwrap_err().code,
                _ => unreachable!(),
            };
            assert_eq!(code, ErrorCode::Cancelled);
            assert_eq!(session.device_mut().secure_queries, 0);
            assert_eq!(session.device_mut().log_reads, 0);
            assert_eq!(session.device_mut().mutations(), 0);
        }
        let cancellation = CancellationToken::default();
        let mut device = MockDevice::new();
        device.capabilities[0] = 0x20;
        device.serial_log = serial_log_record(b"not exported after cancellation");
        device.cancel_on_log = Some(cancellation.clone());
        let mut session =
            DeviceSession::new("selected-board", device).with_cancellation(cancellation);
        let mut sink = BufferSink(Vec::new());
        assert_eq!(
            session.export_serial_log(&mut sink).await.unwrap_err().code,
            ErrorCode::Cancelled
        );
        assert!(sink.0.is_empty());
    });
}

#[test]
fn cancellation_during_secure_mode_read_does_not_emit_success() {
    block_on(async {
        let cancellation = CancellationToken::default();
        let mut device = MockDevice::new();
        device.maskrom = true;
        device.capabilities[0] = 0x80;
        device.cancel_on_secure = Some(cancellation.clone());
        let (session, trace) = traced_loader_session(device);
        let mut session = session.with_cancellation(cancellation);
        assert_eq!(
            session.secure_mode().await.unwrap_err().code,
            ErrorCode::Cancelled
        );
        assert_eq!(session.device_mut().secure_queries, 1);
        assert_eq!(session.device_mut().mutations(), 0);
        assert!(!trace
            .lock()
            .unwrap()
            .events
            .iter()
            .any(|event| event.stage == "secure_mode" && event.completed > 0));
    });
}

#[test]
fn cancellation_during_atomic_serial_clear_does_not_emit_success_or_retry_write() {
    block_on(async {
        let cancellation = CancellationToken::default();
        let mut device = MockDevice::new();
        device.cancel_on_write = Some(cancellation.clone());
        let (session, trace) = traced_loader_session(device);
        let mut session = session.with_cancellation(cancellation);
        assert_eq!(
            session.clear_serial().await.unwrap_err().code,
            ErrorCode::Cancelled
        );
        assert_eq!(session.device_mut().vendor_writes.len(), 1);
        assert_eq!(session.device_mut().resets, 0);
        assert!(!trace
            .lock()
            .unwrap()
            .events
            .iter()
            .any(|event| event.stage == "clear_serial" && event.completed > 0));
    });
}

#[test]
fn cancellation_from_initial_progress_stops_maintenance_before_its_command() {
    block_on(async {
        for operation in 0..3 {
            let cancellation = CancellationToken::default();
            let progress_cancellation = cancellation.clone();
            let mut device = MockDevice::new();
            device.capabilities = [0x20, 0x10, 0, 0, 0, 0, 0, 0];
            let mut session = DeviceSession::new("selected-board", device)
                .with_cancellation(cancellation)
                .with_events(move |_: OperationEvent| progress_cancellation.cancel());
            let error = match operation {
                0 => session.clear_serial().await.unwrap_err(),
                1 => session
                    .export_serial_log(&mut BufferSink(Vec::new()))
                    .await
                    .unwrap_err(),
                _ => session.switch_usb3(*b"0123ABCD").await.unwrap_err(),
            };
            assert_eq!(error.code, ErrorCode::Cancelled);
            assert_eq!(session.device_mut().mutations(), 0);
            assert_eq!(session.device_mut().log_reads, 0);
        }
    });
}

#[test]
fn cancellation_during_log_file_write_never_reports_export_completion() {
    struct CancellingSink(CancellationToken);
    #[async_trait::async_trait]
    impl ByteSink for CancellingSink {
        async fn write(&mut self, _: &[u8]) -> Result<()> {
            self.0.cancel();
            Ok(())
        }
    }
    block_on(async {
        let cancellation = CancellationToken::default();
        let mut device = MockDevice::new();
        device.capabilities[0] = 0x20;
        device.serial_log = serial_log_record(b"log bytes");
        let (session, trace) = traced_loader_session(device);
        let mut session = session.with_cancellation(cancellation.clone());
        assert_eq!(
            session
                .export_serial_log(&mut CancellingSink(cancellation))
                .await
                .unwrap_err()
                .code,
            ErrorCode::Cancelled,
        );
        assert!(!trace
            .lock()
            .unwrap()
            .events
            .iter()
            .any(|event| event.stage == "serial_log" && event.total.is_some()));
    });
}
