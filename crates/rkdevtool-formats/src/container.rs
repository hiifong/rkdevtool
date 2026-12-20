use crate::integrity::{Expected, FirmwareChecksum};
use crate::metadata::{detect_chip, rkfw_chip, rkfw_version, scan_loader_version};
use crate::rkaf::{recover_true_size, RkafHeader as UpdateHeader, UPDATE_HEADER_SIZE};
use crate::{read_exact_at, read_region, ByteSource, Error, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FirmwareInfo {
    pub format: String,
    pub chip_family: String,
    pub firmware_version: String,
    pub loader_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FirmwareEntry {
    pub name: String,
    pub path: String,
    pub source_offset: u64,
    pub source_length: u64,
    pub flash_offset_sectors: Option<u64>,
    pub flash_size_sectors: Option<u64>,
    /// SSFW directory entries identify storage by a Rockchip bit mask, not a USB index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_mask: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FirmwareIndex {
    pub info: FirmwareInfo,
    /// Wire code, never inferred from a human-facing product name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chip_code: Option<u32>,
    pub source_size: u64,
    /// Validated RKAF extent including its trailing CRC. Extraction must use
    /// the very same 64-bit bounds as inspection and flash planning.
    #[serde(skip)]
    pub rkaf_range: Option<std::ops::Range<u64>>,
    #[serde(skip)]
    pub checksum: Option<FirmwareChecksum>,
    pub entries: Vec<FirmwareEntry>,
    pub loader: Option<usize>,
}

fn field(data: &[u8]) -> String {
    String::from_utf8_lossy(data.split(|byte| *byte == 0).next().unwrap_or_default())
        .trim()
        .to_string()
}

pub fn is_loader_name(path: &str) -> bool {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    file.eq_ignore_ascii_case("MiniLoaderAll.bin") || file.eq_ignore_ascii_case("download.bin")
}

pub fn safe_member_path(path: &str) -> Result<String> {
    let path = path.replace('\\', "/");
    if path.starts_with('/') || path.contains(':') || path.split('/').any(|part| part == "..") {
        return Err(Error::new(format!("Unsafe firmware member path: {path}")));
    }
    let path = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>()
        .join("/");
    if path.is_empty() {
        return Err(Error::new("Empty firmware member path"));
    }
    Ok(path)
}

fn bounds(offset: u64, length: u64, end: u64) -> Result<()> {
    if offset
        .checked_add(length)
        .filter(|end_offset| *end_offset <= end)
        .is_none()
    {
        return Err(Error::new("Firmware member is outside its container"));
    }
    Ok(())
}

/// Build an index without extracting or allocating the firmware's image data.
pub async fn inspect(source: &mut (impl ByteSource + ?Sized)) -> Result<FirmwareIndex> {
    inspect_for_storage(source, None).await
}

/// Without a target, expose an SSFW package directory for inspection/extraction.
/// With one target, return just that firmware's entries in outer-file coordinates.
pub async fn inspect_for_storage(
    source: &mut (impl ByteSource + ?Sized),
    storage: Option<u32>,
) -> Result<FirmwareIndex> {
    let mut signature = [0; 4];
    read_exact_at(source, 0, &mut signature).await?;
    if &signature == b"SSFW" {
        return crate::ssfw::inspect(source, storage).await;
    }
    inspect_single(source, signature).await
}

pub(crate) async fn inspect_single(
    source: &mut (impl ByteSource + ?Sized),
    signature: [u8; 4],
) -> Result<FirmwareIndex> {
    let size = source.len();
    let mut info = FirmwareInfo {
        format: String::new(),
        chip_family: "Unknown".into(),
        firmware_version: "—".into(),
        loader_version: "—".into(),
    };
    let mut entries = Vec::new();
    let mut chip_code = None;
    let mut checksum = None;
    let (base, end) = match &signature {
        b"RKFW" => {
            let header = read_region(source, 0, 0x3d, 0x3d).await?;
            info.format = "RKFW".into();
            info.firmware_version = rkfw_version(&header);
            chip_code = target_chip(&header);
            let boot_offset = u64::from(u32::from_le_bytes(header[0x19..0x1d].try_into().unwrap()));
            let boot_size = u64::from(u32::from_le_bytes(header[0x1d..0x21].try_into().unwrap()));
            bounds(boot_offset, boot_size, size)?;
            if boot_size > 0 {
                entries.push(FirmwareEntry {
                    name: "loader".into(),
                    path: "BOOT".into(),
                    source_offset: boot_offset,
                    source_length: boot_size,
                    flash_offset_sectors: None,
                    flash_size_sectors: None,
                    storage_mask: None,
                });
            }
            let offset = u64::from(u32::from_le_bytes(header[0x21..0x25].try_into().unwrap()));
            if offset < header.len() as u64
                || (boot_size != 0
                    && (boot_offset < header.len() as u64 || boot_offset + boot_size > offset))
            {
                return Err(Error::new("RKFW Loader or payload overlaps another region"));
            }
            let stored_size = u32::from_le_bytes(header[0x25..0x29].try_into().unwrap());
            let available = size
                .checked_sub(offset)
                .ok_or_else(|| Error::new("RKFW embedded offset is out of range"))?;
            let length = if &header[0x37..0x39] == b"HI" {
                let high = u32::from_le_bytes(header[0x39..0x3d].try_into().unwrap());
                (u64::from(high) << 32) | u64::from(stored_size)
            } else {
                recover_true_size(stored_size, available)
            };
            bounds(offset, length, size)?;
            if available - length == 32 {
                let mut tail = [0; 32];
                read_exact_at(source, size - 32, &mut tail).await?;
                if !tail.iter().all(u8::is_ascii_hexdigit) {
                    return Err(Error::new("Invalid RKFW MD5 trailer"));
                }
                checksum = Some(FirmwareChecksum {
                    range: 0..size - 32,
                    expected: Expected::Rkfw(tail),
                });
            }
            (offset, offset + length)
        }
        b"RKAF" => {
            info.format = "RKAF".into();
            (0, size)
        }
        _ => {
            let boot = read_region(source, 0, size.min(102), 102).await?;
            let valid = boot.len() == 102
                && rkdevtool_rockfile::boot::RkBootHeader::from_bytes(
                    boot.as_slice().try_into().unwrap(),
                )
                .is_some();
            if !valid {
                return Err(Error::new(
                    "Unsupported firmware format (RKFW, RKAF, SSFW or Rockchip Loader required)",
                ));
            }
            info.format = "Loader".into();
            let sample = read_region(source, 0, size.min(4 * 1024 * 1024), 4 * 1024 * 1024).await?;
            info.loader_version = scan_loader_version(&sample).unwrap_or_else(|| "—".into());
            info.chip_family = detect_chip(&sample).unwrap_or_else(|| "Unknown".into());
            entries.push(FirmwareEntry {
                name: "loader".into(),
                path: "MiniLoaderAll.bin".into(),
                source_offset: 0,
                source_length: size,
                flash_offset_sectors: None,
                flash_size_sectors: None,
                storage_mask: None,
            });
            return Ok(FirmwareIndex {
                info,
                chip_code: target_chip(&boot),
                source_size: size,
                rkaf_range: None,
                checksum: None,
                entries,
                loader: Some(0),
            });
        }
    };
    if end
        .checked_sub(base)
        .filter(|size| *size >= (UPDATE_HEADER_SIZE + 4) as u64)
        .is_none()
    {
        return Err(Error::new(
            "RKAF container is too short for its header and CRC",
        ));
    }
    let header_bytes =
        read_region(source, base, UPDATE_HEADER_SIZE as u64, UPDATE_HEADER_SIZE).await?;
    let header = UpdateHeader::decode(&header_bytes)
        .map_err(|error| Error::new(format!("Invalid RKAF header: {error}")))?;
    if header.magic != *b"RKAF" {
        return Err(Error::new("RKFW embedded payload is not RKAF"));
    }
    let manufacturer = field(&header.manufacturer);
    let model = field(&header.model);
    let identity = [&model, &manufacturer]
        .into_iter()
        .find(|value| !value.is_empty() && !value.eq_ignore_ascii_case("unknown"))
        .cloned();
    info.chip_family = identity.clone().unwrap_or_else(|| "Unknown".into());
    if info.format == "RKAF" {
        info.firmware_version = if header.version > 0 {
            format!(
                "{}.{}.{}",
                (header.version >> 16) & 0xff,
                (header.version >> 8) & 0xff,
                header.version & 0xff
            )
        } else {
            model
        };
    }
    let mut container_end = end
        .checked_sub(base + 4)
        .ok_or_else(|| Error::new("Truncated RKAF container"))?;
    if header.model[29] == b'H' && header.model[..29].contains(&0) {
        let high = u32::from_le_bytes(header.model[30..34].try_into().unwrap());
        let declared = (u64::from(high) << 32) | u64::from(header.length);
        if declared < UPDATE_HEADER_SIZE as u64 || declared > container_end {
            return Err(Error::new("Extended RKAF length is outside its container"));
        }
        container_end = declared;
    } else if header.length != 0 {
        let declared = recover_true_size(header.length, container_end);
        if declared < UPDATE_HEADER_SIZE as u64 || declared > container_end {
            return Err(Error::new("RKAF length is outside its container"));
        }
        container_end = declared;
    }
    if checksum.is_none() {
        let mut crc = [0; 4];
        read_exact_at(source, base + container_end, &mut crc).await?;
        let expected = u32::from_le_bytes(crc);
        // Older unpacked/repacked RKAF images may leave a zero CRC placeholder.
        if expected != 0 {
            checksum = Some(FirmwareChecksum {
                range: base..base + container_end,
                expected: Expected::Rkaf(expected),
            });
        }
    }
    let layouts = recover_layout(&header, container_end)?;
    for (part, (offset, length)) in header
        .parts
        .iter()
        .take(header.num_parts as usize)
        .zip(layouts)
    {
        let path = field(&part.full_path);
        if path.is_empty() || path == "SELF" || path == "RESERVED" || offset == 0 {
            continue;
        }
        let path = safe_member_path(&path)?;
        let name = field(&part.name);
        entries.push(FirmwareEntry {
            name: if name.is_empty() { path.clone() } else { name },
            path,
            source_offset: base + offset,
            source_length: length,
            flash_offset_sectors: (part.flash_offset != u32::MAX)
                .then_some(u64::from(part.flash_offset)),
            flash_size_sectors: (!matches!(part.flash_size, 0 | u32::MAX))
                .then_some(u64::from(part.flash_size)),
            storage_mask: None,
        });
    }
    // The RKFW boot region is authoritative even when the RKAF contains another Loader.
    let loader = entries
        .iter()
        .position(|e| e.path == "BOOT" && e.name == "loader")
        .or_else(|| entries.iter().position(|e| is_loader_name(&e.path)));
    if let Some(index) = loader {
        let entry = &entries[index];
        let sample = read_region(
            source,
            entry.source_offset,
            entry.source_length.min(4 * 1024 * 1024),
            4 * 1024 * 1024,
        )
        .await?;
        info.loader_version = scan_loader_version(&sample).unwrap_or_else(|| "—".into());
        if matches!(sample.get(..4), Some(b"BOOT" | b"LDR ")) {
            if let Some(loader_chip) = target_chip(&sample) {
                if chip_code.is_some_and(|chip| !chip_codes_match(chip, loader_chip)) {
                    return Err(Error::new(
                        "RKFW chip code conflicts with the selected Loader",
                    ));
                }
                chip_code.get_or_insert(loader_chip);
            }
        }
        if identity.is_none() {
            info.chip_family = detect_chip(&sample).unwrap_or_else(|| "Unknown".into());
        }
    }
    if info.chip_family == "Unknown" {
        if let Some(code) = chip_code {
            info.chip_family = rkfw_chip(code as u8, identity.is_none());
        }
    }
    Ok(FirmwareIndex {
        info,
        chip_code,
        source_size: size,
        rkaf_range: Some(base..end),
        checksum,
        entries,
        loader,
    })
}

/// Match the legacy RKFW chip enum and the wire code used by recent Loaders.
pub fn chip_codes_match(left: u32, right: u32) -> bool {
    fn canonical(value: u32) -> u32 {
        // Earlier RKFW headers used a device enum instead of the four-byte SoC code.
        match &value.to_be_bytes() {
            b"RK27" => 0x10,
            b"273A" => 0x11,
            b"RK28" => 0x20,
            b"281X" => 0x21,
            b"282B" => 0x22,
            b"290X" => 0x50,
            b"292X" => 0x51,
            b"300A" => 0x60,
            b"310A" => 0x61,
            b"310B" => 0x70,
            b"320A" => 0x80,
            b"262C" => 0x31,
            b"nano" => 0x30,
            b"NORC" => 0x40,
            _ => value,
        }
    }
    canonical(left) == canonical(right)
}

fn target_chip(header: &[u8]) -> Option<u32> {
    let code = u32::from_le_bytes(*header.get(0x15..)?.first_chunk()?);
    (code != 0 && code != u32::MAX).then_some(code)
}

fn recover_layout(header: &UpdateHeader, container_end: u64) -> Result<Vec<(u64, u64)>> {
    let mut layouts = Vec::new();
    let mut known = Vec::new();
    let mut previous_end = 0u64;
    for part in header.parts.iter().take(header.num_parts as usize) {
        let explicit = part.extended_offset();
        let raw = explicit.unwrap_or_else(|| u64::from(part.part_offset));
        // A 32-bit offset wraps to zero at the exact 4 GiB boundary. Old
        // packers omit the high word, even for aliases of that member.
        if raw == 0
            && (explicit.is_some()
                || previous_end < 1u64 << 32
                || (part.part_byte_count == 0 && part.padded_size == 0)
                || matches!(field(&part.full_path).as_str(), "" | "SELF" | "RESERVED"))
        {
            layouts.push((0, u64::from(part.part_byte_count)));
            continue;
        }
        let padded = u64::from(part.padded_size) * 2048;
        let length = if let Some(length) = part.extended_length() {
            length
        } else if padded == 0 {
            u64::from(part.part_byte_count)
        } else {
            recover_true_size(part.part_byte_count, padded)
        };
        if padded != 0 && length > padded {
            return Err(Error::new("RKAF member exceeds its padded allocation"));
        }
        if let Some((_, _, offset, previous_length)) = known
            .iter()
            .find(|(stored, path, _, _)| *stored == part.part_offset && *path == part.full_path)
        {
            if length != *previous_length {
                return Err(Error::new("Conflicting RKAF alias lengths"));
            }
            layouts.push((*offset, length));
            continue;
        }
        if raw == 0 && !previous_end.is_multiple_of(1u64 << 32) {
            return Err(Error::new("Ambiguous zero RKAF member offset"));
        }
        let allocation = if padded == 0 {
            length
                .checked_add(2047)
                .ok_or_else(|| Error::new("RKAF allocation overflows"))?
                / 2048
                * 2048
        } else {
            padded
        };
        let offset = if explicit.is_none() && raw < previous_end {
            (previous_end - raw)
                .div_ceil(1u64 << 32)
                .checked_mul(1u64 << 32)
                .and_then(|high| high.checked_add(raw))
                .ok_or_else(|| Error::new("RKAF offset overflows"))?
        } else {
            raw
        };
        if offset < UPDATE_HEADER_SIZE as u64 {
            return Err(Error::new("RKAF member overlaps its header"));
        }
        bounds(offset, length, container_end)?;
        if known
            .iter()
            .any(|(_, _, start, bytes)| offset < start + bytes && *start < offset + length)
        {
            return Err(Error::new("RKAF member payloads overlap"));
        }
        previous_end = previous_end.max(
            offset
                .checked_add(allocation)
                .ok_or_else(|| Error::new("RKAF allocation overflows"))?,
        );
        known.push((part.part_offset, part.full_path, offset, length));
        layouts.push((offset, length));
    }
    Ok(layouts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rkaf::RkafPart;
    use futures::executor::block_on;

    /// Only header/metadata intervals exist in memory, even for a multi-GiB image.
    struct VirtualSource {
        size: u64,
        regions: Vec<(u64, Vec<u8>)>,
        reads: Vec<(u64, usize)>,
    }

    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    impl ByteSource for VirtualSource {
        fn len(&self) -> u64 {
            self.size
        }
        async fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
            let count = (self.size.saturating_sub(offset)).min(buffer.len() as u64) as usize;
            buffer[..count].fill(0);
            for (start, bytes) in &self.regions {
                let first = offset.max(*start);
                let last = (offset + count as u64).min(*start + bytes.len() as u64);
                if first < last {
                    buffer[(first - offset) as usize..(last - offset) as usize]
                        .copy_from_slice(&bytes[(first - start) as usize..(last - start) as usize]);
                }
            }
            self.reads.push((offset, count));
            Ok(count)
        }
    }

    fn member(name: &str, offset: u64, length: u64) -> RkafPart {
        let mut part = RkafPart::default();
        part.name[..name.len()].copy_from_slice(name.as_bytes());
        part.full_path[..name.len()].copy_from_slice(name.as_bytes());
        part.part_offset = offset as u32;
        part.part_byte_count = length as u32;
        part.padded_size = length.div_ceil(2048) as u32;
        part.flash_offset = 0x4000;
        part
    }

    #[test]
    fn rejects_unsafe_member_names() {
        for path in [
            "../boot.img",
            "/boot.img",
            "C:\\boot.img",
            "Image/../../boot.img",
        ] {
            assert!(safe_member_path(path).is_err());
        }
    }
    #[test]
    fn rkfw_outer_loader_and_its_version_precede_inner_loader_and_ddr_text() {
        block_on(async {
            let mut rkfw = vec![0; 2048];
            rkfw[..4].copy_from_slice(b"RKFW");
            for (pos, value) in [(0x19, 102u32), (0x1d, 256), (0x21, 2048), (0x25, 4100)] {
                rkfw[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
            }
            rkfw[102..108].copy_from_slice(b"LDR \x66\0");
            rkfw[108..112].copy_from_slice(&0x164u32.to_le_bytes());
            rkfw[220..225].copy_from_slice(b"v1.09");
            let mut header = UpdateHeader::default();
            header.num_parts = 1;
            header.parts[0] = member("download.bin", 2048, 102);
            header.length = 4096;
            rkfw.extend_from_slice(&header.encode().unwrap());
            rkfw.resize(6148, 0);
            let mut file = crate::MemorySource(rkfw);
            let index = inspect(&mut file).await.unwrap();
            assert_eq!(index.loader, Some(0));
            assert_eq!(index.info.loader_version, "1.100");
            file.0[21..25].copy_from_slice(&0x20u32.to_le_bytes());
            file.0[123..127].copy_from_slice(b"82KR");
            assert!(inspect(&mut file).await.is_ok());
            file.0[123..127].copy_from_slice(b"6753");
            assert!(inspect(&mut file)
                .await
                .unwrap_err()
                .message
                .contains("chip"));
        });
    }

    #[test]
    fn paths_and_loader_names_are_portable() {
        assert_eq!(
            safe_member_path("Image\\boot.img").unwrap(),
            "Image/boot.img"
        );
        assert!(is_loader_name("Image/download.bin"));
    }

    #[test]
    fn explicit_high_words_override_inferred_layout_and_must_fit() {
        let mut header = UpdateHeader::default();
        header.num_parts = 2;
        let four = 1u64 << 32;
        header.parts[0] = member("rootfs.img", 2048, 512);
        header.parts[0].padded_size = 0;
        header.parts[0].full_path[55..].copy_from_slice(b"H\x01\0\0\0");
        header.parts[1] = member("oem.img", 0, 512);
        header.parts[1].full_path[50..55].copy_from_slice(b"H\x02\0\0\0");
        let end = 2 * four + 2048;
        assert_eq!(
            recover_layout(&header, end).unwrap(),
            [(2048, four + 512), (2 * four, 512)]
        );
        header.parts[1].full_path[51] = 3;
        assert!(recover_layout(&header, end).is_err());
        header.parts[0].padded_size = 1;
        assert!(recover_layout(&header, end)
            .unwrap_err()
            .message
            .contains("allocation"));
    }

    #[test]
    fn extended_header_lengths_are_authoritative_and_confined() {
        block_on(async {
            let mut outer = vec![0; 102];
            outer[..4].copy_from_slice(b"RKFW");
            outer[0x21..0x25].copy_from_slice(&102u32.to_le_bytes());
            outer[0x25..0x29].copy_from_slice(&4100u32.to_le_bytes());
            outer[0x37..0x39].copy_from_slice(b"HI");
            let mut inner = UpdateHeader::default();
            inner.length = 4096;
            inner.model[29] = b'H';
            inner.num_parts = 1;
            inner.parts[0] = member("boot.img", 2048, 512);
            let mut source = VirtualSource {
                size: (1u64 << 32) + 4202,
                regions: vec![(0, outer), (102, inner.encode().unwrap().to_vec())],
                reads: vec![],
            };
            let small = inspect(&mut source).await.unwrap();
            assert_eq!(small.rkaf_range, Some(102..4202));
            source.regions[1].1[38] = 1;
            assert!(inspect(&mut source).await.is_err());
            source.regions[0].1[0x39] = 1;
            let large = inspect(&mut source).await.unwrap();
            assert_eq!(large.rkaf_range, Some(102..source.size));
            source.regions[0].1[0x39] = 2;
            assert!(inspect(&mut source).await.is_err());
        });
    }

    #[test]
    fn rkaf_rejects_conflicting_alias_lengths_and_explicit_overlaps() {
        let mut header = UpdateHeader::default();
        header.num_parts = 2;
        header.parts[0] = member("rootfs.img", 2048, 2048);
        header.parts[1] = member("rootfs.img", 2048, 512);
        assert!(recover_layout(&header, 8192).is_err());
        header.parts[1] = member("misc.img", 3072, 1024);
        header.parts[1].full_path[50] = b'H';
        assert!(recover_layout(&header, 8192).is_err());
    }

    #[test]
    fn legacy_rkaf_member_at_exact_four_gib_boundary_is_not_a_placeholder() {
        block_on(async {
            let boundary = 1u64 << 32;
            let mut header = UpdateHeader::default();
            header.num_parts = 4;
            header.length = 2048;
            header.parts[0] = member("rootfs.img", 2048, boundary - 2048);
            header.parts[1] = member("RESERVED", 0, 0);
            header.parts[2] = member("oem.img", boundary, 512);
            header.parts[3] = header.parts[2];
            let mut source = VirtualSource {
                size: boundary + 2048 + 4,
                regions: vec![(0, header.encode().unwrap().to_vec())],
                reads: vec![],
            };
            let index = inspect(&mut source).await.unwrap();
            assert_eq!(index.entries.len(), 3);
            for entry in &index.entries[1..] {
                assert_eq!((entry.source_offset, entry.source_length), (boundary, 512));
            }
            source.size = boundary + 4;
            assert!(inspect(&mut source).await.is_err());
        });
    }

    #[test]
    fn indexes_large_rkaf_offsets_and_duplicate_aliases_without_reading_payloads() {
        block_on(async {
            let rootfs_size = 5u64 * 1024 * 1024 * 1024;
            let oem_offset = 2048 + rootfs_size;
            let userdata_offset = oem_offset + 4096;
            let size = userdata_offset + 2048 + 4;
            let mut header = UpdateHeader::default();
            header.num_parts = 4;
            header.length = (size - 4) as u32;
            header.parts[0] = member("rootfs.img", 2048, rootfs_size);
            header.parts[1] = member("oem.img", oem_offset, 4096);
            header.parts[2] = header.parts[0];
            header.parts[3] = member("userdata.img", userdata_offset, 512);
            let mut source = VirtualSource {
                size,
                regions: vec![(0, header.encode().unwrap().to_vec())],
                reads: Vec::new(),
            };
            let index = inspect(&mut source).await.unwrap();
            assert_eq!(
                index
                    .entries
                    .iter()
                    .map(|entry| (entry.source_offset, entry.source_length))
                    .collect::<Vec<_>>(),
                [
                    (2048, rootfs_size),
                    (oem_offset, 4096),
                    (2048, rootfs_size),
                    (userdata_offset, 512)
                ]
            );
            assert!(index.entries[1].source_offset > u64::from(u32::MAX));
            assert_eq!(source.reads, [(0, 4), (0, 2048), (source.size - 4, 4)]);
        });
    }

    #[test]
    fn indexes_large_embedded_rkaf_and_loader_metadata_with_an_rkfw_md5_tail() {
        block_on(async {
            let base = 0x1000u64;
            let rootfs_size = 5u64 * 1024 * 1024 * 1024;
            let loader_offset = 2048 + rootfs_size;
            let embedded_size = loader_offset + 2048 + 4;
            let size = base + embedded_size + 32;
            let mut header = UpdateHeader::default();
            header.num_parts = 2;
            header.length = (embedded_size - 4) as u32;
            header.model[..6].copy_from_slice(b"RK3506");
            header.parts[0] = member("rootfs.img", 2048, rootfs_size);
            header.parts[1] = member("download.bin", loader_offset, 102);
            let mut rkfw = vec![0; 0x29];
            rkfw[..4].copy_from_slice(b"RKFW");
            rkfw[0x21..0x25].copy_from_slice(&(base as u32).to_le_bytes());
            rkfw[0x25..0x29].copy_from_slice(&(embedded_size as u32).to_le_bytes());
            let mut source = VirtualSource {
                size,
                regions: vec![
                    (0, rkfw),
                    (base, header.encode().unwrap().to_vec()),
                    (size - 32, b"0123456789abcdef0123456789ABCDEF".to_vec()),
                ],
                reads: Vec::new(),
            };
            let index = inspect(&mut source).await.unwrap();
            assert_eq!(index.info.format, "RKFW");
            assert_eq!(index.info.chip_family, "RK3506");
            assert_eq!(index.source_size, size);
            assert_eq!(index.loader, Some(1));
            assert_eq!(index.entries[0].source_length, rootfs_size);
            assert_eq!(index.entries[1].source_offset, base + loader_offset);
            assert_eq!(index.entries[1].source_length, 102);
            assert!(source.reads.iter().all(|(_, count)| *count <= 2048));
            assert!(source.reads.iter().map(|(_, count)| count).sum::<usize>() < 4096);
        });
    }

    #[test]
    fn wrapped_member_cannot_escape_the_embedded_container_into_the_md5_tail() {
        block_on(async {
            let base = 0x1000u64;
            let rootfs_size = 5u64 * 1024 * 1024 * 1024;
            let tail_offset = 2048 + rootfs_size;
            let embedded_size = tail_offset + 4;
            let size = base + embedded_size + 32;
            let mut header = UpdateHeader::default();
            header.num_parts = 2;
            header.parts[0] = member("rootfs.img", 2048, rootfs_size);
            header.parts[1] = member("tail.img", tail_offset, 32);
            let mut rkfw = vec![0; 0x29];
            rkfw[..4].copy_from_slice(b"RKFW");
            rkfw[0x21..0x25].copy_from_slice(&(base as u32).to_le_bytes());
            rkfw[0x25..0x29].copy_from_slice(&(embedded_size as u32).to_le_bytes());
            let mut source = VirtualSource {
                size,
                regions: vec![
                    (0, rkfw),
                    (base, header.encode().unwrap().to_vec()),
                    (size - 32, vec![b'a'; 32]),
                ],
                reads: Vec::new(),
            };
            assert!(inspect(&mut source)
                .await
                .unwrap_err()
                .to_string()
                .contains("outside its container"));
        });
    }
}
