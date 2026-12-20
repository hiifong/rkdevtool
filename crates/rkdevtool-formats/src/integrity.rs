//! Vendor file checksums detect damaged downloads. They do not authenticate
//! the publisher and do not replace the plan's independent SHA-256 binding.
use crate::{rkaf, Error, Result};
use md5::{Digest, Md5};
use std::ops::Range;

#[derive(Clone, Debug)]
pub struct FirmwareChecksum {
    pub(crate) range: Range<u64>,
    pub(crate) expected: Expected,
}

#[derive(Clone, Debug)]
pub(crate) enum Expected {
    Rkfw([u8; 32]),
    Rkaf(u32),
}

pub struct ChecksumVerifier {
    spec: FirmwareChecksum,
    md5: Md5,
    crc: u32,
    position: u64,
}

impl FirmwareChecksum {
    pub fn verifier(&self) -> ChecksumVerifier {
        ChecksumVerifier {
            spec: self.clone(),
            md5: Md5::new(),
            crc: 0,
            position: 0,
        }
    }
}

impl ChecksumVerifier {
    /// Feed consecutive chunks of the whole resource, including SSFW wrappers.
    pub fn update(&mut self, bytes: &[u8]) {
        let offset = self.position;
        self.position += bytes.len() as u64;
        let from = offset.max(self.spec.range.start);
        let to = self.position.min(self.spec.range.end);
        if from >= to {
            return;
        }
        let slice = &bytes[(from - offset) as usize..(to - offset) as usize];
        match self.spec.expected {
            Expected::Rkfw(_) => self.md5.update(slice),
            Expected::Rkaf(_) => self.crc = rkaf::update_crc(self.crc, slice),
        }
    }

    pub fn finish(self) -> Result<()> {
        if self.position < self.spec.range.end {
            return Err(Error::new("Firmware checksum input is truncated"));
        }
        match self.spec.expected {
            Expected::Rkfw(expected) => {
                let actual = format!("{:x}", self.md5.finalize());
                if !expected.eq_ignore_ascii_case(actual.as_bytes()) {
                    return Err(Error::new(format!(
                        "RKFW MD5 mismatch (expected {}, got {actual}); verify or re-download the firmware",
                        String::from_utf8_lossy(&expected)
                    )));
                }
            }
            Expected::Rkaf(expected) if self.crc != expected => {
                return Err(Error::new(format!(
                    "RKAF CRC mismatch (expected {expected:08x}, got {:08x}); verify or re-download the firmware",
                    self.crc
                )));
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn member_checksums_ignore_the_wrapper_and_cross_chunk_boundaries() {
        let container = b"SSFW123456789OTHER";
        for expected in [
            Expected::Rkfw(*b"25F9E794323B453885F5181F1B624D0B"),
            Expected::Rkaf(0x889a_9615),
        ] {
            let spec = FirmwareChecksum {
                range: 4..13,
                expected,
            };
            for size in 1..=container.len() {
                let mut verifier = spec.verifier();
                for chunk in container.chunks(size) {
                    verifier.update(chunk);
                }
                verifier.finish().unwrap();
            }
            for input in [b"SSFW12345678".as_slice(), b"SSFW123456780OTHER"] {
                let mut verifier = spec.verifier();
                verifier.update(input);
                assert!(verifier.finish().is_err());
            }
        }
    }
}
