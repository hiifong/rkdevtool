//! Per-image flash preparation. Erase ranges here are exclusive at the end;
//! enlarging a range to an erase block must never touch the next partition.
use crate::{session::is_raw_nand, ByteSource, Error, PlannedImage, Result, StorageIndex};
use rkdevtool_formats::{read_exact_at, FirmwareEntry};

fn named(entry: &FirmwareEntry, name: &str, filename: &str) -> bool {
    entry.name.eq_ignore_ascii_case(name)
        || entry
            .path
            .rsplit('/')
            .next()
            .is_some_and(|file| file.eq_ignore_ascii_case(filename))
}

pub(crate) fn is_parameter(entry: &FirmwareEntry) -> bool {
    named(entry, "parameter", "parameter.txt")
}

pub(crate) fn is_idblock(entry: &FirmwareEntry) -> bool {
    named(entry, "idblock", "idblock.img")
}

pub(crate) fn parameter_entry(entries: &[FirmwareEntry]) -> Result<Option<&FirmwareEntry>> {
    let mut matches = entries.iter().filter(|entry| is_parameter(entry));
    let first = matches.next();
    if matches.next().is_some() {
        return Err(Error::invalid("Multiple parameter tables in firmware"));
    }
    Ok(first)
}

pub(crate) fn validate_partition_ranges(
    partitions: impl Iterator<Item = (u64, Option<u64>)>,
    capacity: u64,
) -> Result<()> {
    let mut ranges = Vec::new();
    for (start, size) in partitions {
        // Legacy grow ranges end at the next partition (including those not
        // in the package). Here only fixed ends and unique starts need checking.
        let end = start
            .checked_add(size.unwrap_or(1))
            .filter(|end| *end > start && *end <= capacity)
            .ok_or_else(|| Error::invalid("Partition exceeds storage capacity"))?;
        ranges.push((start, end));
    }
    ranges.sort_unstable();
    if ranges.windows(2).any(|p| p[0].1 > p[1].0) {
        return Err(Error::invalid("Firmware partitions overlap"));
    }
    Ok(())
}

/// RKA_Param_Download splits the declared parameter area into eight slots.
/// Without a reserved size, only the original address is safe to write.
pub(crate) fn parameter_slots(
    length: u64,
    reserved_sectors: Option<u64>,
    start: u64,
    partitions: &[rkdevtool_formats::GptPartition],
    capacity: u64,
) -> Result<Vec<u64>> {
    let sectors = length.div_ceil(512);
    let (copies, reserved) = reserved_sectors.map_or((1, sectors), |size| (8, size));
    let stride = reserved / copies;
    let end = start
        .checked_add(reserved)
        .filter(|end| *end <= capacity)
        .ok_or_else(|| Error::invalid("Parameter area exceeds flash capacity"))?;
    if sectors == 0
        || sectors > stride
        || partitions.iter().any(|part| {
            let part_end = part
                .sector_count
                .map_or(capacity, |n| part.start_sector.saturating_add(n));
            part.start_sector < end && start < part_end
        })
    {
        return Err(Error::invalid(
            "Parameter copies do not fit their reserved area or overlap a partition",
        ));
    }
    Ok((0..copies).map(|i| start + i * stride).collect())
}

/// Resolve one package member without turning a gap before the next partition
/// into a license to erase the gap. All quantities use RockUSB 512-byte units.
pub(crate) struct ImageTarget {
    pub start: u64,
    pub max_sectors: u64,
    pub has_partition: bool,
}

pub(crate) fn image_target(
    entry: &rkdevtool_formats::FirmwareEntry,
    partitions: &[rkdevtool_formats::GptPartition],
    absolute_layout: bool,
    usable_end: u64,
) -> Result<Option<ImageTarget>> {
    let part = partitions
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(&entry.name));
    let Some(start) = part.map(|p| p.start_sector).or(entry.flash_offset_sectors) else {
        return Ok(None);
    };
    if absolute_layout {
        if let Some(offset) = entry.flash_offset_sectors.filter(|&offset| offset != start) {
            return Err(Error::invalid(format!(
                "Conflicting addresses for {}: RKAF LBA {offset:#x}, partition table LBA {start:#x}",
                entry.name
            )));
        }
    }
    // A legacy layout has already been translated to physical LBAs here.
    // Look at the nearest preceding partition: a grow entry stops at the next
    // partition, and does not own gaps after that partition's fixed end.
    if part.is_none()
        && partitions
            .iter()
            .filter(|p| p.start_sector <= start)
            .max_by_key(|p| p.start_sector)
            .is_some_and(|p| p.sector_count.is_none_or(|n| start - p.start_sector < n))
    {
        return Err(Error::invalid(format!(
            "Image {} starts inside a different partition at LBA {start:#x}",
            entry.name
        )));
    }
    let declared = part
        .and_then(|p| p.sector_count)
        .into_iter()
        .chain(entry.flash_size_sectors)
        .min();
    let max_sectors = partition_limit(
        start,
        declared,
        partitions.iter().map(|p| p.start_sector),
        usable_end,
    )?;
    Ok(Some(ImageTarget {
        start,
        max_sectors,
        has_partition: part.is_some() || declared.is_some(),
    }))
}

pub(crate) fn partition_limit(
    start: u64,
    declared: Option<u64>,
    starts: impl Iterator<Item = u64>,
    usable_end: u64,
) -> Result<u64> {
    let next = starts.filter(|next| *next > start).min();
    let declared_end = declared
        .map(|count| {
            start
                .checked_add(count)
                .ok_or_else(|| Error::invalid("Partition range overflows"))
        })
        .transpose()?;
    let end = [Some(usable_end), next, declared_end]
        .into_iter()
        .flatten()
        .min()
        .unwrap();
    end.checked_sub(start)
        .filter(|count| *count > 0)
        .ok_or_else(|| {
            Error::invalid(format!(
                "Partition start {start:#x} is outside usable flash capacity {usable_end:#x}"
            ))
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlashFilesystem {
    Ubi { vid_offset: Option<u32> },
    Dhara,
    Jffs2,
}

pub(crate) async fn flash_filesystem(
    source: &mut dyn ByteSource,
    offset: u64,
    length: u64,
) -> Result<Option<FlashFilesystem>> {
    let mut header = [0; 20];
    let sample = length.min(header.len() as u64) as usize;
    read_exact_at(source, offset, &mut header[..sample]).await?;
    if sample < 4 {
        return Ok(None);
    }
    match &header[..4] {
        b"UBI#" => Ok(Some(FlashFilesystem::Ubi {
            vid_offset: (sample == header.len())
                .then(|| u32::from_be_bytes(header[16..20].try_into().unwrap())),
        })),
        b"Dha\0" => Ok(Some(FlashFilesystem::Dhara)),
        [0x85, 0x19, 0x01, 0xe0] | [0x85, 0x19, 0x03, 0x20] => Ok(Some(FlashFilesystem::Jffs2)),
        _ if length >= 0x7804 => {
            // Linux upgrade_tool checks the first Dhara checkpoint page;
            // RKDevTool also accepts the signature at the image start.
            let mut magic = [0; 4];
            read_exact_at(source, offset + 0x7800, &mut magic).await?;
            Ok((magic == *b"Dha\0").then_some(FlashFilesystem::Dhara))
        }
        _ => Ok(None),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EraseRange {
    NandBlocks { start: u32, count: u32 },
    Lba { start: u32, count: u32, chunk: u16 },
}

pub(crate) async fn image_erases(
    source: &mut dyn ByteSource,
    image: &PlannedImage,
    storage: StorageIndex,
    erase_block: u32,
    page: u8,
) -> Result<Vec<EraseRange>> {
    // The planner has bounded the image and any declared partition to flash.
    let start = image.start_sector as u32;
    let count = image.sector_count as u32;
    let partition = image.partition_sectors.map(|s| s as u32);
    if image.sparse {
        let mut ranges = vec![EraseRange::Lba {
            start,
            count,
            chunk: 0x8000,
        }];
        if let Some(size) = partition {
            // Clear stale Android footer data. No implicit tail for an LBA
            // request, and no duplicate erasure for overlapping ranges.
            let tail = (size - count).min(64);
            if tail > 0 {
                ranges.push(EraseRange::Lba {
                    start: start + size - tail,
                    count: tail,
                    chunk: 0x8000,
                });
            }
        }
        return Ok(ranges);
    }
    let nand = is_raw_nand(storage);
    if !nand && !matches!(storage, StorageIndex::SpiNor | StorageIndex::MtdBlkSpiNor) {
        return Ok(Vec::new());
    }
    match flash_filesystem(source, image.source_offset, image.source_length).await? {
        Some(FlashFilesystem::Jffs2) => Ok(vec![EraseRange::Lba {
            start,
            count: partition.unwrap_or(count),
            chunk: 0x100,
        }]),
        Some(fs) if nand => {
            if let FlashFilesystem::Ubi { vid_offset } = fs {
                let vid_offset = vid_offset
                    .ok_or_else(|| Error::invalid("Truncated UBI erase counter header"))?;
                let page_bytes = u32::from(page) * 512;
                if page_bytes == 0 || vid_offset != page_bytes {
                    return Err(Error::invalid(format!(
                        "UBI image {} has VID header offset {vid_offset}, but the device reports {page_bytes} bytes per NAND page",
                        image.name
                    )));
                }
            }
            let Some(size) = partition else {
                return Ok(Vec::new());
            };
            if erase_block == 0 || !start.is_multiple_of(erase_block) {
                return Err(Error::invalid(format!(
                    "Invalid NAND erase alignment for {}",
                    image.name
                )));
            }
            let blocks = size / erase_block;
            if count > blocks * erase_block {
                return Err(Error::invalid(format!(
                    "Erasing {} would extend beyond its partition",
                    image.name
                )));
            }
            Ok(vec![EraseRange::NandBlocks {
                start: start / erase_block,
                count: blocks,
            }])
        }
        _ => Ok(Vec::new()),
    }
}
