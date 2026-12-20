//! Persistent boot copies for block-addressed storage, in RockUSB 512-byte sectors.
//! Physical NAND uses its own good-block search and OOB encoding.
use crate::{Error, Result};
use rkdevtool_formats::GptPartition;

#[derive(Clone, Debug)]
pub(crate) struct DirectIdBlock {
    pub bytes: Vec<u8>,
    pub starts: [u64; 2],
}

impl DirectIdBlock {
    pub fn plan(
        mut bytes: Vec<u8>,
        aligned_block: Option<u32>,
        nor: bool,
        sectors: u64,
        partitions: &[GptPartition],
    ) -> Result<Self> {
        let size = bytes.len().div_ceil(512) as u64;
        if size == 0 || !bytes.len().is_multiple_of(512) {
            return Err(Error::invalid("Invalid Loader IDBlock length"));
        }
        // With READ_IDB_CONFIG the first erase block is reserved and every
        // copy occupies a whole number of blocks. Without it use the ROM slots.
        let (first, stride) = match aligned_block {
            Some(0) => return Err(Error::invalid("Missing IDBlock erase-block geometry")),
            Some(block) => {
                let block = u64::from(block);
                (block, size.next_multiple_of(block))
            }
            None => (0x40, 0x400),
        };
        let mut second = first + stride;
        if nor {
            second = second.max(0x280).next_multiple_of(0x80);
        }
        let count = if aligned_block.is_some() {
            stride
        } else {
            size
        };
        if first + count > second || second + count > sectors {
            return Err(Error::invalid(
                "Loader IDBlock copies overlap or exceed storage capacity",
            ));
        }
        let starts = [first, second];
        for start in starts {
            for part in partitions {
                let end = part
                    .sector_count
                    .map(|length| part.start_sector.saturating_add(length))
                    .unwrap_or(sectors);
                if start < end && part.start_sector < start + count {
                    return Err(Error::invalid(format!(
                        "Partition {} overlaps IDBlock or GPT metadata at LBA {start:#x}",
                        part.name
                    )));
                }
            }
        }
        bytes.resize((count * 512) as usize, 0);
        Ok(Self { bytes, starts })
    }
}
