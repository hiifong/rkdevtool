use rkdevtool_rockfile::boot::{RkBootEntry, RkBootHeader, RkBootHeaderBytes, RkBootHeaderEntry};
const SECTOR_SIZE: usize = 512;
const IDBLOCK_ALIGNMENT: usize = 2048;
const NAND_RAW_SECTOR_SIZE: usize = 528;
const NAND_IDBLOCK_COPIES: u32 = 5;
const NAND_IDBLOCK_RAW_WRITE_SECTOR_LIMIT: u32 = 0x800;
pub fn loader_entry_data(
    bytes: &[u8],
    entries: RkBootHeaderEntry,
    name: &str,
) -> Result<Option<Vec<u8>>, String> {
    if entries.size < 57 {
        return Err("Loader entry table is smaller than a boot entry".to_string());
    }

    for index in 0..entries.count {
        let entry_offset = u64::from(entries.offset)
            .checked_add(u64::from(entries.size) * u64::from(index))
            .ok_or_else(|| "Loader entry table offset overflows".to_string())?;
        let entry_offset = usize::try_from(entry_offset)
            .map_err(|_| "Loader entry table offset is too large".to_string())?;
        let entry_end = entry_offset
            .checked_add(57)
            .ok_or_else(|| "Loader entry table range overflows".to_string())?;
        let entry_bytes = bytes
            .get(entry_offset..entry_end)
            .ok_or_else(|| "Loader entry table is truncated".to_string())?;
        let entry = RkBootEntry::from_bytes(entry_bytes.try_into().unwrap());
        let entry_name = String::from_utf16_lossy(&entry.name)
            .trim_end_matches('\0')
            .to_string();
        if !entry_name.eq_ignore_ascii_case(name) {
            continue;
        }

        let start = entry.data_offset as usize;
        let end = start
            .checked_add(entry.data_size as usize)
            .ok_or_else(|| format!("Loader entry {name} range overflows"))?;
        return bytes
            .get(start..end)
            .map(|data| Some(data.to_vec()))
            .ok_or_else(|| format!("Loader entry {name} is truncated"));
    }
    Ok(None)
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
    let mut crc = 0u32;
    for byte in data {
        crc ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            };
        }
    }
    crc
}

pub fn new_idblock(
    mut head: Vec<u8>,
    mut boost: Option<Vec<u8>>,
    mut data: Vec<u8>,
    mut boot: Vec<u8>,
    rc4_enabled: bool,
) -> Result<Vec<u8>, String> {
    if rc4_enabled {
        rc4_full_sectors(&mut head);
        if let Some(boost) = boost.as_deref_mut() {
            rc4_full_sectors(boost);
        }
        rc4_full_sectors(&mut data);
        rc4_full_sectors(&mut boot);
    }
    let head_size = align_idblock_bytes(head.len())?;
    let boost_size = boost
        .as_ref()
        .map(|boost| align_idblock_bytes(boost.len()))
        .transpose()?
        .unwrap_or(0);
    let data_size = align_idblock_bytes(data.len())?;
    let boot_size = align_idblock_bytes(boot.len())?;
    let total = head_size
        .checked_add(boost_size)
        .and_then(|size| size.checked_add(data_size))
        .and_then(|size| size.checked_add(boot_size))
        .ok_or_else(|| "Loader IDBlock is too large".to_string())?;
    let mut idblock = vec![0u8; total];
    idblock[..head.len()].copy_from_slice(&head);
    let data_offset = head_size + boost_size;
    if let Some(boost) = boost {
        idblock[head_size..head_size + boost.len()].copy_from_slice(&boost);
    }
    idblock[data_offset..data_offset + data.len()].copy_from_slice(&data);
    let boot_offset = data_offset + data_size;
    idblock[boot_offset..boot_offset + boot.len()].copy_from_slice(&boot);
    Ok(idblock)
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
    let header_bytes: RkBootHeaderBytes = bytes
        .get(..102)
        .ok_or_else(|| "Loader is too small for a boot header".to_string())?
        .try_into()
        .unwrap();
    let header = RkBootHeader::from_bytes(&header_bytes)
        .ok_or_else(|| "Failed to parse Loader/Boot header".to_string())?;
    let flash_boot = loader_entry_data(bytes, header.entry_loader.clone(), "FlashBoot")?
        .ok_or_else(|| "Loader has no FlashBoot entry".to_string())?;
    let flash_data = loader_entry_data(bytes, header.entry_loader.clone(), "FlashData")?
        .ok_or_else(|| "Loader has no FlashData entry".to_string())?;
    let flash_head = loader_entry_data(bytes, header.entry_loader.clone(), "FlashHead")?;
    let rc4_enabled = header.rc4_flag != 0;

    match flash_head {
        Some(head) => {
            if !new_idb {
                return Err(
                    "Loader requires New IDBlock support, but the device does not provide it"
                        .to_string(),
                );
            }
            let flash_boost = loader_entry_data(bytes, header.entry_loader, "FlashBoost")?;
            let layout = if flash_boost.is_some() {
                "New IDBlock + FlashBoost"
            } else {
                "New IDBlock"
            };
            Ok((
                new_idblock(head, flash_boost, flash_data, flash_boot, rc4_enabled)?,
                layout,
            ))
        }
        None => Ok((
            legacy_idblock(flash_data, flash_boot, rc4_enabled)?,
            "legacy IDBlock",
        )),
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
        let mut idblock = legacy_idblock(vec![0x11; 512], vec![0x22; 512], false).unwrap();

        rc4_crypt(&mut idblock[..SECTOR_SIZE]);
        rc4_crypt(&mut idblock[SECTOR_SIZE * 2..SECTOR_SIZE * 3]);
        assert_eq!(&idblock[..4], &0x0ff0_aa55u32.to_le_bytes());
        assert_eq!(&idblock[506..508], &4u16.to_le_bytes());
        assert_eq!(&idblock[508..510], &8u16.to_le_bytes());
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
