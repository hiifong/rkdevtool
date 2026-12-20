//! RKAF's fixed little-endian wire layout. Keeping this parser here avoids
//! pulling the upstream pack/unpack CLI and filesystem dependencies into WASM.

use crate::{Error, Result};

pub const UPDATE_HEADER_SIZE: usize = 2048;
pub const MAX_PARTS: usize = 16;

/// Rockchip's non-reflected CRC for Loader, legacy IDBlock and RKAF data.
/// Both vendor tools use 0x04c10db7, not GPT's IEEE polynomial.
pub fn update_crc(initial: u32, bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < table.len() {
            let mut value = (i as u32) << 24;
            let mut j = 0;
            while j < 8 {
                value = if value & 0x8000_0000 != 0 {
                    (value << 1) ^ 0x04c1_0db7
                } else {
                    value << 1
                };
                j += 1;
            }
            table[i] = value;
            i += 1;
        }
        table
    };
    bytes.iter().fold(initial, |crc, &byte| {
        (crc << 8) ^ TABLE[usize::from((crc >> 24) as u8 ^ byte)]
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RkafPart {
    pub name: [u8; 32],
    pub full_path: [u8; 60],
    pub flash_size: u32,
    pub part_offset: u32,
    pub flash_offset: u32,
    pub padded_size: u32,
    pub part_byte_count: u32,
}

impl RkafPart {
    // The last ten bytes of the 60-byte path may contain two independent
    // 'H'+little-endian word extensions. Never consume an H inside a long name.
    fn extended(&self, pos: usize, low: u32) -> Option<u64> {
        if self.full_path[pos] != b'H' || !self.full_path[..pos].contains(&0) {
            return None;
        }
        let high = number(&self.full_path, pos + 1);
        Some((u64::from(high) << 32) | u64::from(low))
    }
    pub(crate) fn extended_offset(&self) -> Option<u64> {
        self.extended(50, self.part_offset)
    }
    pub(crate) fn extended_length(&self) -> Option<u64> {
        self.extended(55, self.part_byte_count)
    }
}

impl Default for RkafPart {
    fn default() -> Self {
        Self {
            name: [0; 32],
            full_path: [0; 60],
            flash_size: 0,
            part_offset: 0,
            flash_offset: 0,
            padded_size: 0,
            part_byte_count: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RkafHeader {
    pub magic: [u8; 4],
    pub length: u32,
    pub model: [u8; 34],
    pub id: [u8; 30],
    pub manufacturer: [u8; 56],
    pub unknown1: u32,
    pub version: u32,
    pub num_parts: u32,
    pub parts: [RkafPart; MAX_PARTS],
    reserved: [u8; 116],
}

impl Default for RkafHeader {
    fn default() -> Self {
        Self {
            magic: *b"RKAF",
            length: 0,
            model: [0; 34],
            id: [0; 30],
            manufacturer: [0; 56],
            unknown1: 0,
            version: 0,
            num_parts: 0,
            parts: [RkafPart::default(); MAX_PARTS],
            reserved: [0; 116],
        }
    }
}

impl RkafHeader {
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < UPDATE_HEADER_SIZE {
            return Err(Error::new("RKAF header is truncated"));
        }
        let mut header = Self::default();
        header.magic.copy_from_slice(&bytes[..4]);
        if header.magic != *b"RKAF" {
            return Err(Error::new("Invalid RKAF signature"));
        }
        header.length = number(bytes, 4);
        header.model.copy_from_slice(&bytes[8..42]);
        header.id.copy_from_slice(&bytes[42..72]);
        header.manufacturer.copy_from_slice(&bytes[72..128]);
        header.unknown1 = number(bytes, 128);
        header.version = number(bytes, 132);
        header.num_parts = number(bytes, 136);
        if header.num_parts as usize > MAX_PARTS {
            return Err(Error::new("RKAF partition count exceeds its header"));
        }
        for (index, part) in header.parts.iter_mut().enumerate() {
            let bytes = &bytes[140 + index * 112..140 + (index + 1) * 112];
            part.name.copy_from_slice(&bytes[..32]);
            part.full_path.copy_from_slice(&bytes[32..92]);
            part.flash_size = number(bytes, 92);
            part.part_offset = number(bytes, 96);
            part.flash_offset = number(bytes, 100);
            part.padded_size = number(bytes, 104);
            part.part_byte_count = number(bytes, 108);
        }
        header.reserved.copy_from_slice(&bytes[1932..2048]);
        Ok(header)
    }

    pub fn encode(&self) -> Result<[u8; UPDATE_HEADER_SIZE]> {
        if self.num_parts as usize > MAX_PARTS {
            return Err(Error::new("RKAF partition count exceeds its header"));
        }
        let mut bytes = [0; UPDATE_HEADER_SIZE];
        bytes[..4].copy_from_slice(&self.magic);
        put(&mut bytes, 4, self.length);
        bytes[8..42].copy_from_slice(&self.model);
        bytes[42..72].copy_from_slice(&self.id);
        bytes[72..128].copy_from_slice(&self.manufacturer);
        put(&mut bytes, 128, self.unknown1);
        put(&mut bytes, 132, self.version);
        put(&mut bytes, 136, self.num_parts);
        for (index, part) in self.parts.iter().enumerate() {
            let bytes = &mut bytes[140 + index * 112..140 + (index + 1) * 112];
            bytes[..32].copy_from_slice(&part.name);
            bytes[32..92].copy_from_slice(&part.full_path);
            for (offset, value) in [
                (92, part.flash_size),
                (96, part.part_offset),
                (100, part.flash_offset),
                (104, part.padded_size),
                (108, part.part_byte_count),
            ] {
                put(bytes, offset, value);
            }
        }
        bytes[1932..2048].copy_from_slice(&self.reserved);
        Ok(bytes)
    }
}

fn number(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
fn put(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

/// Recover a low-u32 byte count within the allocation retained by Rockchip's header.
pub fn recover_true_size(stored: u32, available: u64) -> u64 {
    let stored = u64::from(stored);
    if available <= stored {
        stored
    } else {
        stored + (((available - stored) >> 32) << 32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wire_fields_are_little_endian_and_reserved_bytes_roundtrip() {
        let mut bytes = [0; UPDATE_HEADER_SIZE];
        bytes[..4].copy_from_slice(b"RKAF");
        bytes[136..140].copy_from_slice(&1u32.to_le_bytes());
        bytes[140 + 96..140 + 100].copy_from_slice(&0x12345678u32.to_le_bytes());
        bytes[1932..].fill(0xa5);
        let header = RkafHeader::decode(&bytes).unwrap();
        assert_eq!(header.parts[0].part_offset, 0x12345678);
        assert_eq!(header.encode().unwrap(), bytes);
    }
    #[test]
    fn rejects_truncated_and_excessive_partition_headers() {
        assert!(RkafHeader::decode(&[0; 2047]).is_err());
        let header = RkafHeader {
            num_parts: 17,
            ..RkafHeader::default()
        };
        assert!(header.encode().is_err());
    }
    #[test]
    fn reconstructs_sizes_above_four_gib_without_allocating_them() {
        assert_eq!(
            recover_true_size(0x1000, (1u64 << 32) + 0x2000),
            (1u64 << 32) + 0x1000
        );
    }
}
