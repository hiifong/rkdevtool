//! Read-only planning for host-attached block media. This module never opens a
//! device or writes bytes; native adapters execute the fully checked ranges.
use crate::{Error, ErrorCode, Result};
use rkdevtool_formats::{self as formats, read_exact_at, read_region, ByteSource};

const SECTOR: u64 = 512;
const METADATA_LIMIT: usize = 4 * 1024 * 1024;
const LOADER_LIMIT: usize = 16 * 1024 * 1024;
const RANGE_LIMIT: usize = 1_000_000;

#[derive(Debug, Clone)]
pub enum DiskWriteContent {
    /// `length` excludes sector padding. The executor must zero-fill the rest
    /// of the enclosing range rather than read into the next firmware member.
    Source {
        offset: u64,
        length: u64,
    },
    Bytes(Vec<u8>),
    Fill([u8; 4]),
}

#[derive(Debug, Clone)]
pub struct DiskWriteRange {
    pub name: String,
    pub target_offset: u64,
    pub length: u64,
    pub content: DiskWriteContent,
}

#[derive(Debug, Clone)]
pub struct DiskImagePlan {
    pub format: String,
    pub checksum: Option<formats::FirmwareChecksum>,
    pub source_bytes: u64,
    pub target_bytes: u64,
    pub write_bytes: u64,
    pub ranges: Vec<DiskWriteRange>,
    pub warnings: Vec<String>,
}

/// Plan a whole-disk image or a block-storage Rockchip update package. Rockchip
/// packages are laid out using their partition metadata, never copied verbatim
/// over the disk's first sectors. A larger target does not resize filesystems.
pub async fn prepare_disk_image(
    source: &mut dyn ByteSource,
    target_bytes: u64,
    logical_block_size: u32,
) -> Result<DiskImagePlan> {
    let block = u64::from(logical_block_size);
    if !(512..=65536).contains(&logical_block_size)
        || !logical_block_size.is_power_of_two()
        || target_bytes == 0
        || !target_bytes.is_multiple_of(block)
    {
        return Err(Error::invalid(
            "Disk capacity or logical block size is invalid",
        ));
    }
    if source.len() < 4 {
        return Err(Error::invalid(
            "A disk image must contain at least one 512-byte sector",
        ));
    }
    let mut header = [0; 512];
    let sample = source.len().min(header.len() as u64) as usize;
    read_exact_at(source, 0, &mut header[..sample]).await?;
    if header.starts_with(b"SSFW") {
        return Err(unsupported(
            "Extract the intended SSFW storage firmware before writing a host disk",
        ));
    }
    let mut plan = if matches!(&header[..4], b"RKFW" | b"RKAF") {
        if logical_block_size != 512 {
            return Err(unsupported(
                "Rockchip update packages require a disk with 512-byte logical sectors",
            ));
        }
        prepare_rockchip(source, target_bytes).await?
    } else {
        let length = source.len();
        if crate::media::flash_filesystem(source, 0, length)
            .await?
            .is_some()
            || header.starts_with(b"BOOT")
            || header.starts_with(b"LDR ")
            || header.starts_with(&[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00])
            || header.starts_with(&[0x1f, 0x8b])
            || header.starts_with(b"PK\x03\x04")
            || header.starts_with(b"PK\x05\x06")
            || header.starts_with(b"7z\xbc\xaf\x27\x1c")
            || header.starts_with(b"BZh")
            || header.starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
            || (header[510..512] != [0x55, 0xaa] && &header[257..262] == b"ustar")
        {
            return Err(unsupported(
                "Input is a Loader, NAND filesystem or compressed archive, not a decompressed disk image",
            ));
        }
        let mut plan = DiskImagePlan {
            format: "raw".into(),
            checksum: None,
            source_bytes: source.len(),
            target_bytes,
            write_bytes: 0,
            ranges: Vec::new(),
            warnings: Vec::new(),
        };
        if formats::parse_sparse_header(&header[..28])?.is_some() {
            if logical_block_size != 512 {
                return Err(unsupported(
                    "Android sparse disk images require 512-byte logical sectors",
                ));
            }
            plan.format = "android_sparse".into();
            let source_bytes = source.len();
            append_image(
                source,
                &mut plan.ranges,
                "disk image",
                0,
                source_bytes,
                0,
                target_bytes,
            )
            .await?;
        } else {
            if source.len() < 512 {
                return Err(Error::invalid(
                    "A disk image must contain at least one 512-byte sector",
                ));
            }
            plan.ranges.push(DiskWriteRange {
                name: "disk image".into(),
                target_offset: 0,
                length: align(source.len(), block)?,
                content: DiskWriteContent::Source {
                    offset: 0,
                    length: source.len(),
                },
            });
            if header[510..512] != [0x55, 0xaa] {
                plan.warnings.push(
                    "The raw image has no MBR signature; confirm it is a complete disk image for this board".into(),
                );
            }
        }
        clear_unrepresented_tail(&mut plan.ranges, target_bytes, block)?;
        plan
    };
    validate_ranges(&plan.ranges, source.len(), target_bytes, block)?;
    plan.write_bytes = plan.ranges.iter().try_fold(0u64, |total, range| {
        total
            .checked_add(range.length)
            .ok_or_else(|| Error::invalid("Disk write byte count overflows"))
    })?;
    Ok(plan)
}

async fn prepare_rockchip(source: &mut dyn ByteSource, target_bytes: u64) -> Result<DiskImagePlan> {
    let index = formats::inspect(source).await?;
    let parameter = crate::media::parameter_entry(&index.entries)?
        .ok_or_else(|| {
            unsupported(
                "Rockchip disk writing requires parameter.txt; NAND/U-Boot-env packages need a board-specific SD image",
            )
        })?;
    let metadata = read_region(
        source,
        parameter.source_offset,
        parameter.source_length,
        METADATA_LIMIT,
    )
    .await?;
    let layout = formats::parse_parameter_layout(&metadata)?
        .ok_or_else(|| Error::invalid("Rockchip parameter contains no partition layout"))?;
    let partitions = layout.partitions;
    let gpt = if layout.gpt {
        let sectors = u32::try_from(target_bytes / SECTOR).map_err(|_| {
            unsupported("Rockchip GPT disk writing currently supports targets smaller than 2 TiB")
        })?;
        Some(formats::build_gpt_tables(&partitions, sectors)?)
    } else {
        None
    };
    let usable_end = gpt
        .as_ref()
        .map(|tables| u64::from(tables.grow_end_sector) * SECTOR)
        .unwrap_or(target_bytes);
    crate::media::validate_partition_ranges(
        partitions.iter().map(|p| (p.start_sector, p.sector_count)),
        usable_end / SECTOR,
    )?;
    let mut ranges = Vec::new();
    let warnings = vec![
        "The firmware must support booting this board from the selected storage medium; writing a package cannot add boot-media support".into(),
    ];
    let mut packaged_idblock = false;
    let mut image_count = 0;
    for entry in &index.entries {
        if crate::media::is_parameter(entry) {
            if gpt.is_some() {
                continue;
            }
            // Check even partitions without a payload: validate_ranges only
            // sees actual writes, not the rest of the declared layout.
            if partitions.iter().any(|p| p.start_sector < 34) {
                return Err(Error::invalid(
                    "Legacy partition overlaps the previous GPT cleanup area",
                ));
            }
            let start = 0x2000 * SECTOR;
            crate::media::parameter_slots(
                entry.source_length,
                None,
                start / SECTOR,
                &partitions,
                usable_end / SECTOR,
            )?;
            append_image(
                source,
                &mut ranges,
                &entry.name,
                entry.source_offset,
                entry.source_length,
                start,
                usable_end.saturating_sub(start),
            )
            .await?;
            continue;
        }
        if index
            .loader
            .is_some_and(|loader| std::ptr::eq(entry, &index.entries[loader]))
            || entry.path == "BOOT"
            || formats::container::is_loader_name(&entry.path)
            || entry.name.eq_ignore_ascii_case("package-file")
        {
            continue;
        }
        let Some(target) =
            crate::media::image_target(entry, &partitions, gpt.is_some(), usable_end / SECTOR)?
        else {
            continue;
        };
        let start_sector = target.start;
        let start = start_sector
            .checked_mul(SECTOR)
            .ok_or_else(|| Error::invalid("Partition offset overflows"))?;
        let limit = target
            .max_sectors
            .checked_mul(SECTOR)
            .ok_or_else(|| Error::invalid("Partition length overflows"))?;
        if crate::media::flash_filesystem(source, entry.source_offset, entry.source_length)
            .await?
            .is_some()
        {
            return Err(unsupported(format!(
                "Partition {} contains a raw flash filesystem (UBI, JFFS2 or Dhara), not a host disk image",
                entry.name
            )));
        }
        append_image(
            source,
            &mut ranges,
            &entry.name,
            entry.source_offset,
            entry.source_length,
            start,
            limit,
        )
        .await?;
        image_count += 1;
        if crate::media::is_idblock(entry) {
            if start_sector != 0x40 {
                return Err(unsupported(
                    "Packaged IDBlock is not at the SD/eMMC boot offset (LBA 0x40)",
                ));
            }
            packaged_idblock = true;
        }
    }
    if image_count == 0 {
        return Err(Error::invalid("Firmware has no writable partition images"));
    }
    if !packaged_idblock {
        let loader = index
            .loader
            .and_then(|loader| index.entries.get(loader))
            .ok_or_else(|| Error::invalid("Firmware contains no persistent bootloader"))?;
        let bytes = read_region(
            source,
            loader.source_offset,
            loader.source_length,
            LOADER_LIMIT,
        )
        .await?;
        let (bytes, _) = formats::boot::build_loader_idblock(&bytes, true)?;
        let idb = crate::idblock::DirectIdBlock::plan(
            bytes,
            None,
            false,
            target_bytes / SECTOR,
            &partitions,
        )?;
        for (index, start) in idb.starts.into_iter().enumerate() {
            ranges.push(DiskWriteRange {
                name: if index == 0 {
                    "Loader IDBlock"
                } else {
                    "Loader IDBlock backup"
                }
                .into(),
                target_offset: start * SECTOR,
                length: idb.bytes.len() as u64,
                content: DiskWriteContent::Bytes(idb.bytes.clone()),
            });
        }
    }
    if let Some(tables) = gpt {
        ranges.push(DiskWriteRange {
            name: "GPT primary".into(),
            target_offset: 0,
            length: tables.primary.len() as u64,
            content: DiskWriteContent::Bytes(tables.primary),
        });
        ranges.push(DiskWriteRange {
            name: "GPT backup".into(),
            target_offset: u64::from(tables.backup_start_sector) * SECTOR,
            length: tables.backup.len() as u64,
            content: DiskWriteContent::Bytes(tables.backup),
        });
    } else {
        // Legacy parameter layouts have no LBA0 table. Do not leave a previous
        // installation's MBR/primary GPT authoritative on reused block media.
        ranges.push(DiskWriteRange {
            name: "Clear previous partition table".into(),
            target_offset: 0,
            length: 34 * SECTOR,
            content: DiskWriteContent::Fill([0; 4]),
        });
        // A leftover backup GPT can otherwise be recovered by the host even
        // after its primary table was cleared. Image ranges already covering
        // the last sector replace that header themselves.
        let backup_start = target_bytes.saturating_sub(33 * SECTOR);
        let overlaps = |start| {
            ranges.iter().any(|range| {
                range.target_offset < target_bytes && range.target_offset + range.length > start
            })
        };
        let clear_start = if !overlaps(backup_start) {
            Some(backup_start)
        } else if !overlaps(target_bytes - SECTOR) {
            Some(target_bytes - SECTOR)
        } else {
            None
        };
        if let Some(start) = clear_start {
            ranges.push(DiskWriteRange {
                name: "Clear previous backup GPT".into(),
                target_offset: start,
                length: target_bytes - start,
                content: DiskWriteContent::Fill([0; 4]),
            });
        }
    }
    ranges.sort_by_key(|range| range.target_offset);
    Ok(DiskImagePlan {
        format: index.info.format,
        checksum: index.checksum,
        source_bytes: source.len(),
        target_bytes,
        write_bytes: 0,
        ranges,
        warnings,
    })
}

fn align(length: u64, block: u64) -> Result<u64> {
    length
        .checked_add(block - 1)
        .map(|length| length / block * block)
        .ok_or_else(|| Error::invalid("Disk range padding overflows"))
}

fn clear_unrepresented_tail(
    ranges: &mut Vec<DiskWriteRange>,
    target_bytes: u64,
    block: u64,
) -> Result<()> {
    let image_end = ranges.iter().try_fold(0u64, |end, range| {
        range
            .target_offset
            .checked_add(range.length)
            .map(|range_end| end.max(range_end))
            .ok_or_else(|| Error::invalid("Disk image range overflows"))
    })?;
    // An image's own backup GPT may precede the physical disk's end. Preserve
    // every source-covered byte while removing a previous installation's GPT
    // from otherwise unrepresented final sectors on a larger reused target.
    let start = image_end.max(target_bytes.saturating_sub(34 * block));
    if start < target_bytes {
        ranges.push(DiskWriteRange {
            name: "Clear previous backup GPT".into(),
            target_offset: start,
            length: target_bytes - start,
            content: DiskWriteContent::Fill([0; 4]),
        });
    }
    Ok(())
}

fn unsupported(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::Unsupported, message)
}

fn validate_ranges(
    ranges: &[DiskWriteRange],
    source_bytes: u64,
    target_bytes: u64,
    block: u64,
) -> Result<()> {
    if ranges.is_empty() || ranges.len() > RANGE_LIMIT {
        return Err(Error::invalid("Disk write range count is invalid"));
    }
    let mut intervals = Vec::with_capacity(ranges.len());
    for range in ranges {
        let end = range
            .target_offset
            .checked_add(range.length)
            .filter(|end| *end <= target_bytes)
            .ok_or_else(|| Error::invalid("Image exceeds target disk capacity"))?;
        if range.length == 0
            || !range.target_offset.is_multiple_of(block)
            || !range.length.is_multiple_of(block)
        {
            return Err(Error::invalid("Disk write range is not sector aligned"));
        }
        match &range.content {
            DiskWriteContent::Source { offset, length } => {
                if *length == 0
                    || *length > range.length
                    || offset
                        .checked_add(*length)
                        .filter(|end| *end <= source_bytes)
                        .is_none()
                {
                    return Err(Error::invalid("Disk source range exceeds its image"));
                }
            }
            DiskWriteContent::Bytes(bytes) if bytes.len() as u64 != range.length => {
                return Err(Error::invalid(
                    "Inline disk range has an invalid byte count",
                ));
            }
            _ => {}
        }
        intervals.push((range.target_offset, end));
    }
    intervals.sort_unstable();
    if intervals.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(Error::invalid(
            "Disk writes overlap IDBlock, GPT or another image",
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn append_image(
    source: &mut dyn ByteSource,
    ranges: &mut Vec<DiskWriteRange>,
    name: &str,
    offset: u64,
    length: u64,
    target_offset: u64,
    limit: u64,
) -> Result<()> {
    if length == 0
        || offset
            .checked_add(length)
            .filter(|end| *end <= source.len())
            .is_none()
    {
        return Err(Error::invalid("Firmware member is empty or truncated"));
    }
    let mut header = [0; 28];
    let sample = length.min(header.len() as u64) as usize;
    read_exact_at(source, offset, &mut header[..sample]).await?;
    let Some(sparse) = formats::parse_sparse_header(&header[..sample])? else {
        let padded = align(length, SECTOR)?;
        if padded > limit {
            return Err(Error::invalid(format!(
                "Image {name} exceeds its partition"
            )));
        }
        ranges.push(DiskWriteRange {
            name: name.into(),
            target_offset,
            length: padded,
            content: DiskWriteContent::Source { offset, length },
        });
        return Ok(());
    };
    if sparse.output_bytes > limit
        || sparse.file_header_size as u64 > length
        || sparse.total_chunks as usize > RANGE_LIMIT.saturating_sub(ranges.len())
    {
        return Err(Error::invalid(
            "Sparse image exceeds partition or metadata limits",
        ));
    }
    let end = offset + length;
    let mut cursor = offset + sparse.file_header_size as u64;
    let mut output = 0u64;
    let mut chunk_header = vec![0; sparse.chunk_header_size];
    for _ in 0..sparse.total_chunks {
        let payload = cursor
            .checked_add(chunk_header.len() as u64)
            .filter(|payload| *payload <= end)
            .ok_or_else(|| Error::invalid("Sparse chunk header is truncated"))?;
        read_exact_at(source, cursor, &mut chunk_header).await?;
        let chunk = formats::parse_sparse_chunk_header(&sparse, &chunk_header)?;
        let next = output
            .checked_add(chunk.output_bytes)
            .filter(|next| *next <= sparse.output_bytes)
            .ok_or_else(|| Error::invalid("Sparse output exceeds its declared size"))?;
        cursor = payload
            .checked_add(chunk.payload_bytes)
            .filter(|cursor| *cursor <= end)
            .ok_or_else(|| Error::invalid("Sparse chunk payload is truncated"))?;
        let content = match chunk.kind {
            formats::SparseChunkKind::Raw => DiskWriteContent::Source {
                offset: payload,
                length: chunk.output_bytes,
            },
            formats::SparseChunkKind::Fill => {
                let mut fill = [0; 4];
                read_exact_at(source, payload, &mut fill).await?;
                DiskWriteContent::Fill(fill)
            }
            formats::SparseChunkKind::DontCare => DiskWriteContent::Fill([0; 4]),
            formats::SparseChunkKind::Crc32 => continue,
        };
        if chunk.output_bytes > 0 {
            ranges.push(DiskWriteRange {
                name: name.into(),
                target_offset: target_offset
                    .checked_add(output)
                    .ok_or_else(|| Error::invalid("Sparse target offset overflows"))?,
                length: chunk.output_bytes,
                content,
            });
        }
        output = next;
    }
    if output != sparse.output_bytes || cursor != end {
        return Err(Error::invalid(
            "Sparse payload length or expanded size differs from its header",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use formats::rkaf::{RkafHeader, RkafPart};
    use formats::MemorySource;
    use futures::executor::block_on;

    fn package(members: Vec<(&str, &str, u32, Vec<u8>)>) -> MemorySource {
        let mut header = RkafHeader::default();
        header.num_parts = members.len() as u32;
        let mut bytes = vec![0; 2048];
        for (index, (name, path, lba, data)) in members.into_iter().enumerate() {
            let mut part = RkafPart::default();
            part.name[..name.len()].copy_from_slice(name.as_bytes());
            part.full_path[..path.len()].copy_from_slice(path.as_bytes());
            part.flash_offset = lba;
            part.part_offset = bytes.len() as u32;
            part.part_byte_count = data.len() as u32;
            part.padded_size = data.len().div_ceil(2048) as u32;
            header.parts[index] = part;
            bytes.extend_from_slice(&data);
            bytes.resize(bytes.len().div_ceil(2048) * 2048, 0);
        }
        header.length = bytes.len() as u32;
        bytes[..2048].copy_from_slice(&header.encode().unwrap());
        bytes.extend_from_slice(&[0; 4]);
        MemorySource(bytes)
    }

    fn gpt_package(rootfs: Vec<u8>) -> MemorySource {
        package(vec![
            (
                "parameter",
                "parameter.txt",
                0,
                b"TYPE: GPT\nCMDLINE:mtdparts=:0x20@0x4000(uboot),-@0x8000(rootfs:grow)\n".to_vec(),
            ),
            ("idblock", "idblock.img", 0x40, vec![0x49; 512]),
            ("uboot", "uboot.img", 0x4000, vec![0x55; 1024]),
            ("rootfs", "rootfs.img", 0x8000, rootfs),
        ])
    }

    fn sparse() -> Vec<u8> {
        let mut bytes = vec![0; 28];
        bytes[..4].copy_from_slice(&0xed26_ff3au32.to_le_bytes());
        bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
        bytes[8..10].copy_from_slice(&28u16.to_le_bytes());
        bytes[10..12].copy_from_slice(&12u16.to_le_bytes());
        bytes[12..16].copy_from_slice(&512u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&3u32.to_le_bytes());
        bytes[20..24].copy_from_slice(&3u32.to_le_bytes());
        for (kind, payload) in [
            (0xcac1u16, vec![0xa5; 512]),
            (0xcac2, vec![1, 2, 3, 4]),
            (0xcac3, vec![]),
        ] {
            bytes.extend_from_slice(&kind.to_le_bytes());
            bytes.extend_from_slice(&[0; 2]);
            bytes.extend_from_slice(&1u32.to_le_bytes());
            bytes.extend_from_slice(&(12 + payload.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&payload);
        }
        bytes
    }

    fn loader() -> Vec<u8> {
        let mut bytes = vec![0; 102 + 2 * 57 + 1024];
        bytes[..4].copy_from_slice(b"BOOT");
        bytes[4..6].copy_from_slice(&102u16.to_le_bytes());
        bytes[37] = 2;
        bytes[38..42].copy_from_slice(&102u32.to_le_bytes());
        bytes[42] = 57;
        for (index, name) in ["FlashData", "FlashBoot"].iter().enumerate() {
            let offset = 102 + index * 57;
            bytes[offset] = 57;
            for (at, ch) in name.encode_utf16().enumerate() {
                bytes[offset + 5 + at * 2..offset + 7 + at * 2].copy_from_slice(&ch.to_le_bytes());
            }
            bytes[offset + 45..offset + 49]
                .copy_from_slice(&(216 + index as u32 * 512).to_le_bytes());
            bytes[offset + 49..offset + 53].copy_from_slice(&512u32.to_le_bytes());
        }
        bytes[216..].fill(0x5a);
        bytes.extend_from_slice(&formats::rkaf::update_crc(0, &bytes).to_le_bytes());
        bytes
    }

    #[test]
    fn legacy_loader_is_encoded_before_being_placed_at_the_sd_boot_offset() {
        block_on(async {
            let loader = loader();
            let expected = formats::boot::build_loader_idblock(&loader, true)
                .unwrap()
                .0;
            let mut source = package(vec![
                (
                    "parameter",
                    "parameter.txt",
                    0,
                    b"TYPE: GPT\nCMDLINE:mtdparts=:-@0x4000(rootfs:grow)\n".to_vec(),
                ),
                ("loader", "MiniLoaderAll.bin", u32::MAX, loader),
                ("rootfs", "rootfs.img", 0x4000, vec![0; 512]),
            ]);
            let plan = prepare_disk_image(&mut source, 64 * 1024 * 1024, 512)
                .await
                .unwrap();
            let idblock = plan
                .ranges
                .iter()
                .find(|range| range.name == "Loader IDBlock")
                .unwrap();
            assert_eq!(idblock.target_offset, 64 * 512);
            assert!(plan.ranges.iter().any(|r| r.target_offset == 0x440 * 512
                && matches!(&r.content,DiskWriteContent::Bytes(bytes) if bytes==&expected)));
            let DiskWriteContent::Bytes(bytes) = &idblock.content else {
                panic!("Generated IDBlock must be inline")
            };
            assert_eq!(bytes, &expected);
        });
    }

    #[test]
    fn raw_image_is_bounded_and_final_sector_padding_is_explicit() {
        block_on(async {
            let mut source = MemorySource(vec![0x55; 513]);
            let plan = prepare_disk_image(&mut source, 8192, 4096).await.unwrap();
            assert_eq!(plan.format, "raw");
            assert_eq!(plan.write_bytes, 8192);
            assert!(matches!(
                plan.ranges[0].content,
                DiskWriteContent::Source {
                    offset: 0,
                    length: 513
                }
            ));
            assert!(prepare_disk_image(&mut source, 512, 512).await.is_err());
            assert!(prepare_disk_image(&mut source, 8193, 512).await.is_err());
            assert!(prepare_disk_image(&mut source, 8192, 0).await.is_err());
        });
    }

    #[test]
    fn raw_images_clear_only_unrepresented_physical_tail_metadata() {
        block_on(async {
            let image_size = 64 * 1024usize;
            let mut image = vec![0xa5; image_size];
            image[510..512].copy_from_slice(&[0x55, 0xaa]);
            image[image_size - 512..image_size - 504].copy_from_slice(b"EFI PART");
            for (target, expected_clear) in [
                (image_size as u64, None),
                (image_size as u64 + 512, Some((image_size as u64, 512))),
                (128 * 1024, Some((128 * 1024 - 34 * 512, 34 * 512))),
            ] {
                let mut source = MemorySource(image.clone());
                let plan = prepare_disk_image(&mut source, target, 512).await.unwrap();
                let clears = plan
                    .ranges
                    .iter()
                    .filter(|range| range.name == "Clear previous backup GPT")
                    .collect::<Vec<_>>();
                match expected_clear {
                    None => {
                        assert!(clears.is_empty());
                        assert_eq!(plan.write_bytes, image_size as u64);
                    }
                    Some((start, length)) => {
                        assert_eq!(clears.len(), 1);
                        assert_eq!(clears[0].target_offset, start);
                        assert_eq!(clears[0].length, length);
                        assert!(start >= image_size as u64);
                        assert_eq!(start + length, target);
                        assert!(matches!(
                            clears[0].content,
                            DiskWriteContent::Fill([0, 0, 0, 0])
                        ));
                        assert_eq!(plan.write_bytes, image_size as u64 + length);
                    }
                }
                // The image's own backup table remains source-covered and
                // byte-for-byte unchanged even on a larger physical target.
                assert_eq!(source.0, image);
                assert!(matches!(
                    plan.ranges[0].content,
                    DiskWriteContent::Source { offset: 0, length } if length == image_size as u64
                ));
            }
            let mut source = MemorySource(image);
            assert!(prepare_disk_image(&mut source, 32 * 1024, 512)
                .await
                .is_err());
        });
    }

    #[test]
    fn raw_4k_sector_tail_cleanup_is_aligned_and_does_not_overlap_image_padding() {
        block_on(async {
            let mut source = MemorySource(vec![0x42; 4097]);
            let plan = prepare_disk_image(&mut source, 256 * 1024, 4096)
                .await
                .unwrap();
            assert_eq!(plan.ranges[0].length, 8192);
            assert_eq!(plan.ranges[1].target_offset, 256 * 1024 - 34 * 4096);
            assert_eq!(plan.ranges[1].length, 34 * 4096);
            assert!(plan
                .ranges
                .iter()
                .all(|range| range.target_offset.is_multiple_of(4096)
                    && range.length.is_multiple_of(4096)));
            let plan = prepare_disk_image(&mut source, 8192, 4096).await.unwrap();
            assert_eq!(plan.ranges.len(), 1);
            assert_eq!(plan.write_bytes, 8192);
        });
    }

    #[test]
    fn sparse_disk_tail_cleanup_preserves_all_expanded_ranges() {
        block_on(async {
            let mut source = MemorySource(sparse());
            let plan = prepare_disk_image(&mut source, 64 * 1024, 512)
                .await
                .unwrap();
            let tail = plan.ranges.last().unwrap();
            assert_eq!(tail.name, "Clear previous backup GPT");
            assert_eq!(tail.target_offset, 64 * 1024 - 34 * 512);
            assert_eq!(tail.length, 34 * 512);
            assert_eq!(plan.write_bytes, 1536 + 34 * 512);
            assert_eq!(
                plan.ranges[..3]
                    .iter()
                    .map(|range| range.length)
                    .sum::<u64>(),
                1536
            );
            let plan = prepare_disk_image(&mut source, 1536, 512).await.unwrap();
            assert_eq!(plan.ranges.len(), 3);
            assert_eq!(plan.write_bytes, 1536);
            assert!(prepare_disk_image(&mut source, 1024, 512).await.is_err());
        });
    }

    #[test]
    fn conflicting_rkaf_offsets_are_not_silently_ignored_on_disk() {
        block_on(async {
            let mut source = gpt_package(vec![0; 512]);
            let mut header = RkafHeader::decode(&source.0).unwrap();
            header.parts[2].flash_offset = 0x5000;
            source.0[..2048].copy_from_slice(&header.encode().unwrap());
            let error = prepare_disk_image(&mut source, 64 * 1024 * 1024, 512)
                .await
                .unwrap_err();
            assert!(error.message.contains("uboot") && error.message.contains("0x5000"));
        });
    }

    #[test]
    fn rk_package_uses_partition_addresses_idblock_and_target_sized_gpt() {
        block_on(async {
            let mut source = gpt_package(vec![0x52; 4096]);
            let target = 64 * 1024 * 1024;
            let plan = prepare_disk_image(&mut source, target, 512).await.unwrap();
            assert_eq!(plan.format, "RKAF");
            assert!(!plan.ranges.iter().any(|r| r.name == "parameter"));
            assert_eq!(
                plan.ranges
                    .iter()
                    .find(|range| range.name == "uboot")
                    .unwrap()
                    .target_offset,
                0x4000 * 512
            );
            assert_eq!(
                plan.ranges
                    .iter()
                    .find(|range| range.name == "rootfs")
                    .unwrap()
                    .target_offset,
                0x8000 * 512
            );
            assert_eq!(
                plan.ranges
                    .iter()
                    .find(|range| range.name == "idblock")
                    .unwrap()
                    .target_offset,
                0x40 * 512
            );
            let primary = plan
                .ranges
                .iter()
                .find(|range| range.name == "GPT primary")
                .unwrap();
            let DiskWriteContent::Bytes(bytes) = &primary.content else {
                panic!("GPT must be inline")
            };
            assert_eq!(&bytes[512..520], b"EFI PART");
            let rootfs_gpt = 1024 + 128;
            let last =
                u64::from_le_bytes(bytes[rootfs_gpt + 40..rootfs_gpt + 48].try_into().unwrap());
            assert_eq!(last, target / 512 - 34);
            let backup = plan
                .ranges
                .iter()
                .find(|range| range.name == "GPT backup")
                .unwrap();
            assert_eq!(backup.target_offset + backup.length, target);
            assert!(prepare_disk_image(&mut source, target, 4096).await.is_err());
        });
    }

    #[test]
    fn sparse_ranges_zero_dont_care_data_and_reject_truncation() {
        block_on(async {
            let bytes = sparse();
            let mut source = MemorySource(bytes.clone());
            let plan = prepare_disk_image(&mut source, 4096, 512).await.unwrap();
            assert_eq!(plan.format, "android_sparse");
            assert_eq!(plan.write_bytes, 4096);
            assert_eq!(plan.ranges.len(), 4);
            assert!(matches!(
                plan.ranges[1].content,
                DiskWriteContent::Fill([1, 2, 3, 4])
            ));
            assert!(matches!(
                plan.ranges[2].content,
                DiskWriteContent::Fill([0, 0, 0, 0])
            ));
            source.0.pop();
            assert!(prepare_disk_image(&mut source, 4096, 512).await.is_err());
            let mut source = gpt_package(bytes);
            let plan = prepare_disk_image(&mut source, 64 * 1024 * 1024, 512)
                .await
                .unwrap();
            assert_eq!(
                plan.ranges
                    .iter()
                    .filter(|range| range.name == "rootfs")
                    .count(),
                3
            );
        });
    }

    #[test]
    fn incompatible_nand_and_missing_loader_fail_before_any_disk_access() {
        block_on(async {
            let mut source = gpt_package(b"UBI#nand image".to_vec());
            let error = prepare_disk_image(&mut source, 64 * 1024 * 1024, 512)
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::Unsupported);
            let mut source = package(vec![("rootfs", "rootfs.img", 0x8000, vec![0; 512])]);
            assert!(prepare_disk_image(&mut source, 64 * 1024 * 1024, 512)
                .await
                .unwrap_err()
                .message
                .contains("parameter.txt"));
            let mut source = package(vec![
                (
                    "parameter",
                    "parameter.txt",
                    0,
                    b"TYPE: GPT\nCMDLINE:mtdparts=:-@0x4000(rootfs:grow)\n".to_vec(),
                ),
                ("rootfs", "rootfs.img", 0x4000, vec![0; 512]),
            ]);
            assert!(prepare_disk_image(&mut source, 64 * 1024 * 1024, 512)
                .await
                .unwrap_err()
                .message
                .contains("bootloader"));
        });
    }

    #[test]
    fn legacy_disk_metadata_cannot_overwrite_an_unpacked_partition() {
        block_on(async {
            for start in [1, 0x2000] {
                let parameter = format!("CMDLINE:mtdparts=:0x10@{start:#x}(keep),-@0x4000(boot)\n");
                let mut source = package(vec![
                    ("parameter", "parameter.txt", 0, parameter.into_bytes()),
                    ("idblock", "idblock.img", 0x40, vec![0; 512]),
                    ("boot", "boot.img", 0x4000, vec![1; 512]),
                ]);
                let result = prepare_disk_image(&mut source, 64 * 1024 * 1024, 512).await;
                assert!(
                    result.is_err(),
                    "Unexpected write inside keep at {start:#x}"
                );
            }
        });
    }

    #[test]
    fn legacy_layout_clears_stale_primary_partition_metadata() {
        block_on(async {
            let mut source = package(vec![
                (
                    "parameter",
                    "parameter.txt",
                    0,
                    b"CMDLINE:mtdparts=:0x20@0x4000(uboot)\n".to_vec(),
                ),
                ("idblock", "idblock.img", 0x40, vec![0; 512]),
                ("uboot", "uboot.img", 0x4000, vec![0; 512]),
            ]);
            let plan = prepare_disk_image(&mut source, 64 * 1024 * 1024, 512)
                .await
                .unwrap();
            assert_eq!(plan.ranges[0].target_offset, 0);
            assert_eq!(plan.ranges[0].length, 34 * 512);
            assert!(matches!(
                plan.ranges[0].content,
                DiskWriteContent::Fill([0, 0, 0, 0])
            ));
            assert!(!plan.ranges.iter().any(|range| range.name == "GPT primary"));
        });
    }

    #[test]
    fn archive_payloads_are_not_misidentified_as_raw_disk_images() {
        block_on(async {
            for signature in [
                b"7z\xbc\xaf\x27\x1c".as_slice(),
                b"PK\x05\x06",
                b"SSFW",
                b"Dha\0",
                b"\x85\x19\x01\xe0",
            ] {
                let mut bytes = vec![0; 512];
                bytes[..signature.len()].copy_from_slice(signature);
                let mut source = MemorySource(bytes);
                assert_eq!(
                    prepare_disk_image(&mut source, 4096, 512)
                        .await
                        .unwrap_err()
                        .code,
                    ErrorCode::Unsupported
                );
            }
            let mut bytes = vec![0; 512];
            bytes[257..262].copy_from_slice(b"ustar");
            let mut source = MemorySource(bytes);
            assert!(prepare_disk_image(&mut source, 4096, 512).await.is_err());
        });
    }

    #[test]
    fn rkaf_size_also_limits_host_disk_writes() {
        block_on(async {
            let mut source = gpt_package(vec![0; 1024]);
            let mut header = RkafHeader::decode(&source.0).unwrap();
            header.parts[3].flash_size = 1;
            source.0[..2048].copy_from_slice(&header.encode().unwrap());
            assert!(prepare_disk_image(&mut source, 64 * 1024 * 1024, 512)
                .await
                .unwrap_err()
                .message
                .contains("partition"));
        });
    }

    #[test]
    fn rejects_partition_and_metadata_overlaps_and_capacity_failures() {
        block_on(async {
            let mut source = gpt_package(vec![0; 512]);
            assert!(prepare_disk_image(&mut source, 8 * 1024 * 1024, 512)
                .await
                .is_err());
            let mut source = package(vec![
                (
                    "parameter",
                    "parameter.txt",
                    0,
                    b"TYPE: GPT\nCMDLINE:mtdparts=:0x200@0x40(uboot),-@0x8000(rootfs:grow)\n"
                        .to_vec(),
                ),
                ("idblock", "idblock.img", 0x40, vec![0; 512]),
                ("uboot", "uboot.img", 0x40, vec![0; 1024]),
            ]);
            assert!(prepare_disk_image(&mut source, 64 * 1024 * 1024, 512)
                .await
                .is_err());
        });
    }

    #[test]
    fn inline_and_source_ranges_are_validated_without_trusting_plan_data() {
        let ranges = vec![DiskWriteRange {
            name: "bad".into(),
            target_offset: 0,
            length: 512,
            content: DiskWriteContent::Source {
                offset: u64::MAX,
                length: 1,
            },
        }];
        assert!(validate_ranges(&ranges, 512, 1024, 512).is_err());
        let mut ranges = ranges;
        ranges[0].content = DiskWriteContent::Bytes(vec![0; 511]);
        assert!(validate_ranges(&ranges, 512, 1024, 512).is_err());
        ranges[0].content = DiskWriteContent::Fill([0; 4]);
        ranges.push(ranges[0].clone());
        assert!(validate_ranges(&ranges, 512, 1024, 512).is_err());
    }
}
