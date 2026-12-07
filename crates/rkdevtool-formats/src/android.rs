const SECTOR_SIZE: usize = 512;
const GPT_ENTRY_SIZE: usize = 128;
const GPT_ENTRY_COUNT: usize = 128;
const GPT_ENTRY_SECTORS: u64 = (GPT_ENTRY_SIZE * GPT_ENTRY_COUNT / SECTOR_SIZE) as u64;
const GPT_PRIMARY_SECTORS: u64 = 2 + GPT_ENTRY_SECTORS;
const GPT_BACKUP_SECTORS: u64 = 1 + GPT_ENTRY_SECTORS;
const ROCKCHIP_PARAMETER_MAGIC: &[u8; 4] = b"PARM";

const BASIC_DATA_GUID: [u8; 16] = [
    0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7,
];
const DISK_GUID: [u8; 16] = [
    0x52, 0x4b, 0x44, 0x54, 0x4f, 0x4f, 0x4c, 0x00, 0x91, 0x80, 0x64, 0x65, 0x76, 0x74, 0x6f, 0x6f,
];
const SPARSE_MAGIC: u32 = 0xed26_ff3a;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SparseChunkKind {
    Raw,
    Fill,
    DontCare,
    Crc32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SparseHeader {
    pub file_header_size: usize,
    pub chunk_header_size: usize,
    pub block_size: u64,
    pub total_chunks: u32,
    pub output_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SparseChunk {
    pub kind: SparseChunkKind,
    pub output_bytes: u64,
    pub payload_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GptPartition {
    pub name: String,
    pub start_sector: u64,
    pub sector_count: Option<u64>,
    pub unique_guid: Option<[u8; 16]>,
}

#[derive(Debug, Clone)]
pub struct GptTables {
    pub primary: Vec<u8>,
    pub backup_start_sector: u32,
    pub backup: Vec<u8>,
}

fn parameter_payload(data: &[u8]) -> Result<&[u8], String> {
    if !data.starts_with(ROCKCHIP_PARAMETER_MAGIC) {
        return Ok(data);
    }
    if data.len() < 8 {
        return Err("Incomplete Rockchip PARM header".to_string());
    }

    let payload_len = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
    let payload_end = 8usize
        .checked_add(payload_len)
        .ok_or_else(|| "Rockchip PARM payload length overflows".to_string())?;
    if payload_end <= data.len() {
        return Ok(&data[8..payload_end]);
    }

    // Older raw parameter inputs use PARM as a NUL-terminated marker rather than a
    // length-prefixed header. Keep accepting that representation.
    if data[4] == 0 && data[5..8].iter().all(u8::is_ascii_uppercase) {
        return Ok(data);
    }

    Err(format!(
        "Rockchip PARM payload length {payload_len} exceeds available data ({})",
        data.len() - 8
    ))
}

pub fn parse_gpt_parameter(data: &[u8]) -> Result<Option<Vec<GptPartition>>, String> {
    let payload = parameter_payload(data)?;
    let text = String::from_utf8_lossy(payload);
    if !text.contains("TYPE: GPT") {
        return Ok(None);
    }

    parse_parameter_partitions(payload)?
        .ok_or_else(|| "GPT parameter has no CMDLINE".to_string())
        .map(Some)
}

/// Parse Rockchip's mtdparts command line from either a legacy or GPT parameter image.
pub fn parse_parameter_partitions(data: &[u8]) -> Result<Option<Vec<GptPartition>>, String> {
    let payload = parameter_payload(data)?;
    let text = String::from_utf8_lossy(payload);
    let mut partition_entries = Vec::new();
    let mut found_mtdparts = false;

    // Match rkdeveloptool's line-oriented parser: `uuid:` and comments are
    // independent parameter records, not extensions of the mtdparts command.
    for line in text.split(['\0', '\n', '\r']) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(mtdparts_start) = line.find("mtdparts") else {
            continue;
        };
        found_mtdparts = true;
        let (_, entries) = line[mtdparts_start..]
            .split_once(':')
            .ok_or_else(|| "GPT parameter mtdparts has no partition entries".to_string())?;
        partition_entries.extend(entries.split(','));
    }
    if !found_mtdparts {
        return Ok(None);
    }

    let partition_guids = parse_parameter_partition_guids(&text)?;
    let mut partitions = Vec::new();
    for entry in partition_entries {
        let (size, rest) = entry
            .trim()
            .split_once('@')
            .ok_or_else(|| format!("Invalid GPT partition entry: {entry}"))?;
        let (offset, name) = rest
            .split_once('(')
            .ok_or_else(|| format!("Invalid GPT partition entry: {entry}"))?;
        let name = name
            .split_once(')')
            .map(|(name, _)| name)
            .ok_or_else(|| format!("Invalid GPT partition entry: {entry}"))?
            .split(':')
            .next()
            .unwrap_or_default()
            .trim();
        if name.is_empty() || !name.is_ascii() {
            return Err(format!("Invalid GPT partition name: {name}"));
        }

        let sector_count = if size.trim() == "-" {
            None
        } else {
            Some(parse_hex_sector(size.trim())?)
        };
        let normalized_name = name.to_ascii_lowercase();
        partitions.push(GptPartition {
            name: name.to_string(),
            start_sector: parse_hex_sector(offset.trim())?,
            sector_count,
            unique_guid: partition_guids.get(&normalized_name).copied(),
        });
    }

    if partitions.is_empty() {
        return Err("Parameter has no partitions".to_string());
    }
    Ok(Some(partitions))
}

/// Parse a CRC32-protected U-Boot environment of exactly its stored byte length.
/// Unlike Rockchip parameter sectors, env blkdevparts/mtdparts use byte ranges.
/// Unrecognized environments and checksum mismatches are safe probe misses.
pub fn parse_uboot_env_partitions(data: &[u8]) -> Result<Option<Vec<GptPartition>>, String> {
    let Some(checksum) = data.get(..4) else {
        return Ok(None);
    };
    let payload = &data[4..];
    if u32::from_le_bytes(checksum.try_into().unwrap()) != crc32(payload) {
        return Ok(None);
    }
    let end = payload.windows(2).position(|bytes| bytes == [0, 0]);
    let mut table = None;
    for record in payload[..end.unwrap_or(payload.len())].split(|byte| *byte == 0) {
        if let Some(value) = record
            .strip_prefix(b"blkdevparts=")
            .or_else(|| record.strip_prefix(b"mtdparts="))
        {
            if table.replace(value).is_some() {
                return Err("U-Boot environment has multiple partition table variables".into());
            }
        }
    }
    let Some(table) = table else {
        return Ok(None);
    };
    if end.is_none() {
        return Err("U-Boot environment has no terminating empty record".into());
    }
    let table = std::str::from_utf8(table)
        .map_err(|_| "U-Boot partition table is not UTF-8".to_string())?;
    parse_env_partition_table(table).map(Some)
}

fn parse_env_partition_table(table: &str) -> Result<Vec<GptPartition>, String> {
    if table.contains(';') {
        return Err("Multiple devices in a U-Boot partition table are ambiguous".into());
    }
    let (device, entries) = table
        .trim()
        .split_once(':')
        .ok_or_else(|| "U-Boot partition table has no device separator".to_string())?;
    if device.is_empty()
        || !device
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        return Err("Invalid U-Boot partition table device".into());
    }
    let mut partitions: Vec<GptPartition> = Vec::new();
    let mut next = 0u64;
    let mut grow = false;
    for entry in entries.split(',') {
        if grow {
            return Err("U-Boot grow partition must be last".into());
        }
        let (range, named) = entry
            .trim()
            .split_once('(')
            .ok_or_else(|| format!("Invalid U-Boot partition entry: {entry}"))?;
        let (name, flags) = named
            .split_once(')')
            .ok_or_else(|| format!("Invalid U-Boot partition entry: {entry}"))?;
        if name.is_empty()
            || !name.is_ascii()
            || name
                .bytes()
                .any(|byte| byte.is_ascii_control() || b"(),;:@".contains(&byte))
            || !matches!(flags, "" | "ro")
        {
            return Err(format!("Invalid U-Boot partition name or flags: {entry}"));
        }
        if partitions
            .iter()
            .any(|partition| partition.name.eq_ignore_ascii_case(name))
        {
            return Err(format!("Duplicate U-Boot partition name: {name}"));
        }
        let (size, offset) = match range.split_once('@') {
            Some((size, offset)) => (size, parse_env_byte_count(offset)?),
            None => (range, next),
        };
        if offset < next {
            return Err(format!("Overlapping U-Boot partition: {name}"));
        }
        let sector_count = if size.trim() == "-" {
            grow = true;
            None
        } else {
            let bytes = parse_env_byte_count(size)?;
            if bytes == 0 {
                return Err(format!("U-Boot partition {name} has zero size"));
            }
            next = offset
                .checked_add(bytes)
                .ok_or_else(|| format!("U-Boot partition {name} range overflows"))?;
            Some(bytes / SECTOR_SIZE as u64)
        };
        partitions.push(GptPartition {
            name: name.into(),
            start_sector: offset / SECTOR_SIZE as u64,
            sector_count,
            unique_guid: None,
        });
    }
    Ok(partitions)
}

fn parse_env_byte_count(value: &str) -> Result<u64, String> {
    let value = value.trim();
    let (digits, multiplier) = match value.bytes().last() {
        Some(b'K' | b'k') => (&value[..value.len() - 1], 1u64 << 10),
        Some(b'M' | b'm') => (&value[..value.len() - 1], 1u64 << 20),
        Some(b'G' | b'g') => (&value[..value.len() - 1], 1u64 << 30),
        _ => (value, 1),
    };
    let parsed = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok()
    } else if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
        digits.parse::<u64>().ok()
    } else {
        None
    };
    let bytes = parsed
        .and_then(|number| number.checked_mul(multiplier))
        .ok_or_else(|| format!("Invalid or overflowing U-Boot byte count: {value}"))?;
    if bytes % SECTOR_SIZE as u64 != 0 {
        return Err(format!("U-Boot byte count is not sector-aligned: {value}"));
    }
    Ok(bytes)
}

/// Read Rockchip parameter entries such as `uuid:rootfs=614e0000-...`.
/// GPT stores the first three UUID fields as little-endian integers.
fn parse_parameter_partition_guids(
    text: &str,
) -> Result<std::collections::HashMap<String, [u8; 16]>, String> {
    let mut guids = std::collections::HashMap::new();

    for line in text.split(['\0', '\n', '\r']) {
        let Some((name, value)) = line
            .trim()
            .strip_prefix("uuid:")
            .and_then(|entry| entry.split_once('='))
        else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() || !name.is_ascii() {
            return Err(format!("Invalid GPT partition UUID name: {name}"));
        }
        guids.insert(name.to_ascii_lowercase(), parse_gpt_guid(value.trim())?);
    }

    Ok(guids)
}

fn parse_gpt_guid(value: &str) -> Result<[u8; 16], String> {
    let groups: Vec<_> = value.split('-').collect();
    let expected_lengths = [8, 4, 4, 4, 12];
    if groups.len() != expected_lengths.len()
        || groups
            .iter()
            .zip(expected_lengths)
            .any(|(group, length)| group.len() != length)
    {
        return Err(format!("Invalid GPT partition UUID: {value}"));
    }

    let first = u32::from_str_radix(groups[0], 16)
        .map_err(|_| format!("Invalid GPT partition UUID: {value}"))?;
    let second = u16::from_str_radix(groups[1], 16)
        .map_err(|_| format!("Invalid GPT partition UUID: {value}"))?;
    let third = u16::from_str_radix(groups[2], 16)
        .map_err(|_| format!("Invalid GPT partition UUID: {value}"))?;

    let mut guid = [0u8; 16];
    guid[0..4].copy_from_slice(&first.to_le_bytes());
    guid[4..6].copy_from_slice(&second.to_le_bytes());
    guid[6..8].copy_from_slice(&third.to_le_bytes());
    for (index, pair) in format!("{}{}", groups[3], groups[4])
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
    {
        let hex = std::str::from_utf8(pair)
            .map_err(|_| format!("Invalid GPT partition UUID: {value}"))?;
        guid[8 + index] = u8::from_str_radix(hex, 16)
            .map_err(|_| format!("Invalid GPT partition UUID: {value}"))?;
    }
    Ok(guid)
}

pub fn parse_sparse_header(data: &[u8]) -> Result<Option<SparseHeader>, String> {
    if data.len() < 4 || u32::from_le_bytes(data[..4].try_into().unwrap()) != SPARSE_MAGIC {
        return Ok(None);
    }
    if data.len() < 28 {
        return Err("Incomplete Android sparse header".to_string());
    }
    let major_version = u16::from_le_bytes(data[4..6].try_into().unwrap());
    let file_header_size = u16::from_le_bytes(data[8..10].try_into().unwrap()) as usize;
    let chunk_header_size = u16::from_le_bytes(data[10..12].try_into().unwrap()) as usize;
    let block_size = u64::from(u32::from_le_bytes(data[12..16].try_into().unwrap()));
    let total_blocks = u64::from(u32::from_le_bytes(data[16..20].try_into().unwrap()));
    let total_chunks = u32::from_le_bytes(data[20..24].try_into().unwrap());

    if major_version != 1 {
        return Err(format!(
            "Unsupported Android sparse major version: {major_version}"
        ));
    }
    if file_header_size < 28 || chunk_header_size < 12 {
        return Err("Invalid Android sparse header size".to_string());
    }
    if block_size == 0 || block_size % SECTOR_SIZE as u64 != 0 {
        return Err("Android sparse block size is not a multiple of 512".to_string());
    }
    if total_blocks == 0 || total_chunks == 0 {
        return Err("Android sparse image has no output blocks".to_string());
    }

    Ok(Some(SparseHeader {
        file_header_size,
        chunk_header_size,
        block_size,
        total_chunks,
        output_bytes: total_blocks
            .checked_mul(block_size)
            .ok_or_else(|| "Android sparse output size overflows".to_string())?,
    }))
}

pub fn parse_sparse_chunk_header(
    sparse: &SparseHeader,
    data: &[u8],
) -> Result<SparseChunk, String> {
    if data.len() < sparse.chunk_header_size {
        return Err("Incomplete Android sparse chunk header".to_string());
    }
    let chunk_type = u16::from_le_bytes(data[..2].try_into().unwrap());
    let block_count = u64::from(u32::from_le_bytes(data[4..8].try_into().unwrap()));
    let total_size = u64::from(u32::from_le_bytes(data[8..12].try_into().unwrap()));
    let output_bytes = block_count
        .checked_mul(sparse.block_size)
        .ok_or_else(|| "Android sparse chunk output size overflows".to_string())?;
    let header_size = sparse.chunk_header_size as u64;

    let (kind, expected_payload, output_bytes) = match chunk_type {
        0xcac1 => (SparseChunkKind::Raw, output_bytes, output_bytes),
        0xcac2 => (SparseChunkKind::Fill, 4, output_bytes),
        0xcac3 => (SparseChunkKind::DontCare, 0, output_bytes),
        0xcac4 => (SparseChunkKind::Crc32, 4, 0),
        _ => {
            return Err(format!(
                "Unsupported Android sparse chunk type: 0x{chunk_type:04x}"
            ))
        }
    };
    if total_size != header_size + expected_payload {
        return Err(format!(
            "Invalid Android sparse chunk size for 0x{chunk_type:04x}"
        ));
    }

    Ok(SparseChunk {
        kind,
        output_bytes,
        payload_bytes: expected_payload,
    })
}

pub fn build_gpt_tables(
    partitions: &[GptPartition],
    flash_sectors: u32,
) -> Result<GptTables, String> {
    let flash_sectors = u64::from(flash_sectors);
    if flash_sectors <= GPT_PRIMARY_SECTORS + GPT_BACKUP_SECTORS {
        return Err("Flash is too small for a GPT".to_string());
    }
    if partitions.len() > GPT_ENTRY_COUNT {
        return Err("GPT parameter has too many partitions".to_string());
    }

    let first_usable = GPT_PRIMARY_SECTORS;
    let last_usable = flash_sectors - GPT_BACKUP_SECTORS - 1;
    let mut resolved = Vec::with_capacity(partitions.len());
    for partition in partitions {
        let end_sector = match partition.sector_count {
            Some(count) if count > 0 => partition
                .start_sector
                .checked_add(count - 1)
                .ok_or_else(|| format!("GPT partition {} range overflows", partition.name))?,
            Some(_) => return Err(format!("GPT partition {} has zero size", partition.name)),
            None => last_usable,
        };
        if partition.start_sector < first_usable
            || end_sector > last_usable
            || end_sector < partition.start_sector
        {
            return Err(format!(
                "GPT partition {} is outside the usable flash range",
                partition.name
            ));
        }
        resolved.push((partition, end_sector));
    }
    let mut ranges: Vec<_> = resolved
        .iter()
        .map(|(partition, end_sector)| {
            (partition.start_sector, *end_sector, partition.name.as_str())
        })
        .collect();
    ranges.sort_unstable_by_key(|range| range.0);
    for pair in ranges.windows(2) {
        if pair[0].1 >= pair[1].0 {
            return Err(format!(
                "GPT partitions {} and {} overlap",
                pair[0].2, pair[1].2
            ));
        }
    }

    let mut entries = vec![0u8; GPT_ENTRY_SIZE * GPT_ENTRY_COUNT];
    for (index, (partition, end_sector)) in resolved.iter().enumerate() {
        let entry = &mut entries[index * GPT_ENTRY_SIZE..(index + 1) * GPT_ENTRY_SIZE];
        entry[..16].copy_from_slice(&BASIC_DATA_GUID);
        let mut unique_guid = [0u8; 16];
        unique_guid[0] = (index + 1) as u8;
        entry[16..32].copy_from_slice(&partition.unique_guid.unwrap_or(unique_guid));
        entry[32..40].copy_from_slice(&partition.start_sector.to_le_bytes());
        entry[40..48].copy_from_slice(&end_sector.to_le_bytes());
        for (offset, codepoint) in partition.name.encode_utf16().take(36).enumerate() {
            entry[56 + offset * 2..58 + offset * 2].copy_from_slice(&codepoint.to_le_bytes());
        }
    }
    let entries_crc = crc32(&entries);

    let mut primary = vec![0u8; GPT_PRIMARY_SECTORS as usize * SECTOR_SIZE];
    write_protective_mbr(&mut primary[..SECTOR_SIZE], flash_sectors);
    primary[SECTOR_SIZE..2 * SECTOR_SIZE].copy_from_slice(&gpt_header(
        1,
        flash_sectors - 1,
        2,
        first_usable,
        last_usable,
        entries_crc,
    ));
    primary[2 * SECTOR_SIZE..].copy_from_slice(&entries);

    let backup_start = flash_sectors - GPT_BACKUP_SECTORS;
    let mut backup = vec![0u8; GPT_BACKUP_SECTORS as usize * SECTOR_SIZE];
    backup[..entries.len()].copy_from_slice(&entries);
    backup[entries.len()..entries.len() + SECTOR_SIZE].copy_from_slice(&gpt_header(
        flash_sectors - 1,
        1,
        backup_start,
        first_usable,
        last_usable,
        entries_crc,
    ));

    Ok(GptTables {
        primary,
        backup_start_sector: u32::try_from(backup_start)
            .map_err(|_| "Flash exceeds the RockUSB LBA address range".to_string())?,
        backup,
    })
}

fn parse_hex_sector(value: &str) -> Result<u64, String> {
    u64::from_str_radix(value.trim_start_matches("0x"), 16)
        .map_err(|_| format!("Invalid GPT sector value: {value}"))
}

fn write_protective_mbr(mbr: &mut [u8], flash_sectors: u64) {
    mbr[446 + 4] = 0xee;
    mbr[446 + 8..446 + 12].copy_from_slice(&1u32.to_le_bytes());
    mbr[446 + 12..446 + 16].copy_from_slice(
        &u32::try_from(flash_sectors.saturating_sub(1))
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    mbr[510..512].copy_from_slice(&[0x55, 0xaa]);
}

fn gpt_header(
    current_lba: u64,
    backup_lba: u64,
    entries_lba: u64,
    first_usable: u64,
    last_usable: u64,
    entries_crc: u32,
) -> [u8; SECTOR_SIZE] {
    let mut header = [0u8; SECTOR_SIZE];
    header[..8].copy_from_slice(b"EFI PART");
    header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    header[12..16].copy_from_slice(&92u32.to_le_bytes());
    header[24..32].copy_from_slice(&current_lba.to_le_bytes());
    header[32..40].copy_from_slice(&backup_lba.to_le_bytes());
    header[40..48].copy_from_slice(&first_usable.to_le_bytes());
    header[48..56].copy_from_slice(&last_usable.to_le_bytes());
    header[56..72].copy_from_slice(&DISK_GUID);
    header[72..80].copy_from_slice(&entries_lba.to_le_bytes());
    header[80..84].copy_from_slice(&(GPT_ENTRY_COUNT as u32).to_le_bytes());
    header[84..88].copy_from_slice(&(GPT_ENTRY_SIZE as u32).to_le_bytes());
    header[88..92].copy_from_slice(&entries_crc.to_le_bytes());
    let header_crc = crc32(&header[..92]);
    header[16..20].copy_from_slice(&header_crc.to_le_bytes());
    header
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARAMETER: &[u8] = b"PARM\0TYPE: GPT\0CMDLINE:mtdparts=rk29xxnand:0x00002000@0x00002000(security),0x00002000@0x00004000(uboot),0x00014000@0x0000c800(boot),-@0x00020800(userdata:grow)\0";
    const PARAMETER_WITH_ROOTFS_UUID: &[u8] = b"PARM\0TYPE: GPT\0CMDLINE:mtdparts=rk29xxnand:0x00020000@0x00008000(boot),0x00c00000@0x00078000(rootfs)\nuuid:rootfs=614e0000-0000-4b53-8000-1d28000054a9\0";

    fn uboot_environment(variables: &[u8], size: usize) -> Vec<u8> {
        let mut data = vec![0; size];
        data[4..4 + variables.len()].copy_from_slice(variables);
        let checksum = crc32(&data[4..]);
        data[..4].copy_from_slice(&checksum.to_le_bytes());
        data
    }

    #[test]
    fn parses_uboot_env_byte_sizes_and_implicit_offsets_from_linkr_firmware() {
        let mut data = uboot_environment(
            b"blkdevparts=mmcblk0:32K(env),512K@32K(idblock),512K(uboot_a),512K(uboot_b),256K(misc),32M(boot_a),32M(boot_b),512M(system_a),512M(system_b),64M(userdata),1G(media),-(disk)\0sys_bootargs= rk_dm_root=1 rk_dma_heap_cma=96M\0sd_parts=mmcblk0:16K@512(env),512K@32K(idblock),4M(uboot)\0\0",
            32 * 1024,
        );
        // This CRC is taken from the real firmware environment, independently of
        // the fixture builder, including its 32 KiB zero padding.
        data[..4].copy_from_slice(&0x864a_a59du32.to_le_bytes());
        let partitions = parse_uboot_env_partitions(&data).unwrap().unwrap();
        assert_eq!(
            partitions
                .iter()
                .map(|part| (part.name.as_str(), part.start_sector, part.sector_count))
                .collect::<Vec<_>>(),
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
        assert!(partitions.iter().all(|part| part.unique_guid.is_none()));
    }

    #[test]
    fn parses_uboot_env_decimal_and_hex_bytes_with_explicit_gaps() {
        let data = uboot_environment(
            b"blkdevparts=mmcblk0:512@1024(first),0x400@0x1000(second)ro,2k(third),-(tail)\0\0",
            4096,
        );
        let partitions = parse_uboot_env_partitions(&data).unwrap().unwrap();
        assert_eq!(
            partitions
                .iter()
                .map(|part| (part.start_sector, part.sector_count))
                .collect::<Vec<_>>(),
            [(2, Some(1)), (8, Some(2)), (10, Some(4)), (14, None)]
        );
    }

    #[test]
    fn parses_uboot_env_mtdparts_byte_sizes_from_rv1106_spi_nand_firmware() {
        let mut data = uboot_environment(
            b"mtdparts=spi-nand0:256K(env),256K@256K(idblock),512K(uboot),4M(boot),30M(oem),10M(userdata),210M(rootfs)\0sys_bootargs= ubi.mtd=6 root=ubi0:rootfs rootfstype=ubifs rk_dma_heap_cma=66M\0sd_parts=mmcblk0:16K@512(env),512K@32K(idblock),4M(uboot)\0\0",
            256 * 1024,
        );
        data[..4].copy_from_slice(&0x7b64_e37cu32.to_le_bytes());
        let partitions = parse_uboot_env_partitions(&data).unwrap().unwrap();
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
    }

    #[test]
    fn uboot_env_probe_ignores_invalid_checksums_and_unrelated_variables() {
        let mut data = uboot_environment(b"blkdevparts=mmcblk0:32K(env),-(disk)\0\0", 4096);
        data[25] ^= 1;
        assert_eq!(parse_uboot_env_partitions(&data).unwrap(), None);
        assert_eq!(parse_uboot_env_partitions(&data[..3]).unwrap(), None);
        let data = uboot_environment(
            b"sd_parts=mmcblk0:16K@512(env),512K@32K(idblock),4M(uboot)\0bootargs=blkdevparts=mmcblk0:1G(wrong)\0\0",
            4096,
        );
        assert_eq!(parse_uboot_env_partitions(&data).unwrap(), None);
    }

    #[test]
    fn uboot_env_rejects_malformed_or_ambiguous_recognized_tables() {
        for variable in [
            "blkdevparts=mmcblk0:",
            "blkdevparts=:512(env)",
            "blkdevparts=mmcblk0:0(env)",
            "blkdevparts=mmcblk0:513(env)",
            "blkdevparts=mmcblk0:512@1(env)",
            "blkdevparts=mmcblk0:18446744073709551615G(env)",
            "blkdevparts=mmcblk0:512@0xfffffffffffffe00(env)",
            "blkdevparts=mmcblk0:-(disk),512(other)",
            "blkdevparts=mmcblk0:512(env),512@0(overlap)",
            "blkdevparts=mmcblk0:512(env),512(ENV)",
            "blkdevparts=mmcblk0:512(env);mmcblk1:512(other)",
            "blkdevparts=mmcblk0:512()",
            "blkdevparts=mmcblk0:512(env)garbage",
            "blkdevparts=mmcblk0:512(env),",
            "blkdevparts=mmcblk0:512(env)\0blkdevparts=mmcblk1:512(other)",
            "mtdparts=spi-nand0:256K(env)\0blkdevparts=mmcblk0:32K(env)",
            "blkdevparts=mmcblk0:32K(env)\0mtdparts=spi-nand0:256K(env)",
        ] {
            let data = uboot_environment(variable.as_bytes(), 4096);
            assert!(
                parse_uboot_env_partitions(&data).is_err(),
                "accepted {variable:?}"
            );
        }
        let variables = b"blkdevparts=mmcblk0:512(env)";
        let data = uboot_environment(variables, 4 + variables.len());
        assert!(parse_uboot_env_partitions(&data).is_err());
        let data = uboot_environment(b"blkdevparts=mmcblk0:512(env)\0", 4 + variables.len() + 1);
        assert!(parse_uboot_env_partitions(&data).is_err());
    }

    #[test]
    fn parses_gpt_partition_ranges_from_rockchip_parameter() {
        let partitions = parse_gpt_parameter(PARAMETER).unwrap().unwrap();

        assert_eq!(partitions[2].name, "boot");
        assert_eq!(partitions[2].start_sector, 0xc800);
        assert_eq!(partitions[2].sector_count, Some(0x14000));
        assert_eq!(partitions[3].name, "userdata");
        assert_eq!(partitions[3].sector_count, None);
    }

    #[test]
    fn ignores_binary_data_after_the_final_gpt_partition_entry() {
        let parameter = b"TYPE: GPT\0CMDLINE:mtdparts=rk29xxnand:0x00002000@0x00002000(security),-@0x007ed000(userdata:grow)\x0b\x42";
        let partitions = parse_gpt_parameter(parameter).unwrap().unwrap();

        assert_eq!(partitions.len(), 2);
        assert_eq!(partitions[1].name, "userdata");
        assert_eq!(partitions[1].start_sector, 0x007e_d000);
        assert_eq!(partitions[1].sector_count, None);
    }

    #[test]
    fn parses_legacy_parameter_partition_ranges_without_gpt_marker() {
        let parameter = b"PARM\0CMDLINE:mtdparts=rk29xxnand:0x00002000@0x00002000(uboot),0x00014000@0x0000c800(boot),-@0x00020800(rootfs)\0";
        let partitions = parse_parameter_partitions(parameter).unwrap().unwrap();

        assert_eq!(partitions[1].name, "boot");
        assert_eq!(partitions[1].start_sector, 0xc800);
        assert_eq!(partitions[2].sector_count, None);
    }

    #[test]
    fn parses_sdk_parameter_with_trailing_comments() {
        let parameter = b"FIRMWARE_VER: 1.0\nTYPE: GPT\nCMDLINE: mtdparts=:0x00002000@0x00004000(uboot),0x00002000@0x00006000(misc),0x00020000@0x00008000(boot),0x00040000@0x00028000(recovery),0x00010000@0x00068000(backup),0x06400000@0x00078000(rootfs),0x00040000@0x06478000(oem),-@0x064B8000(userdata:grow)\nuuid:rootfs=614e0000-0000-4b53-8000-1d28000054a9\nuuid:boot=7A3F0000-0000-446A-8000-702F00006273\n# default partition size\n# 4MB(uboot),4MB(misc),64MB(boot),128MB(recovery),32MB(backup),50GB(rootfs),128M(oem),-(userdata)\n";

        let partitions = parse_gpt_parameter(parameter).unwrap().unwrap();

        assert_eq!(partitions.len(), 8);
        assert_eq!(partitions[0].name, "uboot");
        assert_eq!(partitions[5].name, "rootfs");
        assert_eq!(partitions[7].name, "userdata");
        assert_eq!(partitions[7].sector_count, None);
        assert_eq!(
            partitions[5].unique_guid,
            Some([
                0x00, 0x00, 0x4e, 0x61, 0x00, 0x00, 0x53, 0x4b, 0x80, 0x00, 0x1d, 0x28, 0x00, 0x00,
                0x54, 0xa9,
            ])
        );
    }

    #[test]
    fn generated_gpt_contains_the_primary_header_and_named_partition() {
        let partitions = parse_gpt_parameter(PARAMETER).unwrap().unwrap();
        let tables = build_gpt_tables(&partitions, 0x0080_0000).unwrap();

        assert_eq!(&tables.primary[512..520], b"EFI PART");
        let boot_entry = 2 * 512 + 2 * 128;
        assert_eq!(
            u64::from_le_bytes(
                tables.primary[boot_entry + 32..boot_entry + 40]
                    .try_into()
                    .unwrap()
            ),
            0xc800
        );
        assert_eq!(
            u64::from_le_bytes(
                tables.primary[boot_entry + 40..boot_entry + 48]
                    .try_into()
                    .unwrap()
            ),
            0x207ff
        );
        assert_eq!(tables.backup_start_sector, 0x0080_0000 - 33);
    }

    #[test]
    fn generated_gpt_preserves_partition_uuid_from_parameter() {
        let partitions = parse_gpt_parameter(PARAMETER_WITH_ROOTFS_UUID)
            .unwrap()
            .unwrap();
        let tables = build_gpt_tables(&partitions, 0x0100_0000).unwrap();
        let rootfs_entry = 2 * SECTOR_SIZE + 128;

        assert_eq!(
            &tables.primary[rootfs_entry + 16..rootfs_entry + 32],
            &[
                0x00, 0x00, 0x4e, 0x61, 0x00, 0x00, 0x53, 0x4b, 0x80, 0x00, 0x1d, 0x28, 0x00, 0x00,
                0x54, 0xa9
            ]
        );
    }

    #[test]
    fn parm_payload_length_excludes_binary_data_after_final_uuid() {
        let payload = b"TYPE: GPT\0CMDLINE:mtdparts=rk29xxnand:0x00020000@0x00008000(boot),0x00c00000@0x00078000(rootfs)\nuuid:rootfs=614e0000-0000-4b53-8000-1d28000054a9";
        let mut parameter = b"PARM".to_vec();
        parameter.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        parameter.extend_from_slice(payload);
        parameter.extend_from_slice(&[0xd7, 0xbb, 0xf9, 0xa7]);

        let partitions = parse_gpt_parameter(&parameter).unwrap().unwrap();
        let rootfs = partitions
            .iter()
            .find(|partition| partition.name == "rootfs")
            .unwrap();

        assert_eq!(
            rootfs.unique_guid,
            Some([
                0x00, 0x00, 0x4e, 0x61, 0x00, 0x00, 0x53, 0x4b, 0x80, 0x00, 0x1d, 0x28, 0x00, 0x00,
                0x54, 0xa9,
            ])
        );
    }

    #[test]
    fn rejects_truncated_parm_payload() {
        let parameter = b"PARM\x20\x00\x00\x00TYPE: GPT";

        assert_eq!(
            parse_gpt_parameter(parameter).unwrap_err(),
            "Rockchip PARM payload length 32 exceeds available data (9)"
        );
    }

    #[test]
    fn grow_partition_ends_at_the_last_usable_gpt_sector() {
        let partitions = parse_gpt_parameter(PARAMETER).unwrap().unwrap();
        let tables = build_gpt_tables(&partitions, 0x0080_0000).unwrap();
        let userdata_entry = 2 * 512 + 3 * 128;

        assert_eq!(
            u64::from_le_bytes(
                tables.primary[userdata_entry + 32..userdata_entry + 40]
                    .try_into()
                    .unwrap()
            ),
            0x20800
        );
        assert_eq!(
            u64::from_le_bytes(
                tables.primary[userdata_entry + 40..userdata_entry + 48]
                    .try_into()
                    .unwrap()
            ),
            0x0080_0000 - 34
        );
    }

    #[test]
    fn gpt_builder_rejects_a_partition_that_exceeds_the_flash() {
        let partitions = parse_gpt_parameter(PARAMETER).unwrap().unwrap();

        assert!(build_gpt_tables(&partitions, 0x0002_0000).is_err());
    }

    #[test]
    fn parses_android_sparse_header_and_raw_chunk() {
        let mut header = [0u8; 28];
        header[..4].copy_from_slice(&0xed26_ff3au32.to_le_bytes());
        header[4..6].copy_from_slice(&1u16.to_le_bytes());
        header[8..10].copy_from_slice(&28u16.to_le_bytes());
        header[10..12].copy_from_slice(&12u16.to_le_bytes());
        header[12..16].copy_from_slice(&4096u32.to_le_bytes());
        header[16..20].copy_from_slice(&2u32.to_le_bytes());
        header[20..24].copy_from_slice(&1u32.to_le_bytes());
        let sparse = parse_sparse_header(&header).unwrap().unwrap();

        let mut chunk = [0u8; 12];
        chunk[..2].copy_from_slice(&0xcac1u16.to_le_bytes());
        chunk[4..8].copy_from_slice(&2u32.to_le_bytes());
        chunk[8..12].copy_from_slice(&(12u32 + 8192).to_le_bytes());
        let chunk = parse_sparse_chunk_header(&sparse, &chunk).unwrap();

        assert_eq!(sparse.output_bytes, 8192);
        assert_eq!(chunk.kind, SparseChunkKind::Raw);
        assert_eq!(chunk.output_bytes, 8192);
        assert_eq!(chunk.payload_bytes, 8192);
    }

    #[test]
    fn parses_sparse_fill_and_dont_care_chunks() {
        let sparse = SparseHeader {
            file_header_size: 28,
            chunk_header_size: 12,
            block_size: 4096,
            total_chunks: 2,
            output_bytes: 8192,
        };
        let mut fill = [0u8; 12];
        fill[..2].copy_from_slice(&0xcac2u16.to_le_bytes());
        fill[4..8].copy_from_slice(&1u32.to_le_bytes());
        fill[8..12].copy_from_slice(&16u32.to_le_bytes());
        let fill = parse_sparse_chunk_header(&sparse, &fill).unwrap();

        let mut dont_care = [0u8; 12];
        dont_care[..2].copy_from_slice(&0xcac3u16.to_le_bytes());
        dont_care[4..8].copy_from_slice(&1u32.to_le_bytes());
        dont_care[8..12].copy_from_slice(&12u32.to_le_bytes());
        let dont_care = parse_sparse_chunk_header(&sparse, &dont_care).unwrap();

        assert_eq!(fill.kind, SparseChunkKind::Fill);
        assert_eq!(fill.payload_bytes, 4);
        assert_eq!(dont_care.kind, SparseChunkKind::DontCare);
        assert_eq!(dont_care.output_bytes, 4096);
    }
}
