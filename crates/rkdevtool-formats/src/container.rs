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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FirmwareIndex {
    pub info: FirmwareInfo,
    pub source_size: u64,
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
    let mut signature = [0; 4];
    read_exact_at(source, 0, &mut signature).await?;
    let size = source.len();
    let mut info = FirmwareInfo {
        format: String::new(),
        chip_family: "Unknown".into(),
        firmware_version: "—".into(),
        loader_version: "—".into(),
    };
    let mut entries = Vec::new();
    let mut rkfw_chip_code = None;
    let (base, end) = match &signature {
        b"RKFW" => {
            let header = read_region(source, 0, 0x29, 0x29).await?;
            info.format = "RKFW".into();
            info.firmware_version = rkfw_version(&header);
            rkfw_chip_code = Some(header[0x15]);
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
                });
            }
            let offset = u64::from(u32::from_le_bytes(header[0x21..0x25].try_into().unwrap()));
            let stored_size = u32::from_le_bytes(header[0x25..0x29].try_into().unwrap());
            let mut end = size;
            if size >= 32 && offset <= size - 32 {
                let tail = read_region(source, size - 32, 32, 32).await?;
                if tail.iter().all(u8::is_ascii_hexdigit) {
                    end -= 32;
                }
            }
            let available = end
                .checked_sub(offset)
                .ok_or_else(|| Error::new("RKFW embedded offset is out of range"))?;
            let length = recover_true_size(stored_size, available);
            bounds(offset, length, end)?;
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
                    "Unsupported firmware format (RKFW, RKAF or Rockchip Loader required)",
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
            });
            return Ok(FirmwareIndex {
                info,
                source_size: size,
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
    let container_end = end
        .checked_sub(base + 4)
        .ok_or_else(|| Error::new("Truncated RKAF container"))?;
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
            flash_size_sectors: (part.flash_size != 0).then_some(u64::from(part.flash_size)),
        });
    }
    let loader = entries
        .iter()
        .position(|entry| is_loader_name(&entry.path))
        .or_else(|| entries.iter().position(|entry| entry.path == "BOOT"));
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
        if identity.is_none() {
            info.chip_family = detect_chip(&sample).unwrap_or_else(|| "Unknown".into());
        }
    }
    if info.chip_family == "Unknown" {
        if let Some(boot) = entries.iter().find(|entry| entry.path == "BOOT") {
            let sample = read_region(
                source,
                boot.source_offset,
                boot.source_length.min(4 * 1024 * 1024),
                4 * 1024 * 1024,
            )
            .await?;
            info.chip_family = detect_chip(&sample).unwrap_or_else(|| "Unknown".into());
            if info.loader_version == "—" {
                info.loader_version = scan_loader_version(&sample).unwrap_or_else(|| "—".into());
            }
        }
        if info.chip_family == "Unknown" {
            if let Some(code) = rkfw_chip_code {
                info.chip_family = rkfw_chip(code, identity.is_none());
            }
        }
    }
    Ok(FirmwareIndex {
        info,
        source_size: size,
        entries,
        loader,
    })
}

fn recover_layout(header: &UpdateHeader, container_end: u64) -> Result<Vec<(u64, u64)>> {
    let mut layouts = Vec::new();
    let mut known = Vec::new();
    let mut previous_end = 0u64;
    for part in header.parts.iter().take(header.num_parts as usize) {
        let raw = u64::from(part.part_offset);
        if raw == 0 {
            layouts.push((0, u64::from(part.part_byte_count)));
            continue;
        }
        if let Some((_, _, offset, length)) = known
            .iter()
            .find(|(stored, path, _, _)| *stored == part.part_offset && *path == part.full_path)
        {
            layouts.push((*offset, *length));
            continue;
        }
        let padded = u64::from(part.padded_size) * 2048;
        let length = if padded == 0 {
            u64::from(part.part_byte_count)
        } else {
            recover_true_size(part.part_byte_count, padded)
        };
        if padded != 0 && length > padded {
            return Err(Error::new("RKAF member exceeds its padded allocation"));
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
        let offset = if raw < previous_end {
            raw.checked_add((previous_end - raw).div_ceil(1u64 << 32) * (1u64 << 32))
                .ok_or_else(|| Error::new("RKAF offset overflows"))?
        } else {
            raw
        };
        bounds(offset, length, container_end)?;
        previous_end = offset
            .checked_add(allocation)
            .ok_or_else(|| Error::new("RKAF allocation overflows"))?;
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
    fn paths_and_loader_names_are_portable() {
        assert_eq!(
            safe_member_path("Image\\boot.img").unwrap(),
            "Image/boot.img"
        );
        assert!(is_loader_name("Image/download.bin"));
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
            assert_eq!(source.reads, [(0, 4), (0, 2048)]);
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
