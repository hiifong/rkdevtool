//! Bounded pure-Rust Zstandard stream adapter. Ruzstd's high-level reader handles
//! one frame; disk images also need concatenated and skippable frame support.
use std::io::{self, BufReader, Cursor, Read};

use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};

const MAX_WINDOW_SIZE: u64 = 128 * 1024 * 1024;
const FRAME_MAGIC: u32 = 0xfd2f_b528;
const SKIP_MAGIC_START: u32 = 0x184d_2a50;
const SKIP_MAGIC_END: u32 = 0x184d_2a5f;

pub(crate) struct DiskZstdReader<R: Read> {
    input: BufReader<R>,
    decoder: FrameDecoder,
    active: bool,
    finished: bool,
    failed: bool,
    frame_bytes: u64,
    expected_bytes: Option<u64>,
}

impl<R: Read> DiskZstdReader<R> {
    /// Initialization is lazy: decoding errors are returned from `Read`.
    pub(crate) fn new(input: R) -> Self {
        let mut decoder = FrameDecoder::new();
        decoder.set_max_window_size(MAX_WINDOW_SIZE);
        Self {
            input: BufReader::new(input),
            decoder,
            active: false,
            finished: false,
            failed: false,
            frame_bytes: 0,
            expected_bytes: None,
        }
    }

    fn start_frame(&mut self) -> io::Result<()> {
        loop {
            let mut magic = [0; 4];
            // A clean EOF is allowed only at a complete frame boundary.
            match self.input.read_exact(&mut magic[..1]) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    self.finished = true;
                    return Ok(());
                }
                Err(error) => return Err(error),
            }
            self.input.read_exact(&mut magic[1..])?;
            match u32::from_le_bytes(magic) {
                FRAME_MAGIC => {
                    let mut descriptor = [0];
                    self.input.read_exact(&mut descriptor)?;
                    if descriptor[0] & 0x08 != 0 {
                        return Err(invalid("Zstandard frame sets a reserved header bit"));
                    }
                    // Replay the bytes inspected above so the decoder still
                    // validates the complete header before allocating a window.
                    let mut prefix = [0; 5];
                    prefix[..4].copy_from_slice(&magic);
                    prefix[4] = descriptor[0];
                    let header = Cursor::new(prefix).chain(&mut self.input);
                    self.decoder.init(header).map_err(invalid)?;
                    let has_content_size = descriptor[0] & 0xe0 != 0;
                    self.expected_bytes = has_content_size.then(|| self.decoder.content_size());
                    self.frame_bytes = 0;
                    self.active = true;
                    return Ok(());
                }
                SKIP_MAGIC_START..=SKIP_MAGIC_END => {
                    let mut length = [0; 4];
                    self.input.read_exact(&mut length)?;
                    let length = u64::from(u32::from_le_bytes(length));
                    // Skippable metadata is discarded through a bounded I/O
                    // buffer, never allocated according to its declared size.
                    let copied = io::copy(&mut self.input.by_ref().take(length), &mut io::sink())?;
                    if copied != length {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "Truncated Zstandard skippable frame",
                        ));
                    }
                }
                _ => return Err(invalid("Unexpected data after a Zstandard frame")),
            }
        }
    }

    fn finish_frame(&mut self) -> io::Result<()> {
        if self
            .expected_bytes
            .is_some_and(|expected| expected != self.frame_bytes)
        {
            return Err(invalid(
                "Zstandard decoded size differs from its frame header",
            ));
        }
        // Ruzstd exposes the stored and calculated checksums separately. It
        // does not compare them itself, so callers must check before EOF.
        if let Some(stored) = self.decoder.get_checksum_from_data() {
            if self.decoder.get_calculated_checksum() != Some(stored) {
                return Err(invalid("Zstandard content checksum mismatch"));
            }
        }
        self.active = false;
        Ok(())
    }

    fn read_inner(&mut self, output: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.finished {
                return Ok(0);
            }
            if !self.active {
                self.start_frame()?;
                continue;
            }
            if self.decoder.can_collect() > 0 {
                let count = self.decoder.read(output)?;
                self.frame_bytes = self
                    .frame_bytes
                    .checked_add(count as u64)
                    .ok_or_else(|| invalid("Zstandard decoded size overflows"))?;
                if self
                    .expected_bytes
                    .is_some_and(|expected| self.frame_bytes > expected)
                {
                    return Err(invalid("Zstandard output exceeds its declared frame size"));
                }
                return Ok(count);
            }
            if self.decoder.is_finished() {
                self.finish_frame()?;
                continue;
            }
            self.decoder
                .decode_blocks(&mut self.input, BlockDecodingStrategy::UptoBlocks(1))
                .map_err(invalid)?;
        }
    }
}

impl<R: Read> Read for DiskZstdReader<R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        if self.failed {
            return Err(invalid("Zstandard stream failed on a previous read"));
        }
        let result = self.read_inner(output);
        if result.is_err() {
            self.failed = true;
        }
        result
    }
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // A single-segment frame containing one final raw block. This fixture is
    // built from the wire format independently of the implementation's decoder.
    fn raw_frame(data: &[u8]) -> Vec<u8> {
        assert!(data.len() <= 255);
        let mut frame = FRAME_MAGIC.to_le_bytes().to_vec();
        frame.extend_from_slice(&[0x20, data.len() as u8]);
        let block_header = ((data.len() as u32) << 3) | 1;
        frame.extend_from_slice(&block_header.to_le_bytes()[..3]);
        frame.extend_from_slice(data);
        frame
    }
    fn skip_frame(data: &[u8]) -> Vec<u8> {
        let mut frame = SKIP_MAGIC_END.to_le_bytes().to_vec();
        frame.extend_from_slice(&(data.len() as u32).to_le_bytes());
        frame.extend_from_slice(data);
        frame
    }
    fn decode(data: &[u8]) -> io::Result<Vec<u8>> {
        let mut reader = DiskZstdReader::new(data);
        let mut output = Vec::new();
        reader.read_to_end(&mut output)?;
        Ok(output)
    }

    #[test]
    fn decodes_concatenated_frames_and_skips_metadata_between_them() {
        let mut data = skip_frame(b"leading metadata");
        data.extend(raw_frame(b"first"));
        data.extend(skip_frame(b"ignored"));
        data.extend(raw_frame(b"second"));
        data.extend(raw_frame(b""));
        data.extend(skip_frame(b"trailing metadata"));
        assert_eq!(decode(&data).unwrap(), b"firstsecond");
    }

    #[test]
    fn truncated_frames_and_trailing_nonframes_are_rejected() {
        let frame = raw_frame(b"payload");
        for end in 1..frame.len() {
            assert!(decode(&frame[..end]).is_err(), "accepted prefix {end}");
        }
        for suffix in [b"garbage".as_slice(), b"\x28"] {
            let mut data = frame.clone();
            data.extend(suffix);
            assert!(decode(&data).is_err());
        }
        let skip = skip_frame(b"metadata");
        for end in 1..skip.len() {
            assert!(decode(&skip[..end]).is_err(), "accepted skip prefix {end}");
        }
    }

    #[test]
    fn verifies_checksums_for_compressed_frames() {
        let input = vec![b'x'; 16 * 1024];
        let frame = ruzstd::encoding::compress_to_vec(
            input.as_slice(),
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        assert_eq!(decode(&frame).unwrap(), input);
        let mut concatenated = frame.clone();
        concatenated.extend_from_slice(&frame);
        assert_eq!(decode(&concatenated).unwrap(), input.repeat(2));
        assert!(decode(&frame[..frame.len() - 1]).is_err());
        let mut corrupted = frame;
        *corrupted.last_mut().unwrap() ^= 1;
        let error = decode(&corrupted).unwrap_err();
        assert!(error.to_string().contains("checksum"));
    }

    #[test]
    fn invalid_declared_sizes_and_excessive_windows_fail() {
        let mut frame = raw_frame(b"hello");
        frame[5] = 4;
        assert!(decode(&frame).is_err());
        let mut frame = FRAME_MAGIC.to_le_bytes().to_vec();
        frame.extend_from_slice(&[0, 0x90]); // 256 MiB non-single-segment window
        assert!(decode(&frame).unwrap_err().to_string().contains("window"));
        let mut frame = raw_frame(b"hello");
        frame[4] |= 8;
        assert!(decode(&frame).unwrap_err().to_string().contains("reserved"));
    }

    #[test]
    fn short_underlying_reads_and_empty_output_buffers_preserve_stream_state() {
        struct ShortReader<R>(R);
        impl<R: Read> Read for ShortReader<R> {
            fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
                let count = bytes.len().min(1);
                self.0.read(&mut bytes[..count])
            }
        }
        let data = raw_frame(b"short reads");
        let mut reader = DiskZstdReader::new(ShortReader(data.as_slice()));
        assert_eq!(reader.read(&mut []).unwrap(), 0);
        let mut output = Vec::new();
        let mut byte = [0];
        while reader.read(&mut byte).unwrap() != 0 {
            output.push(byte[0]);
        }
        assert_eq!(output, b"short reads");
        assert_eq!(reader.read(&mut byte).unwrap(), 0);
    }
}
