use crate::{
    idblock::DirectIdBlock,
    media::{image_erases, image_target, partition_limit, EraseRange},
    *,
};
use rkdevtool_formats::{
    self as formats, read_exact_at, read_region, GptTables, SparseChunkKind, SparseHeader,
};
use rkdevtool_rockfile::boot::{RkBootEntry, RkBootHeader, RkBootHeaderEntry};
use sha2::{Digest, Sha256};
use std::time::Duration;

const SECTOR: usize = 512;
const CHUNK: usize = 128 * SECTOR;
const HASH_CHUNK: usize = 1024 * 1024;
const METADATA_LIMIT: usize = 4 * 1024 * 1024;
const LOADER_LIMIT: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
struct SparseExtent {
    kind: SparseChunkKind,
    source: u64,
    output: u64,
    length: u64,
    fill: [u8; 4],
}
#[derive(Debug, Clone)]
struct ImagePlan {
    summary: PlannedImage,
    extents: Option<Vec<SparseExtent>>,
    erases: Vec<EraseRange>,
}

impl ImagePlan {
    async fn prepare_erases(
        &mut self,
        source: &mut dyn ByteSource,
        storage: StorageIndex,
        geometry: FlashGeometry,
    ) -> Result<()> {
        self.erases = image_erases(
            source,
            &self.summary,
            storage,
            geometry.erase_block,
            geometry.page,
        )
        .await?;
        self.summary.erase_ranges = self
            .erases
            .iter()
            .map(|range| {
                let (start, count, unit) = match *range {
                    EraseRange::NandBlocks { start, count } => {
                        (start, count, u64::from(geometry.erase_block))
                    }
                    EraseRange::Lba { start, count, .. } => (start, count, 1),
                };
                SectorRange {
                    start_sector: u64::from(start) * unit,
                    sector_count: u64::from(count) * unit,
                }
            })
            .collect();
        Ok(())
    }
}

#[derive(Clone, Debug)]
enum IdBlock {
    Direct(DirectIdBlock),
    RawNand(Vec<u8>),
}

/// RockUSB FlashInfo distinguishes NAND page geometry (byte 6) from
/// logical blocks (byte 9, encoded as 200 + number of 512-byte sectors).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FlashGeometry {
    sectors: u32,
    erase_block: u32,
    page: u8,
    logical_block: u32,
}

impl From<FlashInfo> for FlashGeometry {
    fn from(info: FlashInfo) -> Self {
        Self {
            sectors: info.sectors(),
            erase_block: u32::from(info.block_size_sectors()),
            page: info.inner()[6],
            logical_block: u32::from(info.inner()[9].saturating_sub(200).max(1)),
        }
    }
}

#[derive(Debug, Clone)]
struct ParameterPlan {
    partitions: Vec<Partition>,
    /// Shared by all legacy slots. GPT uses the standard primary/backup writer.
    legacy_record: Option<Vec<u8>>,
}

/// Only a completed preflight can construct this type. It binds source, target, and geometry.
#[derive(Debug, Clone)]
pub struct ValidatedFlashPlan {
    summary: FlashPlanSummary,
    source_target: Option<String>,
    images: Vec<ImagePlan>,
    gpt: Option<GptTables>,
    idblock: Option<IdBlock>,
    chip_code: Option<u32>,
    capabilities: Option<Capability>,
    storage: StorageIndex,
    geometry: FlashGeometry,
    /// Only standalone parameter plans can provide a layout to later batch rows.
    table: Option<ParameterPlan>,
    expected_partition: Option<String>,
}
impl ValidatedFlashPlan {
    pub fn summary(&self) -> &FlashPlanSummary {
        &self.summary
    }
    pub fn is_parameter(&self) -> bool {
        self.table.is_some()
    }
}

/// One owned connection; operations require an exclusive mutable borrow.
pub struct DeviceSession<D: DeviceIo> {
    device_id: String,
    device: D,
    events: Box<dyn EventSink>,
    cancellation: CancellationToken,
    next_guid: fn() -> std::result::Result<[u8; 16], String>,
    sequence: u64,
}

impl<D: DeviceIo> DeviceSession<D> {
    pub fn new(device_id: impl Into<String>, device: D) -> Self {
        Self {
            device_id: device_id.into(),
            device,
            events: Box::new(|_| {}),
            cancellation: CancellationToken::default(),
            next_guid: formats::default_gpt_guid,
            sequence: 0,
        }
    }
    pub fn with_gpt_guid_provider(
        mut self,
        provider: fn() -> std::result::Result<[u8; 16], String>,
    ) -> Self {
        self.next_guid = provider;
        self
    }
    pub fn with_events(mut self, events: impl EventSink + 'static) -> Self {
        self.events = Box::new(events);
        self
    }
    pub fn with_cancellation(mut self, token: CancellationToken) -> Self {
        self.cancellation = token;
        self
    }
    pub fn device_mut(&mut self) -> &mut D {
        &mut self.device
    }
    pub fn device_id(&self) -> &str {
        &self.device_id
    }
    fn check_cancelled(&self) -> Result<()> {
        if self.cancellation.is_cancelled() {
            return Err(Error::new(
                ErrorCode::Cancelled,
                "Operation cancelled at a block boundary",
            ));
        }
        Ok(())
    }
    fn event(
        &mut self,
        stage: &str,
        target: Option<&str>,
        completed: u64,
        total: Option<u64>,
        message: impl Into<String>,
    ) {
        self.sequence += 1;
        self.events.emit(OperationEvent {
            sequence: self.sequence,
            stage: stage.into(),
            target: target.map(str::to_string),
            completed,
            total,
            message: message.into(),
            error: None,
        });
    }

    pub async fn device_info(&mut self) -> Result<DeviceInfo> {
        let chip = self.device.chip_info().await?;
        let flash = self.device.flash_info().await?;
        let id = self.device.flash_id().await?;
        let capability = self.device.capability().await?;
        let storage = self.device.storage().await?;
        Ok(DeviceInfo {
            device_id: self.device_id.clone(),
            chip: chip.inner().to_vec(),
            flash_id: id.to_str().trim().into(),
            sectors: u64::from(flash.sectors()),
            block_size_sectors: u32::from(flash.block_size_sectors()),
            storage: storage_name(storage).into(),
            capability: capability.inner().to_vec(),
        })
    }

    pub async fn switch_storage(&mut self, storage: StorageIndex) -> Result<()> {
        self.device.switch_storage(storage).await?;
        if self.device.storage().await? != storage {
            return Err(Error::transport("Device did not apply storage selection"));
        }
        Ok(())
    }

    pub async fn secure_mode(&mut self) -> Result<bool> {
        self.check_cancelled()?;
        if !self.device.is_maskrom().await? {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "Secure mode can only be queried in Maskrom mode",
            ));
        }
        if !self.device.capability().await?.read_secure_mode() {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "This device does not support querying secure mode",
            ));
        }
        self.check_cancelled()?;
        let secure = self.device.read_secure_mode().await?;
        self.check_cancelled()?;
        self.event(
            "secure_mode",
            None,
            1,
            Some(1),
            format!("Secure mode: {secure}"),
        );
        Ok(secure)
    }

    pub async fn clear_serial(&mut self) -> Result<()> {
        self.check_cancelled()?;
        // Official SN command uses a vendor item at a pseudo-LBA, outside the
        // flash geometry. Item 1, zero serial length, all other bytes reserved.
        let mut payload = [0; SECTOR];
        payload[..2].copy_from_slice(&1u16.to_le_bytes());
        self.event(
            "clear_serial",
            None,
            0,
            Some(SECTOR as u64),
            "Clearing device serial number",
        );
        self.check_cancelled()?;
        let written = self.device.write_lba(0xfff0_0001, &payload).await?;
        if written != SECTOR as u32 {
            return Err(Error::transport("Incomplete serial number write"));
        }
        self.check_cancelled()?;
        self.event(
            "clear_serial",
            None,
            SECTOR as u64,
            Some(SECTOR as u64),
            "Device serial number cleared",
        );
        Ok(())
    }

    pub async fn export_serial_log(&mut self, sink: &mut impl ByteSink) -> Result<u64> {
        self.check_cancelled()?;
        if !self.device.capability().await?.read_com_log() {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "This device does not support reading the serial log",
            ));
        }
        self.check_cancelled()?;
        self.event("serial_log", None, 0, None, "Reading device serial log");
        self.check_cancelled()?;
        let mut data = vec![0; 65536];
        self.device.read_com_log(&mut data).await?;
        if &data[..4] != b"DEBU" {
            return Err(Error::invalid("Invalid serial log signature"));
        }
        let length = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
        if !(8..=data.len()).contains(&length) {
            return Err(Error::invalid(
                "Serial log length is outside the received buffer",
            ));
        }
        self.check_cancelled()?;
        let bytes = (length - 8) as u64;
        sink.write(&data[8..length]).await?;
        self.check_cancelled()?;
        self.event(
            "serial_log",
            None,
            bytes,
            Some(bytes),
            "Serial log exported",
        );
        Ok(bytes)
    }

    pub async fn switch_usb3(&mut self, tag: [u8; 8]) -> Result<Usb3SwitchResult> {
        self.check_cancelled()?;
        if !tag.iter().all(u8::is_ascii_hexdigit) {
            return Err(Error::invalid(
                "USB3 reconnect marker must contain eight ASCII hexadecimal characters",
            ));
        }
        if self.device.usb3_ready() == Some(true) {
            return Ok(Usb3SwitchResult {
                usb3_requested: false,
                usb3_ready: Some(true),
                reconnect_required: false,
                reconnect_tag: None,
            });
        }
        if !self.device.capability().await?.switch_usb3() {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "This device does not support switching to USB3",
            ));
        }
        self.check_cancelled()?;
        self.event(
            "switch_usb3",
            None,
            0,
            None,
            "Requesting USB3 and waiting for the selected device",
        );
        self.check_cancelled()?;
        let connected = self.device.switch_usb3(tag).await?;
        self.check_cancelled()?;
        let ready = self.device.usb3_ready();
        let message = if ready == Some(true) {
            "Selected device is connected at SuperSpeed"
        } else if connected {
            "Selected device reconnected; the browser cannot report negotiated USB speed"
        } else {
            "USB3 requested; reconnect and authorize the selected device"
        };
        self.event(
            "switch_usb3",
            None,
            u64::from(connected),
            connected.then_some(1),
            message,
        );
        Ok(Usb3SwitchResult {
            usb3_requested: true,
            usb3_ready: ready,
            reconnect_required: !connected,
            reconnect_tag: Some(String::from_utf8(tag.to_vec()).expect("validated ASCII marker")),
        })
    }

    pub async fn partitions(&mut self) -> Result<Vec<Partition>> {
        let geometry = self.device.flash_info().await.ok().map(FlashGeometry::from);
        self.read_partitions(geometry).await
    }

    /// A mutation must have a known capacity and a unique partition. Never
    /// treat an unspecified length as permission to erase later partitions.
    pub async fn partition_range(&mut self, name: &str) -> Result<SectorRange> {
        let info = self.device.flash_info().await?;
        let parts = self.read_partitions(Some(info.into())).await?;
        let (start_sector, sector_count) =
            named_partition(&parts, name, u64::from(info.sectors()))?;
        Ok(SectorRange {
            start_sector,
            sector_count,
        })
    }

    async fn read_partitions(&mut self, geometry: Option<FlashGeometry>) -> Result<Vec<Partition>> {
        let factor = geometry.map_or(1, |info| info.logical_block);
        if !matches!(factor, 1 | 2 | 4 | 8) {
            return Err(Error::invalid("Unsupported GPT logical block size"));
        }
        let capacity = u64::from(geometry.map_or(u32::MAX, |info| info.sectors));
        let sector = |block: u64| {
            block
                .checked_mul(u64::from(factor))
                .filter(|s| *s <= capacity)
                .ok_or_else(|| Error::invalid("GPT LBA exceeds flash capacity"))
        };
        // A failed read is not evidence that GPT is absent. In particular a
        // reused disk may still have a valid but obsolete PARM at LBA 0x2000.
        if capacity < 2 * u64::from(factor) {
            return Err(Error::invalid(
                "Storage is too small to probe its partition table",
            ));
        }
        let mut header = self.read_sectors(factor, factor).await?;
        if header.starts_with(b"EFI PART") {
            let size = u32::from_le_bytes(header[12..16].try_into().unwrap());
            let start = u64::from_le_bytes(header[72..80].try_into().unwrap());
            let count = u32::from_le_bytes(header[80..84].try_into().unwrap());
            let stride = u32::from_le_bytes(header[84..88].try_into().unwrap());
            if !(92..=512 * factor).contains(&size)
                || count == 0
                || count > 4096
                || !(128..=4096).contains(&stride)
            {
                return Err(Error::invalid("Unsupported GPT entry layout"));
            }
            let crc = u32::from_le_bytes(header[16..20].try_into().unwrap());
            header[16..20].fill(0);
            if formats::crc32(&header[..size as usize]) != crc {
                return Err(Error::invalid("GPT header CRC mismatch"));
            }
            let length = u64::from(count) * u64::from(stride);
            if length > 16 * 1024 * 1024 {
                return Err(Error::invalid("GPT entries exceed metadata limit"));
            }
            let start_sector = sector(start)?;
            let blocks = length.div_ceil(512 * u64::from(factor));
            let length_sectors = blocks * u64::from(factor);
            let current = u64::from_le_bytes(header[24..32].try_into().unwrap());
            let backup = u64::from_le_bytes(header[32..40].try_into().unwrap());
            let first_usable = u64::from_le_bytes(header[40..48].try_into().unwrap());
            let last_usable = u64::from_le_bytes(header[48..56].try_into().unwrap());
            if current != 1
                || start < 2
                || start + blocks > first_usable
                || first_usable > last_usable
                || last_usable >= backup.saturating_sub(blocks)
                || backup >= capacity / u64::from(factor)
            {
                return Err(Error::invalid(
                    "GPT metadata or usable range is outside flash",
                ));
            }
            let entries = self
                .read_sectors(start_sector as u32, length_sectors as u32)
                .await?;
            if formats::crc32(&entries[..length as usize])
                != u32::from_le_bytes(header[88..92].try_into().unwrap())
            {
                return Err(Error::invalid("GPT partition array CRC mismatch"));
            }
            let mut partitions = Vec::new();
            for entry in entries.chunks_exact(stride as usize).take(count as usize) {
                if entry[..16].iter().all(|byte| *byte == 0) {
                    continue;
                }
                let first = u64::from_le_bytes(entry[32..40].try_into().unwrap());
                let last = u64::from_le_bytes(entry[40..48].try_into().unwrap());
                if last < first || first < first_usable || last > last_usable {
                    return Err(Error::invalid("GPT partition is outside the usable range"));
                }
                let name: Vec<u16> = entry[56..128]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|word| u16::from_le_bytes(*word))
                    .take_while(|word| *word != 0)
                    .collect();
                let start_sector = sector(first)?;
                let end = sector(
                    last.checked_add(1)
                        .ok_or_else(|| Error::invalid("GPT partition end overflows"))?,
                )?;
                partitions.push(Partition {
                    name: String::from_utf16_lossy(&name),
                    start_sector,
                    sector_count: Some(end - start_sector),
                });
            }
            media::validate_partition_ranges(
                partitions.iter().map(|p| (p.start_sector, p.sector_count)),
                capacity,
            )?;
            return Ok(partitions);
        }
        // Some boards store a CRC-protected U-Boot environment at LBA 0
        // instead of GPT/PARM. Probe bounded, complete environment images.
        let data = self.read_sectors(0, capacity.min(512) as u32).await?;
        if data[510..512] == [0x55, 0xaa]
            && data[446..510]
                .as_chunks::<16>()
                .0
                .iter()
                .any(|entry| entry[4] == 0xee)
        {
            return Err(Error::invalid(
                "Protective MBR found but the GPT header is missing or damaged",
            ));
        }
        for length in [4, 8, 16, 32, 64, 128, 256].map(|kib| kib * 1024) {
            if length > data.len() {
                break;
            }
            if let Some(partitions) = formats::parse_uboot_env_partitions(&data[..length])? {
                let sectors = match geometry {
                    Some(info) => u64::from(info.sectors),
                    None => u64::from(self.device.flash_info().await?.sectors()),
                };
                for partition in &partitions {
                    let end = partition
                        .sector_count
                        .and_then(|count| partition.start_sector.checked_add(count))
                        .unwrap_or(sectors);
                    if partition.start_sector >= sectors || end > sectors {
                        return Err(Error::invalid(format!(
                            "U-Boot env partition {} is outside flash",
                            partition.name
                        )));
                    }
                }
                return Ok(partitions
                    .into_iter()
                    .map(|part| Partition {
                        name: part.name,
                        start_sector: part.start_sector,
                        sector_count: part.sector_count,
                    })
                    .collect());
            }
        }
        if data.starts_with(b"PARM") && !self.device.capability().await?.first_4m_access() {
            if let Some(parts) = read_parameter(&data, 0, capacity)? {
                return Ok(parts);
            }
        }
        if capacity > u64::from(LEGACY_BASE) {
            let count = (capacity - u64::from(LEGACY_BASE)).min(512) as u32;
            let data = self.read_sectors(LEGACY_BASE, count).await?;
            if data.starts_with(b"PARM") {
                let base = legacy_base(self.device.capability().await?);
                if let Some(parts) = read_parameter(&data, base, capacity)? {
                    return Ok(parts);
                }
            }
        }
        // Unmarked legacy text may overlap env data. Only try it after a
        // complete, checksum-validated environment has had priority, and
        // require a CMDLINE record so damaged env data cannot bypass its CRC.
        if let Some(data) = data.get(0x20 * SECTOR..(0xa0 * SECTOR).min(data.len())) {
            let is_parameter = String::from_utf8_lossy(data)
                .split(['\0', '\n', '\r'])
                .filter_map(|line| line.split_once(':'))
                .any(|(key, _)| key.trim() == "CMDLINE");
            if is_parameter {
                if let Some(parts) = read_parameter(data, 0, capacity)? {
                    return Ok(parts);
                }
            }
        }
        Err(Error::invalid(
            "No GPT, Rockchip parameter or U-Boot env partition table found",
        ))
    }

    async fn read_sectors(&mut self, start: u32, count: u32) -> Result<Vec<u8>> {
        let mut bytes = vec![0; count as usize * SECTOR];
        for (index, chunk) in bytes.chunks_mut(CHUNK).enumerate() {
            let sector = start
                .checked_add((index * 128) as u32)
                .ok_or_else(|| Error::invalid("LBA range overflows"))?;
            let actual = self.device.read_lba(sector, chunk).await?;
            if actual as usize != chunk.len() {
                return Err(Error::transport("Short LBA read"));
            }
        }
        Ok(bytes)
    }

    /// RAM-only Loader download. Reconnection must resolve the original physical target.
    pub async fn download_loader(&mut self, source: &mut dyn ByteSource) -> Result<()> {
        self.check_cancelled()?;
        let bytes = read_region(source, 0, source.len(), LOADER_LIMIT).await?;
        let header = checked_ram_loader(&bytes)?;
        for (table, area) in [(header.entry_471, 0x471), (header.entry_472, 0x472)] {
            self.download_boot_entries(&bytes, table, area).await?;
        }
        self.event(
            "loader_transferred",
            None,
            1,
            Some(1),
            "RAM Loader transfer completed; waiting for USB connection",
        );
        self.event(
            "waiting_for_loader",
            None,
            0,
            None,
            "Waiting for the selected Loader",
        );
        self.device.sleep(Duration::from_secs(1)).await?;
        self.device.reconnect().await?;
        let mut last = None;
        for attempt in 0..120 {
            self.check_cancelled()?;
            match self.device.flash_info().await {
                Ok(info) if info.sectors() > 0 => {
                    self.event("loader_ready", None, 1, Some(1), "RAM Loader is ready");
                    return Ok(());
                }
                Ok(_) => last = Some(Error::transport("Loader reports empty flash")),
                Err(error) => last = Some(error),
            }
            self.event(
                "waiting_for_loader",
                None,
                attempt,
                None,
                "Waiting for the selected Loader",
            );
            self.device.sleep(Duration::from_millis(250)).await?;
            self.device.reconnect().await?;
        }
        Err(last.unwrap_or_else(|| Error::transport("Loader did not become ready")))
    }

    async fn download_boot_entries(
        &mut self,
        bytes: &[u8],
        table: RkBootHeaderEntry,
        area: u16,
    ) -> Result<()> {
        if table.count > 0 && table.size < 57 {
            return Err(Error::invalid("Loader entry size is invalid"));
        }
        for index in 0..table.count {
            self.check_cancelled()?;
            let offset = u64::from(table.offset) + u64::from(table.size) * u64::from(index);
            let offset = usize::try_from(offset)
                .map_err(|_| Error::invalid("Loader table offset exceeds address space"))?;
            let raw = bytes
                .get(offset..offset + 57)
                .ok_or_else(|| Error::invalid("Loader entry table is truncated"))?;
            let entry = RkBootEntry::from_bytes(raw.try_into().unwrap());
            let start = entry.data_offset as usize;
            let end = start
                .checked_add(entry.data_size as usize)
                .ok_or_else(|| Error::invalid("Loader data range overflows"))?;
            let data = bytes
                .get(start..end)
                .ok_or_else(|| Error::invalid("Loader entry data is truncated"))?;
            let name = String::from_utf16_lossy(&entry.name)
                .trim_end_matches('\0')
                .to_owned();
            let name = if name.trim().is_empty() {
                format!("RAM 0x{area:03x} #{}", index + 1)
            } else {
                name
            };
            let total = data.len() as u64;
            self.event(
                "download_loader",
                Some(&name),
                0,
                Some(total),
                format!("Downloading {name}"),
            );
            self.device
                .write_maskrom_area(area, data)
                .await
                .map_err(|error| {
                    Error::new(
                        error.code,
                        format!(
                            "RAM Loader entry {name} (area 0x{area:03x}, index {index}, {} bytes) failed: {}",
                            data.len(), error.message
                        ),
                    )
                })?;
            if entry.data_delay > 0 {
                self.device
                    .sleep(Duration::from_millis(u64::from(entry.data_delay)))
                    .await?;
            }
            self.event(
                "download_loader",
                Some(&name),
                total,
                Some(total),
                format!("{name} downloaded"),
            );
        }
        Ok(())
    }

    /// Check a firmware's wire ID before leaving a working Loader or writing flash.
    pub async fn check_chip(&mut self, expected: Option<u32>) -> Result<()> {
        let Some(expected) = expected else {
            return Ok(());
        };
        let chip = self.device.chip_info().await?;
        let actual = u32::from_le_bytes(
            *chip
                .inner()
                .first_chunk()
                .ok_or_else(|| Error::invalid("Short device chip information"))?,
        );
        if !formats::container::chip_codes_match(expected, actual) {
            return Err(Error::invalid(format!(
                "Chip mismatch: firmware {expected:#010x}, device {actual:#010x}"
            )));
        }
        Ok(())
    }

    pub async fn prepare_flash(
        &mut self,
        source: &mut dyn ByteSource,
        options: FlashOptions,
    ) -> Result<ValidatedFlashPlan> {
        self.check_cancelled()?;
        self.event(
            "prepare",
            None,
            0,
            None,
            "Validating firmware images and flash ranges",
        );
        let info = self.device.flash_info().await.map_err(|error| {
            Error::new(
                ErrorCode::NeedsLoader,
                format!("A running Loader is required for full preflight: {error}"),
            )
        })?;
        if info.sectors() == 0 {
            return Err(Error::invalid("Flash reports zero sectors"));
        }
        let storage = self.device.storage().await?;
        let mut index =
            formats::inspect_for_storage(source, Some(firmware_storage_mask(storage))).await?;
        let raw_nand = is_raw_nand(storage);
        self.check_chip(index.chip_code).await?;
        let mut gpt = None;
        let mut partitions = Vec::new();
        let parameter = media::parameter_entry(&index.entries)?;
        let env = index
            .entries
            .iter()
            .find(|e| e.name == "env" && e.flash_offset_sectors == Some(0));
        let env_layout = env.is_some();
        let capabilities = if parameter.is_some() || env_layout || index.loader.is_some() {
            Some(self.device.capability().await?)
        } else {
            None
        };
        let direct = capabilities.is_some_and(|c| c.direct_lba());
        if let Some(entry) = env {
            if parameter.is_some() || !direct {
                return Err(Error::invalid(
                    "An env layout at LBA 0 requires Direct LBA and no parameter table",
                ));
            }
            let bytes = read_region(
                source,
                entry.source_offset,
                entry.source_length,
                METADATA_LIMIT,
            )
            .await?;
            partitions = formats::parse_uboot_env_partitions(&bytes)?.ok_or_else(|| {
                Error::invalid("Invalid U-Boot env checksum or missing partition table at LBA 0")
            })?;
        } else if let Some(entry) = parameter {
            let bytes = read_region(
                source,
                entry.source_offset,
                entry.source_length,
                METADATA_LIMIT,
            )
            .await?;
            let layout = formats::parse_parameter_layout(&bytes)?
                .ok_or_else(|| Error::invalid("Rockchip parameter contains no partition layout"))?;
            partitions = layout.partitions;
            if layout.gpt {
                if !direct {
                    return Err(Error::invalid(
                        "GPT requires a Loader with Direct LBA support",
                    ));
                }
                gpt = Some(formats::build_gpt_with_guids(
                    &partitions,
                    info.sectors(),
                    FlashGeometry::from(info).logical_block,
                    self.next_guid,
                )?);
            }
            // Only legacy parameter packages contain addresses relative to the
            // end of the Loader area. Translate both tables exactly once.
            if gpt.is_none() {
                let base = capabilities.map_or(0, legacy_base);
                for start in index
                    .entries
                    .iter_mut()
                    .filter_map(|e| e.flash_offset_sectors.as_mut())
                    .chain(partitions.iter_mut().map(|p| &mut p.start_sector))
                {
                    *start = start
                        .checked_add(base)
                        .ok_or_else(|| Error::invalid("Legacy partition offset overflows"))?;
                }
            }
        }
        if gpt.is_none() {
            media::validate_partition_ranges(
                partitions.iter().map(|p| (p.start_sector, p.sector_count)),
                u64::from(info.sectors()),
            )?;
        }
        let mut images = Vec::new();
        let mut warnings = Vec::new();
        if index.info.format == "SSFW" {
            let message = format!(
                "SSFW: only the selected {} firmware will be written; other media will not be changed",
                storage_name(storage)
            );
            self.event("prepare", None, 0, None, &message);
            warnings.push(message);
        }
        let mut packaged_idblock = false;
        for entry in index
            .entries
            .iter()
            .filter(|entry| entry.flash_offset_sectors.is_some())
        {
            if media::is_parameter(entry) {
                if gpt.is_some() {
                    continue;
                }
                let first = entry
                    .flash_offset_sectors
                    .ok_or_else(|| Error::invalid("Missing parameter address"))?;
                let slots = media::parameter_slots(
                    entry.source_length,
                    entry.flash_size_sectors,
                    first,
                    &partitions,
                    u64::from(info.sectors()),
                )?;
                for start in slots {
                    let image = self
                        .prepare_image_region(
                            source,
                            entry.source_offset,
                            entry.source_length,
                            entry.name.clone(),
                            start,
                            None,
                            info.sectors(),
                        )
                        .await?;
                    if image.summary.sparse {
                        return Err(Error::invalid("Parameter cannot be a sparse image"));
                    }
                    images.push(image);
                }
                continue;
            }
            let end = gpt.as_ref().map_or(info.sectors(), |g| g.grow_end_sector);
            let target = image_target(
                entry,
                &partitions,
                gpt.is_some() || env_layout,
                u64::from(end),
            )?
            .ok_or_else(|| Error::invalid("Missing partition address"))?;
            let start = target.start;
            let mut image = self
                .prepare_image_region(
                    source,
                    entry.source_offset,
                    entry.source_length,
                    entry.name.clone(),
                    start,
                    Some(target.max_sectors),
                    info.sectors(),
                )
                .await?;
            if !target.has_partition {
                image.summary.partition_sectors = None;
            }
            images.push(image);
            // An env@0 package supplies its own boot layout even on NAND.
            // Other raw NAND layouts still require physical IDBlock copies.
            if media::is_idblock(entry) && (env_layout || (!raw_nand && start == 0x40)) {
                packaged_idblock = true;
            }
        }
        if images.is_empty() {
            return Err(Error::invalid("Firmware has no writable partition images"));
        }
        reject_overlaps(&images)?;
        let idblock = if env_layout || packaged_idblock {
            self.event(
                "prepare",
                None,
                0,
                None,
                if env_layout {
                    "Using U-Boot env layout; skipping automatic IDBlock generation"
                } else {
                    "Using packaged IDBlock at LBA 0x40"
                },
            );
            None
        } else if let Some(loader) = index.loader {
            let entry = &index.entries[loader];
            let bytes = read_region(
                source,
                entry.source_offset,
                entry.source_length,
                LOADER_LIMIT,
            )
            .await?;
            let capability =
                capabilities.ok_or_else(|| Error::invalid("Missing Loader capabilities"))?;
            let data = formats::boot::build_loader_idblock(&bytes, capability.new_idb())?.0;
            Some(if raw_nand {
                IdBlock::RawNand(data)
            } else {
                IdBlock::Direct(DirectIdBlock::plan(
                    data,
                    capability
                        .read_idb_config()
                        .then_some(u32::from(info.block_size_sectors())),
                    matches!(storage, StorageIndex::SpiNor | StorageIndex::MtdBlkSpiNor),
                    u64::from(info.sectors()),
                    &partitions,
                )?)
            })
        } else {
            None
        };
        let block_size = u32::from(info.block_size_sectors());
        validate_structural_ranges(
            &images,
            idblock.as_ref(),
            gpt.as_ref(),
            block_size,
            info.sectors(),
        )?;
        if raw_nand {
            // Raw NAND geometry is checked before any physical erase.
            if block_size == 0 {
                return Err(Error::invalid("Raw NAND erase-block size is zero"));
            }
        }
        let starts: Vec<_> = images
            .iter()
            .map(|image| image.summary.start_sector)
            .collect();
        for image in &mut images {
            let summary = &mut image.summary;
            if let Some(size) = summary.partition_sectors {
                let end = gpt.as_ref().map_or(info.sectors(), |g| g.grow_end_sector);
                let idb_starts = match &idblock {
                    Some(IdBlock::Direct(plan)) => plan.starts.as_slice(),
                    _ => &[],
                };
                let boundaries = starts
                    .iter()
                    .chain(idb_starts)
                    .copied()
                    .chain(partitions.iter().map(|p| p.start_sector));
                let limit =
                    partition_limit(summary.start_sector, Some(size), boundaries, u64::from(end))?;
                validate_range(
                    summary.start_sector,
                    summary.sector_count,
                    Some(limit),
                    info.sectors(),
                )?;
                summary.partition_sectors = Some(limit);
            }
            image.prepare_erases(source, storage, info.into()).await?;
        }
        let hash = self
            .hash_source(source, "hash_source", None, None, index.checksum.as_ref())
            .await?;
        let total = images
            .iter()
            .map(|image| image.summary.sector_count * 512)
            .sum();
        let summary = FlashPlanSummary {
            device_id: self.device_id.clone(),
            storage: storage_name(storage).into(),
            source_size: source.len(),
            source_sha256: hash,
            images: images.iter().map(|image| image.summary.clone()).collect(),
            writes_loader: idblock.is_some() || packaged_idblock,
            writes_gpt: gpt.is_some(),
            total_bytes: total,
            verify: options.verify,
            reboot: !options.no_reboot,
            warnings,
        };
        self.event(
            "prepared",
            None,
            1,
            Some(1),
            "All images and flash ranges passed preflight",
        );
        Ok(ValidatedFlashPlan {
            summary,
            source_target: None,
            images,
            gpt,
            idblock,
            chip_code: index.chip_code,
            table: None,
            expected_partition: None,
            capabilities,
            storage,
            geometry: info.into(),
        })
    }

    /// Prepare a standalone image without performing any device writes.
    pub async fn prepare_image(
        &mut self,
        source: &mut dyn ByteSource,
        request: WriteImageRequest,
    ) -> Result<ValidatedFlashPlan> {
        self.prepare_image_with_table(source, request, None).await
    }

    /// Use an earlier parameter row's validated layout, never a client-supplied LBA.
    pub async fn prepare_image_with_table(
        &mut self,
        source: &mut dyn ByteSource,
        request: WriteImageRequest,
        parameter: Option<&ValidatedFlashPlan>,
    ) -> Result<ValidatedFlashPlan> {
        self.check_cancelled()?;
        self.event(
            "prepare",
            Some(&request.name),
            0,
            None,
            "Validating image and flash range",
        );
        let info = self.device.flash_info().await?;
        let storage = self.device.storage().await?;
        if let Some(plan) = parameter {
            if !plan.is_parameter()
                || plan.summary.device_id != self.device_id
                || storage != plan.storage
                || FlashGeometry::from(info) != plan.geometry
            {
                return Err(Error::invalid(
                    "Parameter plan does not match the selected device or storage",
                ));
            }
        }
        let (start, limit, expected_partition) = match &request.target {
            WriteTarget::Lba { start_sector } => (*start_sector, None, None),
            WriteTarget::Partition { name } if name.eq_ignore_ascii_case("parameter") => {
                if parameter.is_some() {
                    return Err(Error::invalid(
                        "Duplicate parameter row on the same storage",
                    ));
                }
                return self.prepare_parameter(source, request, info, storage).await;
            }
            WriteTarget::Partition { name } => {
                let existing;
                let parts = if let Some(table) = parameter.and_then(|p| p.table.as_ref()) {
                    &table.partitions
                } else {
                    existing = self.read_partitions(Some(info.into())).await?;
                    &existing
                };
                let (start, limit) = named_partition(parts, name, u64::from(info.sectors()))?;
                (start, Some(limit), Some(name.clone()))
            }
        };
        let source_length = source.len();
        let source_target = request.name.clone();
        let mut images = vec![
            self.prepare_image_region(
                source,
                0,
                source_length,
                request.name,
                start,
                limit,
                info.sectors(),
            )
            .await?,
        ];
        images[0]
            .prepare_erases(source, storage, info.into())
            .await?;
        let hash = self
            .hash_source(source, "hash_source", Some(&source_target), None, None)
            .await?;
        let summary = FlashPlanSummary {
            device_id: self.device_id.clone(),
            storage: storage_name(storage).into(),
            source_size: source.len(),
            source_sha256: hash,
            total_bytes: images[0].summary.sector_count * 512,
            images: images.iter().map(|image| image.summary.clone()).collect(),
            writes_loader: false,
            writes_gpt: false,
            verify: request.verify,
            reboot: request.reboot,
            warnings: Vec::new(),
        };
        self.event(
            "prepared",
            Some(&source_target),
            1,
            Some(1),
            "Image and flash range passed preflight",
        );
        Ok(ValidatedFlashPlan {
            summary,
            source_target: Some(source_target),
            table: None,
            expected_partition,
            images,
            gpt: None,
            idblock: None,
            chip_code: None,
            capabilities: None,
            storage,
            geometry: info.into(),
        })
    }

    async fn prepare_parameter(
        &mut self,
        source: &mut dyn ByteSource,
        request: WriteImageRequest,
        info: FlashInfo,
        storage: StorageIndex,
    ) -> Result<ValidatedFlashPlan> {
        let length = source.len();
        let bytes = read_region(source, 0, length, METADATA_LIMIT).await?;
        let layout = formats::parse_parameter_layout(&bytes)?
            .ok_or_else(|| Error::invalid("Parameter has no partition table"))?;
        let caps = self.device.capability().await?;
        let capacity = u64::from(info.sectors());
        let base = if layout.gpt { 0 } else { legacy_base(caps) };
        let image = |start_sector: u64, size: usize| PlannedImage {
            name: request.name.clone(),
            source_offset: 0,
            source_length: length,
            start_sector,
            sector_count: size as u64 / 512,
            partition_sectors: None,
            sparse: false,
            erase_ranges: Vec::new(),
        };
        let (gpt, legacy_record, images) = if layout.gpt {
            if !caps.direct_lba() {
                return Err(Error::invalid(
                    "GPT requires a Loader with Direct LBA support",
                ));
            }
            let tables = formats::build_gpt_with_guids(
                &layout.partitions,
                info.sectors(),
                FlashGeometry::from(info).logical_block,
                self.next_guid,
            )?;
            let ranges = vec![
                image(0, tables.primary.len()),
                image(u64::from(tables.backup_start_sector), tables.backup.len()),
            ];
            (Some(tables), None, ranges)
        } else {
            // Standalone parameter files have no RKAF flash_size. The area
            // before the first relative partition holds the eight PARM slots.
            let mut record = formats::encode_parameter_record(&bytes)?;
            record.resize(record.len().next_multiple_of(SECTOR), 0);
            let reserved = layout.partitions[0].start_sector;
            let slots = media::parameter_slots(
                record.len() as u64,
                Some(reserved),
                0,
                &layout.partitions,
                capacity.saturating_sub(base),
            )?;
            let ranges = slots
                .into_iter()
                .map(|slot| image(base + slot, record.len()))
                .collect();
            (None, Some(record), ranges)
        };
        let mut partitions = parameter_partitions(layout, base, capacity)?;
        if let Some(tables) = &gpt {
            for partition in &mut partitions {
                if partition.sector_count.is_none() {
                    partition.sector_count =
                        Some(u64::from(tables.grow_end_sector) - partition.start_sector);
                }
            }
        }
        let summary = FlashPlanSummary {
            device_id: self.device_id.clone(),
            storage: storage_name(storage).into(),
            source_size: length,
            source_sha256: format!("{:x}", Sha256::digest(&bytes)),
            total_bytes: images.iter().map(|image| image.sector_count * 512).sum(),
            images,
            writes_loader: false,
            writes_gpt: gpt.is_some(),
            verify: request.verify,
            reboot: request.reboot,
            warnings: Vec::new(),
        };
        self.event(
            "prepared",
            Some(&request.name),
            1,
            Some(1),
            "Parameter table passed preflight",
        );
        Ok(ValidatedFlashPlan {
            summary,
            source_target: Some(request.name),
            images: Vec::new(),
            gpt,
            idblock: None,
            chip_code: None,
            table: Some(ParameterPlan {
                partitions,
                legacy_record,
            }),
            expected_partition: None,
            capabilities: Some(caps),
            storage,
            geometry: info.into(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_image_region(
        &mut self,
        source: &mut dyn ByteSource,
        offset: u64,
        length: u64,
        name: String,
        start: u64,
        limit: Option<u64>,
        flash: u32,
    ) -> Result<ImagePlan> {
        self.check_cancelled()?;
        if length == 0 {
            return Err(Error::invalid(format!("Image {name} is empty")));
        }
        if offset
            .checked_add(length)
            .filter(|end| *end <= source.len())
            .is_none()
        {
            return Err(Error::invalid("Image data exceeds its firmware container"));
        }
        let mut header = [0; 28];
        let sample = length.min(28) as usize;
        read_exact_at(source, offset, &mut header[..sample]).await?;
        let sparse = formats::parse_sparse_header(&header[..sample])?;
        let (output_bytes, extents) = if let Some(sparse) = sparse {
            let extents = scan_sparse(source, offset, length, &sparse).await?;
            (sparse.output_bytes, Some(extents))
        } else {
            (length, None)
        };
        let sectors = output_bytes.div_ceil(512);
        validate_range(start, sectors, limit, flash)?;
        Ok(ImagePlan {
            summary: PlannedImage {
                name,
                source_offset: offset,
                source_length: length,
                start_sector: start,
                sector_count: sectors,
                partition_sectors: limit,
                sparse: extents.is_some(),
                erase_ranges: Vec::new(),
            },
            extents,
            erases: Vec::new(),
        })
    }

    async fn hash_source(
        &mut self,
        source: &mut dyn ByteSource,
        stage: &str,
        target: Option<&str>,
        expected: Option<&str>,
        checksum: Option<&formats::FirmwareChecksum>,
    ) -> Result<String> {
        self.check_cancelled()?;
        let total = source.len();
        let (message, completed_message) = if expected.is_some() {
            (
                "Rechecking source before writing",
                "Source matches preflight SHA-256",
            )
        } else {
            ("Calculating source SHA-256", "Source SHA-256 calculated")
        };
        self.event(stage, target, 0, Some(total), message);
        let mut hasher = Sha256::new();
        let mut verifier = checksum.map(formats::FirmwareChecksum::verifier);
        let mut data = vec![0; HASH_CHUNK];
        let mut offset = 0;
        let mut last_progress = 0;
        let progress_step = total.div_ceil(100).max(HASH_CHUNK as u64);
        while offset < total {
            self.check_cancelled()?;
            if source.len() != total {
                return Err(Error::invalid(
                    "Source length changed while calculating SHA-256",
                ));
            }
            let count = (total - offset).min(HASH_CHUNK as u64) as usize;
            read_exact_at(source, offset, &mut data[..count]).await?;
            self.check_cancelled()?;
            hasher.update(&data[..count]);
            if let Some(verifier) = &mut verifier {
                verifier.update(&data[..count]);
            }
            offset += count as u64;
            if offset < total && offset - last_progress >= progress_step {
                self.event(stage, target, offset, Some(total), message);
                last_progress = offset;
            }
        }
        self.check_cancelled()?;
        if source.len() != total {
            return Err(Error::invalid(
                "Source length changed while calculating SHA-256",
            ));
        }
        if let Some(verifier) = verifier {
            verifier.finish()?;
        }
        let hash = format!("{:x}", hasher.finalize());
        if expected.is_some_and(|expected| expected != hash) {
            return Err(Error::invalid("Firmware changed after preflight"));
        }
        self.event(stage, target, total, Some(total), completed_message);
        Ok(hash)
    }

    pub async fn execute_flash(
        &mut self,
        source: &mut dyn ByteSource,
        plan: ValidatedFlashPlan,
    ) -> Result<OperationResult> {
        self.check_cancelled()?;
        if plan.summary.device_id != self.device_id || source.len() != plan.summary.source_size {
            return Err(Error::invalid(
                "Flash plan does not match the resource or target",
            ));
        }
        self.hash_source(
            source,
            "check_source",
            plan.source_target.as_deref(),
            Some(&plan.summary.source_sha256),
            None,
        )
        .await?;
        let info = self.device.flash_info().await?;
        if FlashGeometry::from(info) != plan.geometry
            || self.device.storage().await? != plan.storage
        {
            return Err(Error::invalid(
                "Target storage or geometry changed after preflight",
            ));
        }
        self.check_chip(plan.chip_code).await?;
        if let Some(caps) = plan.capabilities {
            let current = self.device.capability().await?;
            if caps.direct_lba() != current.direct_lba()
                || caps.first_4m_access() != current.first_4m_access()
                || caps.new_idb() != current.new_idb()
                || caps.read_idb_config() != current.read_idb_config()
            {
                return Err(Error::invalid(
                    "Loader capabilities changed after preflight",
                ));
            }
        }
        if let Some(name) = &plan.expected_partition {
            let table = self.read_partitions(Some(plan.geometry)).await?;
            let (start, limit) = named_partition(&table, name, u64::from(info.sectors()))?;
            let image = &plan.images[0].summary;
            if start != image.start_sector || Some(limit) != image.partition_sectors {
                return Err(Error::invalid(format!(
                    "Partition {name} changed after preflight"
                )));
            }
        }
        if let Some(idblock) = &plan.idblock {
            self.write_idblock(idblock, plan.geometry.erase_block, plan.geometry.sectors)
                .await?;
        }
        if let Some(tables) = &plan.gpt {
            let total = (tables.primary.len() + tables.backup.len()) as u64;
            self.event(
                "write_gpt",
                None,
                0,
                Some(total),
                "Writing GPT partition tables",
            );
            self.write_bytes(0, &tables.primary, plan.summary.verify)
                .await?;
            self.write_bytes(
                u64::from(tables.backup_start_sector),
                &tables.backup,
                plan.summary.verify,
            )
            .await?;
            self.event(
                "write_gpt",
                None,
                total,
                Some(total),
                "GPT partition tables written",
            );
        }
        if let Some(record) = plan
            .table
            .as_ref()
            .and_then(|table| table.legacy_record.as_deref())
        {
            let mut written = 0;
            for slot in &plan.summary.images {
                self.write_bytes(slot.start_sector, record, plan.summary.verify)
                    .await?;
                written += record.len() as u64;
                self.event(
                    "write_partition",
                    plan.source_target.as_deref(),
                    written,
                    Some(plan.summary.total_bytes),
                    "Writing legacy parameter copies",
                );
            }
        }
        let total = plan.summary.total_bytes;
        for image in &plan.images {
            self.check_cancelled()?;
            for erase in &image.erases {
                let target = Some(image.summary.name.as_str());
                match *erase {
                    EraseRange::NandBlocks { start, count } => {
                        self.erase_blocks(start, count, target).await?
                    }
                    EraseRange::Lba {
                        start,
                        count,
                        chunk,
                    } => self.erase_sectors(start, count, chunk, target).await?,
                }
            }
            self.write_image_plan(source, image, plan.summary.verify)
                .await?;
        }
        if plan.summary.reboot {
            self.reset(ResetOpcode::Reset).await?;
        }
        self.event(
            "completed",
            plan.source_target.as_deref(),
            total,
            Some(total),
            "Firmware write completed",
        );
        Ok(OperationResult {
            device_id: self.device_id.clone(),
            bytes_written: total,
            verified: plan.summary.verify,
            rebooted: plan.summary.reboot,
        })
    }

    pub async fn write_image(
        &mut self,
        source: &mut dyn ByteSource,
        request: WriteImageRequest,
    ) -> Result<OperationResult> {
        let plan = self.prepare_image(source, request).await?;
        self.execute_flash(source, plan).await
    }

    async fn write_image_plan(
        &mut self,
        source: &mut dyn ByteSource,
        image: &ImagePlan,
        verify: bool,
    ) -> Result<()> {
        let mut data = vec![0; CHUNK];
        let total = if image.extents.is_some() {
            image.summary.sector_count * 512
        } else {
            image.summary.source_length
        };
        let verification_total =
            image
                .extents
                .as_ref()
                .map_or(image.summary.source_length, |extents| {
                    extents
                        .iter()
                        .filter(|extent| {
                            matches!(extent.kind, SparseChunkKind::Raw | SparseChunkKind::Fill)
                        })
                        .map(|extent| extent.length)
                        .sum()
                });
        let mut verified = 0;
        self.event(
            "write_partition",
            Some(&image.summary.name),
            0,
            Some(total),
            "Writing partition",
        );
        if verify && verification_total > 0 {
            self.event(
                "verify_partition",
                Some(&image.summary.name),
                0,
                Some(verification_total),
                "Verifying partition",
            );
        }
        if let Some(extents) = &image.extents {
            for extent in extents {
                self.check_cancelled()?;
                if matches!(
                    extent.kind,
                    SparseChunkKind::DontCare | SparseChunkKind::Crc32
                ) {
                    continue;
                }
                let mut done = 0;
                while done < extent.length {
                    self.check_cancelled()?;
                    let count = (extent.length - done).min(CHUNK as u64) as usize;
                    if extent.kind == SparseChunkKind::Raw {
                        read_exact_at(source, extent.source + done, &mut data[..count]).await?;
                    } else {
                        for (index, byte) in data[..count].iter_mut().enumerate() {
                            *byte = extent.fill[index % 4];
                        }
                    }
                    let output = extent.output + done;
                    self.write_checked(
                        image.summary.start_sector + output / 512,
                        &data[..count],
                        verify,
                    )
                    .await?;
                    done += count as u64;
                    self.event(
                        "write_partition",
                        Some(&image.summary.name),
                        output + count as u64,
                        Some(image.summary.sector_count * 512),
                        "Writing sparse partition",
                    );
                    if verify {
                        verified += count as u64;
                        self.event(
                            "verify_partition",
                            Some(&image.summary.name),
                            verified,
                            Some(verification_total),
                            "Verifying partition",
                        );
                    }
                }
            }
        } else {
            let mut done = 0;
            while done < image.summary.source_length {
                self.check_cancelled()?;
                let count = (image.summary.source_length - done).min(CHUNK as u64) as usize;
                let padded = count.next_multiple_of(SECTOR);
                data[..padded].fill(0);
                read_exact_at(
                    source,
                    image.summary.source_offset + done,
                    &mut data[..count],
                )
                .await?;
                self.write_checked(
                    image.summary.start_sector + done / 512,
                    &data[..padded],
                    verify,
                )
                .await?;
                done += count as u64;
                self.event(
                    "write_partition",
                    Some(&image.summary.name),
                    done,
                    Some(image.summary.source_length),
                    "Writing partition",
                );
                if verify {
                    verified += count as u64;
                    self.event(
                        "verify_partition",
                        Some(&image.summary.name),
                        verified,
                        Some(verification_total),
                        "Verifying partition",
                    );
                }
            }
        }
        // Sparse DONT_CARE tails advance the logical output without any USB
        // writes. They finish the write stage but are never counted as verified.
        self.event(
            "write_partition",
            Some(&image.summary.name),
            total,
            Some(total),
            "Partition write completed",
        );
        Ok(())
    }

    async fn write_checked(&mut self, start: u64, data: &[u8], verify: bool) -> Result<()> {
        if data.is_empty() || !data.len().is_multiple_of(SECTOR) {
            return Err(Error::invalid(
                "LBA writes require complete nonempty sectors",
            ));
        }
        if start
            .checked_add((data.len() / SECTOR) as u64)
            .filter(|end| *end <= u64::from(u32::MAX))
            .is_none()
        {
            return Err(Error::invalid("LBA write end exceeds protocol range"));
        }
        let start =
            u32::try_from(start).map_err(|_| Error::invalid("LBA exceeds protocol range"))?;
        let actual = self.device.write_lba(start, data).await?;
        if actual as usize != data.len() {
            return Err(Error::transport("Short LBA write"));
        }
        if verify {
            let mut readback = vec![0; data.len()];
            let actual = self.device.read_lba(start, &mut readback).await?;
            if actual as usize != data.len() || readback != data {
                return Err(Error::new(
                    ErrorCode::VerificationFailed,
                    format!("Readback verification failed at LBA {start}"),
                ));
            }
        }
        Ok(())
    }

    async fn write_bytes(&mut self, start: u64, data: &[u8], verify: bool) -> Result<()> {
        for (index, chunk) in data.chunks(CHUNK).enumerate() {
            self.check_cancelled()?;
            self.write_checked(start + (index * CHUNK / 512) as u64, chunk, verify)
                .await?;
        }
        Ok(())
    }

    async fn write_idblock(
        &mut self,
        idblock: &IdBlock,
        block_size: u32,
        sectors: u32,
    ) -> Result<()> {
        let data = match idblock {
            IdBlock::Direct(plan) => {
                let size = plan.bytes.len() as u64;
                let total = size * plan.starts.len() as u64;
                self.event(
                    "write_idblock",
                    None,
                    0,
                    Some(total),
                    "Persisting Loader IDBlock",
                );
                for (index, start) in plan.starts.into_iter().enumerate() {
                    self.write_bytes(start, &plan.bytes, true).await?;
                    self.event(
                        "write_idblock",
                        None,
                        (index as u64 + 1) * size,
                        Some(total),
                        format!("Loader IDBlock copy {} written and verified", index + 1),
                    );
                }
                return Ok(());
            }
            IdBlock::RawNand(data) => data,
        };
        self.event(
            "write_idblock",
            None,
            0,
            Some(data.len() as u64),
            "Persisting Loader IDBlock",
        );
        if block_size == 0 {
            return Err(Error::invalid("Raw NAND block size is zero"));
        }
        let pages = formats::boot::make_nand_idblock_pages(data)?;
        let page_count = (pages.len() / 528) as u32;
        let blocks = page_count.div_ceil(block_size);
        let copies = formats::boot::nand_idblock_copy_count(block_size, blocks);
        let reserved = (sectors / block_size).min(50);
        if copies == 0 || blocks > reserved {
            return Err(Error::invalid("IDBlock exceeds raw NAND Loader window"));
        }
        let last = (reserved - blocks).min(0x800u32.saturating_sub(page_count) / block_size);
        let mut candidate = 0;
        let mut last_failure: Option<Error> = None;
        for copy in 0..copies {
            loop {
                self.check_cancelled()?;
                if candidate > last {
                    let error = last_failure.unwrap_or_else(|| {
                        Error::transport("No remaining physical block fits the Loader window")
                    });
                    return Err(Error::new(
                        error.code,
                        format!(
                            "Insufficient verified raw NAND IDBlock copies: verified {copy}/{copies}; last failure: {}",
                            error.message
                        ),
                    ));
                }
                let result = self
                    .write_nand_copy(&pages, candidate, blocks, block_size)
                    .await;
                match result {
                    Ok(()) => {
                        candidate += blocks;
                        break;
                    }
                    Err(error) => {
                        let error = Error::new(
                            error.code,
                            format!(
                                "IDBlock copy {}/{} starting at physical block {candidate}: {}",
                                copy + 1,
                                copies,
                                error.message
                            ),
                        );
                        self.event(
                            "idblock_retry",
                            None,
                            copy as u64,
                            Some(copies as u64),
                            error.to_string(),
                        );
                        last_failure = Some(error);
                        candidate += 1;
                    }
                }
            }
        }
        self.event(
            "write_idblock",
            None,
            data.len() as u64,
            Some(data.len() as u64),
            "Loader IDBlock copies written and verified",
        );
        Ok(())
    }

    async fn write_nand_copy(
        &mut self,
        pages: &[u8],
        block: u32,
        blocks: u32,
        block_size: u32,
    ) -> Result<()> {
        self.device
            .erase_block(0, block, blocks as u16, false)
            .await
            .map_err(|error| {
                Error::new(
                    error.code,
                    format!(
                        "Erase raw NAND chip 0 physical blocks {block}-{} failed: {}",
                        block + blocks - 1,
                        error.message
                    ),
                )
            })?;
        for (index, chunk) in pages.chunks(16 * 528).enumerate() {
            self.check_cancelled()?;
            let sector = block * block_size + (index * 16) as u32;
            let location = format!(
                "raw NAND chip 0 physical block {} at sector 0x{sector:08x}",
                sector / block_size
            );
            let actual = self
                .device
                .write_sector(0, sector, chunk)
                .await
                .map_err(|error| {
                    Error::new(
                        error.code,
                        format!("Write {location} failed: {}", error.message),
                    )
                })?;
            if actual as usize != chunk.len() {
                return Err(Error::transport(format!(
                    "Short IDBlock write to {location}: {actual}/{} bytes",
                    chunk.len()
                )));
            }
            let mut readback = vec![0; chunk.len()];
            let actual = self
                .device
                .read_sector(0, sector, &mut readback)
                .await
                .map_err(|error| {
                    Error::new(
                        error.code,
                        format!("Read {location} failed: {}", error.message),
                    )
                })?;
            if actual as usize != chunk.len() {
                return Err(Error::new(
                    ErrorCode::VerificationFailed,
                    format!(
                        "Short IDBlock read from {location}: {actual}/{} bytes",
                        chunk.len()
                    ),
                ));
            }
            if readback
                .as_chunks::<528>()
                .0
                .iter()
                .zip(chunk.as_chunks::<528>().0)
                .any(|(read, expected)| read[..512] != expected[..512])
            {
                return Err(Error::new(
                    ErrorCode::VerificationFailed,
                    format!("IDBlock readback mismatch at {location}"),
                ));
            }
        }
        Ok(())
    }

    async fn erase_blocks(&mut self, start: u32, count: u32, target: Option<&str>) -> Result<()> {
        let mut done = 0;
        while done < count {
            self.check_cancelled()?;
            let chunk = (count - done).min(16) as u16;
            self.device.erase_force(start + done, chunk).await?;
            done += u32::from(chunk);
            self.event(
                "erase",
                target,
                u64::from(done),
                Some(u64::from(count)),
                "Erasing NAND blocks",
            );
        }
        Ok(())
    }

    async fn erase_sectors(
        &mut self,
        start: u32,
        count: u32,
        chunk_size: u16,
        target: Option<&str>,
    ) -> Result<()> {
        let mut done = 0;
        while done < count {
            self.check_cancelled()?;
            let chunk = (count - done).min(u32::from(chunk_size)) as u16;
            self.device.erase_lba(start + done, chunk).await?;
            done += u32::from(chunk);
            self.event(
                "erase",
                target,
                u64::from(done),
                Some(u64::from(count)),
                "Erasing LBA sectors",
            );
        }
        Ok(())
    }

    pub async fn erase(&mut self, start: u64, count: Option<u64>) -> Result<OperationResult> {
        let flash = self.device.flash_info().await?;
        let sectors = u64::from(flash.sectors());
        let length = count.unwrap_or(
            sectors
                .checked_sub(start)
                .ok_or_else(|| Error::invalid("Erase start exceeds flash"))?,
        );
        validate_range(start, length, None, flash.sectors())?;
        let direct = self
            .device
            .capability()
            .await
            .map(|cap| cap.direct_lba())
            .unwrap_or(false);
        let emmc = self
            .device
            .flash_id()
            .await
            .map(|id| id.to_str().as_bytes().starts_with(b"EMMC"))
            .unwrap_or(false);
        if count.is_none() && start == 0 && !direct && !emmc {
            let block = u32::from(flash.block_size_sectors());
            if block == 0 {
                return Err(Error::invalid("Flash block size is zero"));
            }
            self.erase_blocks(0, flash.sectors() / block, None).await?;
        } else {
            self.erase_sectors(start as u32, length as u32, 0x8000, None)
                .await?;
        }
        Ok(OperationResult {
            device_id: self.device_id.clone(),
            bytes_written: length * 512,
            verified: false,
            rebooted: false,
        })
    }

    pub async fn export(
        &mut self,
        sink: &mut dyn ByteSink,
        start: u64,
        count: Option<u64>,
    ) -> Result<OperationResult> {
        let flash = self.device.flash_info().await?;
        let count = count.unwrap_or(
            u64::from(flash.sectors())
                .checked_sub(start)
                .ok_or_else(|| Error::invalid("Export start exceeds flash"))?,
        );
        validate_range(start, count, None, flash.sectors())?;
        let mut done = 0;
        let mut data = vec![0; CHUNK];
        while done < count {
            self.check_cancelled()?;
            let sectors = (count - done).min(128);
            let bytes = sectors as usize * 512;
            let actual = self
                .device
                .read_lba((start + done) as u32, &mut data[..bytes])
                .await?;
            if actual as usize != bytes {
                return Err(Error::transport("Short image export read"));
            }
            sink.write(&data[..bytes]).await?;
            done += sectors;
            self.event(
                "export",
                None,
                done * 512,
                Some(count * 512),
                "Exporting sectors",
            );
        }
        Ok(OperationResult {
            device_id: self.device_id.clone(),
            bytes_written: count * 512,
            verified: false,
            rebooted: false,
        })
    }
    pub async fn reset(&mut self, opcode: ResetOpcode) -> Result<()> {
        self.check_cancelled()?;
        let (stage, starting, completed) = if matches!(opcode, ResetOpcode::Maskrom) {
            (
                "enter_maskrom",
                "Switching device to Maskrom",
                "Maskrom reset requested",
            )
        } else {
            ("reboot", "Rebooting device", "Device reset requested")
        };
        self.event(stage, None, 0, Some(1), starting);
        self.device.reset_device(opcode).await?;
        self.event(stage, None, 1, Some(1), completed);
        Ok(())
    }
}

const LEGACY_BASE: u32 = 0x2000;

fn legacy_base(capabilities: Capability) -> u64 {
    if capabilities.first_4m_access() {
        u64::from(LEGACY_BASE)
    } else {
        0
    }
}

fn named_partition(parts: &[Partition], name: &str, capacity: u64) -> Result<(u64, u64)> {
    let mut matches = parts.iter().filter(|p| p.name.eq_ignore_ascii_case(name));
    let part = matches
        .next()
        .ok_or_else(|| Error::invalid(format!("Partition {name} was not found")))?;
    if matches.next().is_some() {
        return Err(Error::invalid(format!("Partition {name} is ambiguous")));
    }
    let limit = partition_limit(
        part.start_sector,
        part.sector_count,
        parts.iter().map(|p| p.start_sector),
        capacity,
    )?;
    Ok((part.start_sector, limit))
}

fn read_parameter(data: &[u8], base: u64, capacity: u64) -> Result<Option<Vec<Partition>>> {
    let Some(layout) = formats::parse_parameter_layout(data)? else {
        return Ok(None);
    };
    parameter_partitions(layout, base, capacity).map(Some)
}

fn parameter_partitions(
    layout: formats::ParameterLayout,
    base: u64,
    capacity: u64,
) -> Result<Vec<Partition>> {
    let base = if layout.gpt { 0 } else { base };
    let mut partitions = Vec::with_capacity(layout.partitions.len());
    for part in layout.partitions {
        let start_sector = part
            .start_sector
            .checked_add(base)
            .filter(|s| {
                *s < capacity
                    && part
                        .sector_count
                        .is_none_or(|n| n > 0 && n <= capacity - *s)
            })
            .ok_or_else(|| {
                Error::invalid(format!(
                    "Parameter partition {} exceeds flash capacity",
                    part.name
                ))
            })?;
        partitions.push(Partition {
            name: part.name,
            start_sector,
            sector_count: part.sector_count,
        });
    }
    media::validate_partition_ranges(
        partitions.iter().map(|p| (p.start_sector, p.sector_count)),
        capacity,
    )?;
    Ok(partitions)
}

/// Validate every RAM Loader entry without performing USB operations. Hosts can
/// use this before changing a device's mode or discarding its current session.
pub fn validate_loader(bytes: &[u8]) -> Result<()> {
    checked_ram_loader(bytes).map(|_| ())
}

fn checked_ram_loader(bytes: &[u8]) -> Result<RkBootHeader> {
    if bytes.len() > LOADER_LIMIT {
        return Err(Error::invalid("Loader exceeds the supported memory limit"));
    }
    let header = formats::boot::checked_loader_header(bytes).map_err(Error::invalid)?;
    if header.entry_471.count == 0 && header.entry_472.count == 0 {
        return Err(Error::invalid("Loader contains no RAM boot entries"));
    }
    Ok(header)
}

pub fn is_raw_nand(storage: StorageIndex) -> bool {
    matches!(
        storage,
        StorageIndex::Nand
            | StorageIndex::MtdBlkNand
            | StorageIndex::SpiNand
            | StorageIndex::MtdBlkSpiNand
    )
}

/// SSFW uses the flash media masks from the vendor firmware directory, not
/// the USB switch-storage command index. Unknown media never match a member.
pub fn firmware_storage_mask(storage: StorageIndex) -> u32 {
    match storage {
        StorageIndex::Nand => 1,
        StorageIndex::Emmc => 2,
        StorageIndex::Sd0 => 4,
        StorageIndex::Sd1 => 8,
        StorageIndex::SpiNand | StorageIndex::MtdBlkSpiNand => 0x100,
        StorageIndex::SpiNor | StorageIndex::MtdBlkSpiNor => 0x200,
        StorageIndex::Sata => 0x400,
        StorageIndex::Pcie => 0x800,
        StorageIndex::Ufs => 0x1000,
        _ => 0,
    }
}
pub fn storage_name(storage: StorageIndex) -> &'static str {
    match storage {
        StorageIndex::Nand => "FLASH",
        StorageIndex::MtdBlkNand => "USB",
        StorageIndex::Emmc => "EMMC",
        StorageIndex::Sd0 => "SD",
        StorageIndex::Sd1 => "SD1",
        StorageIndex::SpiNor | StorageIndex::MtdBlkSpiNor => "SPINOR",
        StorageIndex::SpiNand | StorageIndex::MtdBlkSpiNand => "SPINAND",
        StorageIndex::Ram => "RAM",
        StorageIndex::Sata => "SATA",
        StorageIndex::Pcie => "PCIE",
        StorageIndex::Ufs => "UFS",
        _ => "UNKNOWN",
    }
}

fn validate_range(start: u64, count: u64, limit: Option<u64>, flash: u32) -> Result<()> {
    if count == 0 {
        return Err(Error::invalid("Image/sector range is empty"));
    }
    if limit.is_some_and(|limit| count > limit) {
        return Err(Error::invalid("Image exceeds its partition"));
    }
    if start
        .checked_add(count)
        .filter(|end| *end <= u64::from(flash))
        .is_none()
    {
        return Err(Error::invalid("Image exceeds flash capacity or LBA range"));
    }
    Ok(())
}

fn reject_overlaps(images: &[ImagePlan]) -> Result<()> {
    let mut ranges = images
        .iter()
        .map(|image| {
            (
                image.summary.start_sector,
                image.summary.start_sector + image.summary.sector_count,
            )
        })
        .collect::<Vec<_>>();
    ranges.sort_unstable();
    if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(Error::invalid(
            "Firmware images overlap on the target storage",
        ));
    }
    Ok(())
}

fn validate_structural_ranges(
    images: &[ImagePlan],
    idblock: Option<&IdBlock>,
    gpt: Option<&GptTables>,
    block_size: u32,
    sectors: u32,
) -> Result<()> {
    let mut ranges = images
        .iter()
        .map(|image| {
            (
                image.summary.start_sector,
                image.summary.start_sector + image.summary.sector_count,
            )
        })
        .collect::<Vec<_>>();
    match idblock {
        Some(IdBlock::RawNand(data)) => {
            if block_size == 0 {
                return Err(Error::invalid("Raw NAND block size is zero"));
            }
            let pages = data.len().div_ceil(SECTOR) as u64;
            let blocks = pages.div_ceil(u64::from(block_size));
            if blocks == 0
                || blocks > u64::from((sectors / block_size).min(50))
                || blocks * u64::from(block_size) > 0x800
            {
                return Err(Error::invalid("IDBlock exceeds raw NAND Loader window"));
            }
        }
        Some(IdBlock::Direct(plan)) => {
            let count = (plan.bytes.len() / SECTOR) as u64;
            for start in plan.starts {
                ranges.push((start, start + count));
            }
        }
        None => {}
    }
    if let Some(tables) = gpt {
        ranges.push((0, tables.primary.len().div_ceil(SECTOR) as u64));
        ranges.push((
            u64::from(tables.backup_start_sector),
            u64::from(tables.backup_start_sector) + tables.backup.len().div_ceil(SECTOR) as u64,
        ));
    }
    ranges.sort_unstable();
    if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(Error::invalid(
            "A firmware image overlaps IDBlock or GPT metadata",
        ));
    }
    Ok(())
}

async fn scan_sparse(
    source: &mut dyn ByteSource,
    base: u64,
    length: u64,
    header: &SparseHeader,
) -> Result<Vec<SparseExtent>> {
    if header.file_header_size as u64 > length
        || header.chunk_header_size > 65536
        || header.total_chunks > 1_000_000
    {
        return Err(Error::invalid("Sparse metadata exceeds bounds"));
    }
    let end = base
        .checked_add(length)
        .ok_or_else(|| Error::invalid("Sparse source range overflows"))?;
    let mut cursor = base + header.file_header_size as u64;
    let mut written = 0u64;
    let mut extents = Vec::new();
    let mut raw = vec![0; header.chunk_header_size];
    for _ in 0..header.total_chunks {
        if cursor
            .checked_add(raw.len() as u64)
            .filter(|next| *next <= end)
            .is_none()
        {
            return Err(Error::invalid("Sparse chunk header is truncated"));
        }
        read_exact_at(source, cursor, &mut raw).await?;
        let chunk = formats::parse_sparse_chunk_header(header, &raw)?;
        cursor += raw.len() as u64;
        let next = written
            .checked_add(chunk.output_bytes)
            .ok_or_else(|| Error::invalid("Sparse output overflows"))?;
        if next > header.output_bytes {
            return Err(Error::invalid(
                "Sparse chunk exceeds declared output before any flash write",
            ));
        }
        if cursor
            .checked_add(chunk.payload_bytes)
            .filter(|next| *next <= end)
            .is_none()
        {
            return Err(Error::invalid("Sparse payload is truncated"));
        }
        let mut fill = [0; 4];
        if chunk.kind == SparseChunkKind::Fill {
            read_exact_at(source, cursor, &mut fill).await?;
        }
        extents.push(SparseExtent {
            kind: chunk.kind,
            source: cursor,
            output: written,
            length: chunk.output_bytes,
            fill,
        });
        cursor += chunk.payload_bytes;
        written = next;
    }
    if cursor != end {
        return Err(Error::invalid("Unexpected trailing data in sparse image"));
    }
    if written != header.output_bytes {
        return Err(Error::invalid(
            "Sparse expanded size differs from its header",
        ));
    }
    Ok(extents)
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
