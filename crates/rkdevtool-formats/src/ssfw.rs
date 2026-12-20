//! Rockchip multi-storage firmware. Confine every RKFW/RKAF parser read to its
//! own member, including probes for trailers and wrapped offsets above 4 GiB.
use crate::{
    container::{inspect_single, safe_member_path},
    read_exact_at, read_region, ByteSource, Error, FirmwareEntry, FirmwareIndex, Result,
};

const HEADER: u64 = 64;
const MAX_MEMBERS: u32 = 32;
const LOADER_LIMIT: usize = 32 * 1024 * 1024;

struct Member<'a, S: ?Sized> {
    source: &'a mut S,
    base: u64,
    length: u64,
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl<S: ByteSource + ?Sized> ByteSource for Member<'_, S> {
    fn len(&self) -> u64 {
        self.length
    }
    async fn read_at(&mut self, offset: u64, data: &mut [u8]) -> Result<usize> {
        let count = self.length.saturating_sub(offset).min(data.len() as u64) as usize;
        if count == 0 {
            return Ok(0);
        }
        self.source
            .read_at(self.base + offset, &mut data[..count])
            .await
    }
}

async fn directory(source: &mut (impl ByteSource + ?Sized)) -> Result<Vec<FirmwareEntry>> {
    let mut header = [0; HEADER as usize];
    read_exact_at(source, 0, &mut header).await?;
    let stride = u32::from_le_bytes(header[8..12].try_into().unwrap());
    let count = u32::from_le_bytes(header[16..20].try_into().unwrap());
    if !matches!(stride, 16 | 32 | 64) || !(1..=MAX_MEMBERS).contains(&count) {
        return Err(Error::new("Invalid SSFW entry size or count"));
    }
    let length = u64::from(stride * count);
    let table = read_region(source, HEADER, length, MAX_MEMBERS as usize * 64).await?;
    let mut entries = Vec::<FirmwareEntry>::new();
    for (number, raw) in table.chunks_exact(stride as usize).enumerate() {
        let base = u64::from_le_bytes(raw[..8].try_into().unwrap());
        if base == u64::from(u32::MAX) {
            continue;
        }
        let length = u64::from_le_bytes(raw[8..16].try_into().unwrap());
        let end = base
            .checked_add(length)
            .filter(|end| *end <= source.len())
            .ok_or_else(|| Error::new("SSFW member exceeds container"))?;
        if base < HEADER + table.len() as u64
            || length < 4
            || entries
                .iter()
                .any(|e| base < e.source_offset + e.source_length && e.source_offset < end)
        {
            return Err(Error::new(
                "SSFW member is truncated or overlaps another region",
            ));
        }
        let mut signature = [0; 4];
        read_exact_at(source, base, &mut signature).await?;
        if !matches!(&signature, b"RKFW" | b"RKAF") {
            return Err(Error::new("Expected RKFW or RKAF in SSFW directory"));
        }
        let (storage, name) = if stride == 64 {
            let name = raw[32..].split(|b| *b == 0).next().unwrap_or_default();
            (
                u32::from_le_bytes(raw[16..20].try_into().unwrap()),
                String::from_utf8_lossy(name).trim().to_owned(),
            )
        } else if &signature == b"RKFW" && length >= 0x66 {
            let mut mask = [0; 4];
            read_exact_at(source, base + 0x62, &mut mask).await?;
            (u32::from_le_bytes(mask), String::new())
        } else {
            return Err(Error::new("SSFW entry lacks a storage selector"));
        };
        let path = if name.is_empty() {
            format!("storage-{number}-{storage:#x}.img")
        } else {
            safe_member_path(&name)?
        };
        if entries
            .iter()
            .any(|entry| entry.path.eq_ignore_ascii_case(&path))
        {
            return Err(Error::new("Duplicate SSFW output name"));
        }
        entries.push(FirmwareEntry {
            name: path.clone(),
            path,
            source_offset: base,
            source_length: length,
            flash_offset_sectors: None,
            flash_size_sectors: None,
            storage_mask: Some(storage),
        });
    }
    if entries.is_empty() {
        return Err(Error::new("No usable firmware in SSFW package"));
    }
    Ok(entries)
}

async fn child(
    source: &mut (impl ByteSource + ?Sized),
    entry: &FirmwareEntry,
) -> Result<FirmwareIndex> {
    let mut member = Member {
        source,
        base: entry.source_offset,
        length: entry.source_length,
    };
    let mut signature = [0; 4];
    read_exact_at(&mut member, 0, &mut signature).await?;
    let mut index = inspect_single(&mut member, signature).await?;
    for e in &mut index.entries {
        e.source_offset += entry.source_offset;
    }
    if let Some(checksum) = &mut index.checksum {
        checksum.range.start += entry.source_offset;
        checksum.range.end += entry.source_offset;
    }
    index.info.format = "SSFW".into();
    index.rkaf_range = None;
    index.source_size = source.len();
    Ok(index)
}

pub(crate) async fn inspect(
    source: &mut (impl ByteSource + ?Sized),
    target: Option<u32>,
) -> Result<FirmwareIndex> {
    let mut entries = directory(source).await?;
    if let Some(mask) = target {
        if !mask.is_power_of_two() {
            return Err(Error::new("Unsupported SSFW target storage"));
        }
        let mut matches = entries.iter().filter(|entry| {
            entry
                .storage_mask
                .is_some_and(|s| s != u32::MAX && s & mask != 0)
        });
        let entry = matches
            .next()
            .ok_or_else(|| Error::new(format!("No SSFW firmware for storage mask {mask:#x}")))?;
        if matches.next().is_some() {
            return Err(Error::new(format!(
                "Multiple SSFW entries match storage mask {mask:#x}"
            )));
        }
        return child(source, entry).await;
    }

    // Before Maskrom has started a RAM Loader the storage is unknown. Only
    // offer a Loader that is byte-identical in every selectable sub-package.
    let mut index = child(source, &entries[0]).await?;
    let mut common = index.loader.and_then(|i| index.entries.get(i)).cloned();
    let expected = if let Some(loader) = &common {
        read_region(
            source,
            loader.source_offset,
            loader.source_length,
            LOADER_LIMIT,
        )
        .await?
    } else {
        Vec::new()
    };
    for entry in &entries[1..] {
        let other = child(source, entry).await?;
        if index.chip_code != other.chip_code {
            index.chip_code = None;
            index.info.chip_family = "Multiple".into();
            common = None;
        }
        if index.info.firmware_version != other.info.firmware_version {
            index.info.firmware_version = "Multiple".into();
        }
        if common.is_none() {
            continue;
        }
        let Some(loader) = other.loader.and_then(|i| other.entries.get(i)) else {
            common = None;
            continue;
        };
        if loader.source_length != expected.len() as u64
            || read_region(
                source,
                loader.source_offset,
                loader.source_length,
                LOADER_LIMIT,
            )
            .await?
                != expected
        {
            common = None;
        }
    }
    index.loader = common.map(|entry| {
        entries.push(entry);
        entries.len() - 1
    });
    if index.loader.is_none() {
        index.info.loader_version = "—".into();
    }
    index.entries = entries;
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{rkaf::RkafHeader, MemorySource};
    use futures::executor::block_on;

    fn package(stride: usize) -> MemorySource {
        let mut file = vec![0; 2048];
        file[..4].copy_from_slice(b"SSFW");
        file[8..12].copy_from_slice(&(stride as u32).to_le_bytes());
        file[16..20].copy_from_slice(&2u32.to_le_bytes());
        for (i, (mask, name)) in [(2u32, "mmc.img"), (0x100, "spi.img")]
            .into_iter()
            .enumerate()
        {
            let mut fw = vec![0; 2048];
            fw[..4].copy_from_slice(b"RKFW");
            fw[102..106].copy_from_slice(b"BOOT");
            for (offset, value) in [
                (0x19, 102u32),
                (0x1d, 128),
                (0x21, 2048),
                (0x25, 2052),
                (0x62, mask),
            ] {
                fw[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
            fw.extend_from_slice(&RkafHeader::default().encode().unwrap());
            fw.extend_from_slice(&[0; 4]);
            let base = file.len() as u64;
            let entry = &mut file[64 + i * stride..64 + (i + 1) * stride];
            entry[..8].copy_from_slice(&base.to_le_bytes());
            entry[8..16].copy_from_slice(&(fw.len() as u64).to_le_bytes());
            if stride == 64 {
                entry[16..20].copy_from_slice(&mask.to_le_bytes());
                entry[32..32 + name.len()].copy_from_slice(name.as_bytes());
            }
            file.extend(fw);
        }
        MemorySource(file)
    }

    #[test]
    fn short_and_named_members_use_absolute_offsets_and_only_share_identical_loaders() {
        block_on(async {
            for stride in [16, 32, 64] {
                let mut file = package(stride);
                let index = inspect(&mut file, None).await.unwrap();
                assert_eq!(index.loader, Some(2));
                assert_eq!(index.entries[2].source_offset, 2048 + 102);
                let other = inspect(&mut file, Some(0x100)).await.unwrap();
                let offset = other.entries[other.loader.unwrap()].source_offset;
                assert_eq!(offset, 2048 + 4100 + 102);
                file.0[offset as usize + 127] ^= 1;
                let separate = inspect(&mut file, None).await.unwrap();
                assert_eq!(separate.loader, None);
                assert_eq!(separate.entries.len(), 2);
                assert_eq!(separate.info.loader_version, "—");
            }
        });
    }

    #[test]
    fn skip_only_sentinel_entries_and_reject_ambiguous_targets() {
        block_on(async {
            let mut file = package(64);
            file.0[64..72].copy_from_slice(&u64::from(u32::MAX).to_le_bytes());
            assert!(inspect(&mut file, Some(0x100)).await.is_ok());
            assert!(inspect(&mut file, Some(2)).await.is_err());
            file.0[128..136].copy_from_slice(&u64::from(u32::MAX).to_le_bytes());
            assert!(inspect(&mut file, None).await.is_err());
            let mut file = package(64);
            file.0[144..148].copy_from_slice(&0x102u32.to_le_bytes());
            for mask in [0, 2, 0x102, u32::MAX] {
                assert!(inspect(&mut file, Some(mask)).await.is_err());
            }
        });
    }

    #[test]
    fn reject_unsafe_names_bad_tables_nested_and_cross_member_reads() {
        block_on(async {
            for (pos, value) in [
                (8, &[17][..]),
                (16, &[33]),
                (16, &[0]),
                (64, &[0; 8]),
                (72, &[255; 8]),
                (96, b"../evil"),
                (160, b"mmc.img"),
                (128, &2048u64.to_le_bytes()),
                (2048, b"SSFW"),
                (2048 + 0x25, &4096u32.to_le_bytes()),
            ] {
                let mut file = package(64);
                file.0[pos..pos + value.len()].copy_from_slice(value);
                assert!(inspect(&mut file, Some(2)).await.is_err(), "at {pos}");
            }
        });
    }
}
