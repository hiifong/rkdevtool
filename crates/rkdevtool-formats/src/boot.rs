use rkdevtool_rockfile::boot::{RkBootEntry, RkBootHeader, RkBootHeaderBytes, RkBootHeaderEntry};
const SECTOR_SIZE: usize = 512;
const IDBLOCK_ALIGNMENT: usize = 2048;
const NAND_RAW_SECTOR_SIZE: usize = 528;
const NAND_IDBLOCK_COPIES: u32 = 5;
const NAND_IDBLOCK_RAW_WRITE_SECTOR_LIMIT: u32 = 0x800;

/// Validate every table before the first RAM transfer or persistent IDBlock.
/// BOOT and LDR both end with the vendor CRC of all preceding bytes.
pub fn checked_loader_header(bytes: &[u8]) -> Result<RkBootHeader, String> {
    let raw: &RkBootHeaderBytes = bytes.first_chunk().ok_or("Loader header is truncated")?;
    let header = RkBootHeader::from_bytes(raw).ok_or("Invalid Rockchip Loader header")?;
    let (payload, trailer) = bytes.split_at(bytes.len() - 4);
    let mut ranges = Vec::new();
    ranges.push(0..raw.len());
    for table in [&header.entry_471, &header.entry_472, &header.entry_loader] {
        if table.count == 0 {
            continue;
        }
        if table.size < 57 {
            return Err("Loader entry size is invalid".into());
        }
        let start = table.offset as usize;
        let end = start
            .checked_add(usize::from(table.count) * usize::from(table.size))
            .filter(|end| *end <= payload.len())
            .ok_or("Loader entry table is truncated")?;
        ranges.push(start..end);
        for raw in payload[start..end].chunks_exact(usize::from(table.size)) {
            let entry = RkBootEntry::from_bytes(raw.first_chunk().unwrap());
            let offset = entry.data_offset as usize;
            let end = offset
                .checked_add(entry.data_size as usize)
                .filter(|end| *end > offset && *end <= payload.len())
                .ok_or("Loader entry data is truncated")?;
            ranges.push(offset..end);
        }
    }
    ranges.sort_unstable_by_key(|range| range.start);
    if ranges.windows(2).any(|pair| pair[0].end > pair[1].start) {
        return Err("Loader tables or component data overlap".into());
    }
    if rockchip_crc32(payload).to_le_bytes() != trailer {
        return Err("Loader CRC mismatch; verify or re-download the Loader".into());
    }
    Ok(header)
}

fn loader_components(
    bytes: &[u8],
    entries: RkBootHeaderEntry,
) -> Result<Vec<(String, &[u8])>, String> {
    if entries.size < 57 || entries.offset < 102 {
        return Err("Invalid Loader entry table position or stride".into());
    }
    let table_end = (entries.offset as usize)
        .checked_add(usize::from(entries.size) * usize::from(entries.count))
        .filter(|&end| end <= bytes.len())
        .ok_or("Loader entry table is truncated")?;
    let mut components = Vec::new();
    let mut ranges = Vec::new();
    for index in 0..entries.count {
        let pos = (entries.offset as usize)
            .checked_add(usize::from(entries.size) * usize::from(index))
            .ok_or("Loader entry offset overflows")?;
        let raw = bytes
            .get(pos..)
            .and_then(|b| b.first_chunk())
            .ok_or("Loader entry table is truncated")?;
        let entry = RkBootEntry::from_bytes(raw);
        let name = String::from_utf16_lossy(&entry.name)
            .trim_end_matches('\0')
            .to_owned();
        let data = bytes
            .get(entry.data_offset as usize..)
            .and_then(|b| b.get(..entry.data_size as usize))
            .filter(|b| !b.is_empty())
            .ok_or_else(|| format!("Loader entry {name} is truncated or empty"))?;
        let start = entry.data_offset as usize;
        let end = start + data.len(); // slice bounds were checked above
        if start < table_end || ranges.iter().any(|&(a, b)| start < b && a < end) {
            return Err(format!(
                "Loader component {name} overlaps metadata or another component"
            ));
        }
        ranges.push((start, end));
        components.push((name, data));
    }
    Ok(components)
}

pub fn loader_entry_data(
    bytes: &[u8],
    entries: RkBootHeaderEntry,
    name: &str,
) -> Result<Option<Vec<u8>>, String> {
    Ok(loader_components(bytes, entries)?
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, data)| data.to_vec()))
}

pub fn align_idblock_bytes(byte_count: usize) -> Result<usize, String> {
    byte_count
        .checked_add(IDBLOCK_ALIGNMENT - 1)
        .map(|size| size & !(IDBLOCK_ALIGNMENT - 1))
        .ok_or_else(|| "Loader IDBlock is too large".to_string())
}

fn rc4_crypt(data: &mut [u8]) {
    const KEY: [u8; 16] = [124, 78, 3, 4, 85, 5, 9, 7, 45, 44, 123, 56, 23, 13, 23, 17];
    let mut state = [0u8; 256];
    for (index, value) in state.iter_mut().enumerate() {
        *value = index as u8;
    }
    let mut j = 0usize;
    for index in 0..256 {
        j = (j + usize::from(state[index]) + usize::from(KEY[index & 0x0f])) & 0xff;
        state.swap(index, j);
    }
    let mut i = 0usize;
    j = 0;
    for value in data {
        i = (i + 1) & 0xff;
        j = (j + usize::from(state[i])) & 0xff;
        state.swap(i, j);
        *value ^= state[(usize::from(state[i]) + usize::from(state[j])) & 0xff];
    }
}

fn rc4_full_sectors(data: &mut [u8]) {
    for sector in data.as_chunks_mut::<SECTOR_SIZE>().0 {
        rc4_crypt(sector);
    }
}

fn crc16_ccitt(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for byte in data {
        crc ^= u16::from(*byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn rockchip_crc32(data: &[u8]) -> u32 {
    crate::rkaf::update_crc(0, data)
}

fn assemble_idblock<'a>(
    components: impl IntoIterator<Item = &'a [u8]>,
    rc4_enabled: bool,
) -> Result<Vec<u8>, String> {
    let mut result = Vec::new();
    for bytes in components {
        let offset = result.len();
        let aligned = align_idblock_bytes(bytes.len())?;
        result
            .try_reserve(aligned)
            .map_err(|_| "Loader IDBlock is too large")?;
        result.extend_from_slice(bytes);
        if rc4_enabled {
            rc4_full_sectors(&mut result[offset..]);
        }
        result.resize(offset + aligned, 0);
    }
    Ok(result)
}

pub fn new_idblock(
    head: Vec<u8>,
    boost: Option<Vec<u8>>,
    data: Vec<u8>,
    boot: Vec<u8>,
    rc4_enabled: bool,
) -> Result<Vec<u8>, String> {
    assemble_idblock(
        [
            Some(head.as_slice()),
            boost.as_deref(),
            Some(&data),
            Some(&boot),
        ]
        .into_iter()
        .flatten(),
        rc4_enabled,
    )
}

pub fn legacy_idblock(
    mut data: Vec<u8>,
    mut boot: Vec<u8>,
    rc4_enabled: bool,
) -> Result<Vec<u8>, String> {
    let data_sectors = align_idblock_bytes(data.len())? / SECTOR_SIZE;
    let boot_sectors = align_idblock_bytes(boot.len())? / SECTOR_SIZE;
    let data_sectors = u16::try_from(data_sectors)
        .map_err(|_| "Loader data is too large for a legacy IDBlock".to_string())?;
    let boot_sectors = u16::try_from(boot_sectors)
        .map_err(|_| "Loader code is too large for a legacy IDBlock".to_string())?;
    let code_sectors = data_sectors
        .checked_add(boot_sectors)
        .ok_or_else(|| "Legacy IDBlock sector count overflows".to_string())?;
    if rc4_enabled {
        rc4_full_sectors(&mut data);
        rc4_full_sectors(&mut boot);
    }

    let mut idblock = vec![0u8; (4 + usize::from(code_sectors)) * SECTOR_SIZE];
    let mut sector0 = [0u8; SECTOR_SIZE];
    sector0[..4].copy_from_slice(&0x0ff0_aa55u32.to_le_bytes());
    sector0[8..12].copy_from_slice(&(rc4_enabled as u32).to_le_bytes());
    sector0[12..14].copy_from_slice(&4u16.to_le_bytes());
    sector0[14..16].copy_from_slice(&4u16.to_le_bytes());
    sector0[506..508].copy_from_slice(&data_sectors.to_le_bytes());
    sector0[508..510].copy_from_slice(&code_sectors.to_le_bytes());

    let mut sector1 = [0u8; SECTOR_SIZE];
    sector1[..2].copy_from_slice(&0x000cu16.to_le_bytes());
    sector1[2..4].copy_from_slice(&0xffffu16.to_le_bytes());
    sector1[10..14].copy_from_slice(&0x3832_4b52u32.to_le_bytes());

    let mut sector2 = [0u8; SECTOR_SIZE];
    sector2[491..494].copy_from_slice(b"VC\0");
    sector2[494..496].copy_from_slice(&crc16_ccitt(&sector0).to_le_bytes());
    sector2[496..498].copy_from_slice(&crc16_ccitt(&sector1).to_le_bytes());
    sector2[506..510].copy_from_slice(b"CRC\0");

    idblock[..SECTOR_SIZE].copy_from_slice(&sector0);
    idblock[SECTOR_SIZE..SECTOR_SIZE * 2].copy_from_slice(&sector1);
    idblock[SECTOR_SIZE * 4..SECTOR_SIZE * 4 + data.len()].copy_from_slice(&data);
    let boot_start = SECTOR_SIZE * (4 + usize::from(data_sectors));
    idblock[boot_start..boot_start + boot.len()].copy_from_slice(&boot);
    sector2[498..502].copy_from_slice(&rockchip_crc32(&idblock[SECTOR_SIZE * 4..]).to_le_bytes());
    sector2[510..512]
        .copy_from_slice(&crc16_ccitt(&idblock[SECTOR_SIZE * 3..SECTOR_SIZE * 4]).to_le_bytes());
    idblock[SECTOR_SIZE * 2..SECTOR_SIZE * 3].copy_from_slice(&sector2);
    rc4_crypt(&mut idblock[..SECTOR_SIZE]);
    rc4_crypt(&mut idblock[SECTOR_SIZE * 2..SECTOR_SIZE * 3]);
    rc4_crypt(&mut idblock[SECTOR_SIZE * 3..SECTOR_SIZE * 4]);
    Ok(idblock)
}

pub fn build_loader_idblock(
    bytes: &[u8],
    new_idb: bool,
) -> Result<(Vec<u8>, &'static str), String> {
    let header = checked_loader_header(bytes)?;
    let mut components = loader_components(bytes, header.entry_loader)?;
    let rc4_enabled = header.rc4_flag != 0;
    let find = |name: &str| {
        components
            .iter()
            .position(|(n, _)| n.eq_ignore_ascii_case(name))
    };
    if let Some(head) = find("FlashHead") {
        if !new_idb {
            return Err(
                "Loader requires New IDBlock support, but the device does not provide it".into(),
            );
        }
        if components.len() < 2
            || components
                .iter()
                .skip(head + 1)
                .any(|(n, _)| n.eq_ignore_ascii_case("FlashHead"))
        {
            return Err("Invalid FlashHead count or missing Loader payload".into());
        }
        let layout = if find("FlashBoost").is_some() {
            "New IDBlock + FlashBoost"
        } else {
            "New IDBlock"
        };
        // FlashHead comes first; all remaining components keep the vendor table order.
        components[..=head].rotate_right(1);
        let image = assemble_idblock(components.into_iter().map(|(_, data)| data), rc4_enabled)?;
        Ok((image, layout))
    } else {
        let boot = find("FlashBoot").ok_or("Loader has no FlashBoot entry")?;
        let data = find("FlashData").ok_or("Loader has no FlashData entry")?;
        Ok((
            legacy_idblock(
                components[data].1.to_vec(),
                components[boot].1.to_vec(),
                rc4_enabled,
            )?,
            "legacy IDBlock",
        ))
    }
}

pub fn nand_page_ecc(data_and_oob_header: &[u8]) -> [u8; 13] {
    debug_assert_eq!(data_and_oob_header.len(), SECTOR_SIZE + 3);

    const FEEDBACK: [u32; 4] = [0x4c3d_56ac, 0x97dc_b25b, 0x6ac1_0939, 0x0000_000b];
    let mut state = [0u32; 4];
    for byte in data_and_oob_header {
        for bit_index in 0..8 {
            let bit = ((u32::from(*byte) >> bit_index) ^ state[0]) & 1;
            let previous = state;
            state[0] = ((previous[0] >> 1) | (previous[1] << 31)) ^ (bit * FEEDBACK[0]);
            state[1] = ((previous[1] >> 1) | (previous[2] << 31)) ^ (bit * FEEDBACK[1]);
            state[2] = ((previous[2] >> 1) | (previous[3] << 31)) ^ (bit * FEEDBACK[2]);
            state[3] = ((previous[3] >> 1) ^ (bit * FEEDBACK[3])) | (bit << 7);
        }
    }

    state[0] ^= 0x529d_8c4e;
    state[1] ^= 0xcb7c_6c2d;
    state[2] ^= 0x1914_12c3;
    state[3] ^= 0x37;

    let mut ecc = [0u8; 13];
    ecc[..4].copy_from_slice(&state[0].to_le_bytes());
    ecc[4..8].copy_from_slice(&state[1].to_le_bytes());
    ecc[8..12].copy_from_slice(&state[2].to_le_bytes());
    ecc[12] = state[3] as u8;
    ecc
}

pub fn make_nand_idblock_pages(idblock: &[u8]) -> Result<Vec<u8>, String> {
    if idblock.is_empty() || !idblock.len().is_multiple_of(SECTOR_SIZE) {
        return Err("Loader IDBlock must contain complete 512-byte sectors".to_string());
    }

    let page_count = idblock.len() / SECTOR_SIZE;
    let raw_size = page_count
        .checked_mul(NAND_RAW_SECTOR_SIZE)
        .ok_or_else(|| "Loader IDBlock is too large for raw NAND pages".to_string())?;
    let mut pages = vec![0xff; raw_size];
    for (page_index, (source, page)) in idblock
        .as_chunks::<SECTOR_SIZE>()
        .0
        .iter()
        .zip(pages.as_chunks_mut::<NAND_RAW_SECTOR_SIZE>().0)
        .enumerate()
    {
        page[..SECTOR_SIZE].copy_from_slice(source);
        page[SECTOR_SIZE..SECTOR_SIZE + 2].copy_from_slice(&[0xff, 0xff]);
        page[SECTOR_SIZE + 2] = if page_index == 0 { 0x69 } else { 0xff };
        let ecc = nand_page_ecc(&page[..SECTOR_SIZE + 3]);
        page[SECTOR_SIZE + 3..].copy_from_slice(&ecc);
    }
    Ok(pages)
}

pub fn nand_idblock_copy_count(block_size: u32, blocks_per_copy: u32) -> u32 {
    let sectors_per_copy = block_size.saturating_mul(blocks_per_copy);
    if sectors_per_copy == 0 {
        return 0;
    }
    (NAND_IDBLOCK_RAW_WRITE_SECTOR_LIMIT / sectors_per_copy).min(NAND_IDBLOCK_COPIES)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_idblock_includes_all_loader_entries_in_table_order_after_head() {
        let mut bytes = vec![0; 512];
        bytes[..6].copy_from_slice(b"LDR \x66\0");
        bytes[37..43].copy_from_slice(&[4, 102, 0, 0, 0, 57]);
        for (i, name) in ["FlashData", "FlashHead", "Future", "FlashBoot"]
            .iter()
            .enumerate()
        {
            let start = 102 + i * 57;
            bytes[start] = 57;
            for (n, ch) in name.bytes().enumerate() {
                bytes[start + 5 + n * 2] = ch;
            }
            bytes[start + 45..start + 49].copy_from_slice(&(400u32 + i as u32).to_le_bytes());
            bytes[start + 49] = 1;
            bytes[400 + i] = i as u8 + 1;
        }
        bytes.extend_from_slice(&rockchip_crc32(&bytes).to_le_bytes());
        let (idb, _) = build_loader_idblock(&bytes, true).unwrap();
        assert_eq!(
            idb.as_chunks::<2048>()
                .0
                .iter()
                .map(|s| s[0])
                .collect::<Vec<_>>(),
            [2, 1, 3, 4]
        );
        assert!(build_loader_idblock(&bytes, false).is_err());
        for offset in [10u32, 200, 400] {
            let mut invalid = bytes.clone();
            invalid[102 + 57 + 45..102 + 57 + 49].copy_from_slice(&offset.to_le_bytes());
            assert!(build_loader_idblock(&invalid, true).is_err());
        }
        bytes[102 + 2 * 57 + 46] = 0xff;
        assert!(build_loader_idblock(&bytes, true).is_err());
    }

    #[test]
    fn new_idblock_aligns_each_loader_component_to_four_sectors() {
        let idblock = new_idblock(vec![1; 512], None, vec![2; 513], vec![3; 2048], false).unwrap();

        assert_eq!(idblock.len(), 2048 * 3);
        assert_eq!(&idblock[..512], &[1; 512]);
        assert_eq!(&idblock[2048..2048 + 513], &[2; 513]);
        assert_eq!(&idblock[4096..4096 + 2048], &[3; 2048]);
    }

    #[test]
    fn new_idblock_places_flash_boost_before_flash_data() {
        let idblock = new_idblock(
            vec![1; 512],
            Some(vec![2; 512]),
            vec![3; 512],
            vec![4; 512],
            false,
        )
        .unwrap();

        assert_eq!(idblock.len(), 2048 * 4);
        assert_eq!(&idblock[..512], &[1; 512]);
        assert_eq!(&idblock[2048..2048 + 512], &[2; 512]);
        assert_eq!(&idblock[4096..4096 + 512], &[3; 512]);
        assert_eq!(&idblock[6144..6144 + 512], &[4; 512]);
    }

    #[test]
    fn legacy_idblock_has_the_official_header_after_rc4_decoding() {
        assert_eq!(rockchip_crc32(b"123456789"), 0x889a_9615);
        let mut idblock = legacy_idblock(vec![0x11; 512], vec![0x22; 512], false).unwrap();

        rc4_crypt(&mut idblock[..SECTOR_SIZE]);
        rc4_crypt(&mut idblock[SECTOR_SIZE * 2..SECTOR_SIZE * 3]);
        assert_eq!(&idblock[..4], &0x0ff0_aa55u32.to_le_bytes());
        assert_eq!(&idblock[506..508], &4u16.to_le_bytes());
        assert_eq!(&idblock[508..510], &8u16.to_le_bytes());
        assert_eq!(
            &idblock[2 * SECTOR_SIZE + 498..2 * SECTOR_SIZE + 502],
            &0x887d_ae6du32.to_le_bytes()
        );
        assert_eq!(&idblock[SECTOR_SIZE * 4..SECTOR_SIZE * 5], &[0x11; 512]);
        assert_eq!(&idblock[SECTOR_SIZE * 8..SECTOR_SIZE * 9], &[0x22; 512]);
    }

    #[test]
    fn nand_page_ecc_matches_upgrade_tool() {
        let mut data_and_oob_header = [0xff; SECTOR_SIZE + 3];
        data_and_oob_header[SECTOR_SIZE + 2] = 0x69;

        assert_eq!(
            nand_page_ecc(&data_and_oob_header),
            [0x46, 0x4b, 0xb0, 0xee, 0x89, 0x31, 0xf0, 0x1e, 0x0e, 0x77, 0x62, 0x3c, 0xbc,]
        );
    }

    #[test]
    fn raw_nand_idblock_copy_count_respects_loader_write_window() {
        // RK3506's 256-sector erase blocks place copy 5 at raw sector 0x800,
        // where its USB plug loader no longer accepts WriteSector requests.
        assert_eq!(nand_idblock_copy_count(256, 2), 4);
        assert_eq!(nand_idblock_copy_count(128, 2), 5);
    }

    #[test]
    fn nand_idblock_pages_include_oob_and_ecc() {
        let pages = make_nand_idblock_pages(&[0xff; SECTOR_SIZE * 2]).unwrap();
        assert_eq!(pages.len(), NAND_RAW_SECTOR_SIZE * 2);
        assert_eq!(&pages[..SECTOR_SIZE], &[0xff; SECTOR_SIZE]);
        assert_eq!(&pages[SECTOR_SIZE..SECTOR_SIZE + 3], &[0xff, 0xff, 0x69]);
        assert_eq!(
            &pages[SECTOR_SIZE + 3..NAND_RAW_SECTOR_SIZE],
            &[0x46, 0x4b, 0xb0, 0xee, 0x89, 0x31, 0xf0, 0x1e, 0x0e, 0x77, 0x62, 0x3c, 0xbc]
        );
        assert_eq!(
            &pages[NAND_RAW_SECTOR_SIZE + SECTOR_SIZE..NAND_RAW_SECTOR_SIZE + SECTOR_SIZE + 3],
            &[0xff, 0xff, 0xff]
        );
    }
}
