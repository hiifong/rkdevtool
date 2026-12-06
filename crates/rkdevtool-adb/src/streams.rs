use std::{
    fs::File,
    io::{Read, Write},
    time::{Duration, Instant},
};

use crate::{types::WorkerMessage, AdbError, AdbEvent, Result};

const MAX_CAPTURE_BYTES: usize = 512 * 1024;
const TEXT_CHUNK_BYTES: usize = 16 * 1024;

pub(crate) fn emit(message: &WorkerMessage) -> Result<()> {
    let bytes = serde_json::to_vec(message)?;
    if bytes.len() + 1 > crate::service::MAX_FRAME_BYTES {
        return Err(AdbError::new(
            "output_limit",
            "ADB response exceeded the frame size limit",
        ));
    }
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&bytes)?;
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    Ok(())
}

/// Captures a small result while streaming UTF-8 incrementally without splitting multibyte characters.
pub(crate) struct TextOutput {
    capture: Vec<u8>,
    pending: Vec<u8>,
    stream: bool,
    kind: &'static str,
    truncated: bool,
}

impl TextOutput {
    pub(crate) fn new(stream: bool) -> Self {
        Self::with_kind(stream, "stdout")
    }
    pub(crate) fn with_kind(stream: bool, kind: &'static str) -> Self {
        Self {
            capture: Vec::new(),
            pending: Vec::new(),
            stream,
            kind,
            truncated: false,
        }
    }
    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.capture).into_owned()
    }
    pub(crate) fn truncated(&self) -> bool {
        self.truncated
    }
    pub(crate) fn finish(&mut self) -> std::io::Result<()> {
        if !self.pending.is_empty() {
            let text = String::from_utf8_lossy(&self.pending).into_owned();
            self.pending.clear();
            self.emit_text(text)?;
        }
        Ok(())
    }
    fn emit_text(&self, text: String) -> std::io::Result<()> {
        if self.stream && !text.is_empty() {
            emit(&WorkerMessage::Event {
                event: AdbEvent::text(self.kind, text),
            })
            .map_err(std::io::Error::other)?;
        }
        Ok(())
    }
    fn stream_bytes(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.pending.extend_from_slice(bytes);
        // Retain only an incomplete UTF-8 suffix. Decode invalid bytes in one batch so
        // binary shell output cannot create one host event per invalid byte.
        let suffix = (self.pending.len().saturating_sub(3)..self.pending.len())
            .find(|&index| {
                matches!(self.pending[index], 0xc2..=0xf4)
                    && std::str::from_utf8(&self.pending[index..])
                        .is_err_and(|error| error.valid_up_to() == 0 && error.error_len().is_none())
            })
            .unwrap_or(self.pending.len());
        let text = String::from_utf8_lossy(&self.pending[..suffix]).into_owned();
        self.pending.drain(..suffix);
        self.emit_text(text)
    }
}

impl Write for TextOutput {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let remaining = MAX_CAPTURE_BYTES.saturating_sub(self.capture.len());
        self.capture
            .extend_from_slice(&bytes[..remaining.min(bytes.len())]);
        self.truncated |= bytes.len() > remaining;
        if self.stream {
            for chunk in bytes.chunks(TEXT_CHUNK_BYTES) {
                self.stream_bytes(chunk)?;
            }
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct TransferProgress {
    phase: &'static str,
    total: Option<u64>,
    completed: u64,
    reported: u64,
    last_report: Instant,
}

impl TransferProgress {
    fn new(phase: &'static str, total: Option<u64>) -> Self {
        Self {
            phase,
            total,
            completed: 0,
            reported: 0,
            last_report: Instant::now(),
        }
    }
    fn add(&mut self, bytes: usize) -> std::io::Result<()> {
        self.completed = self
            .completed
            .checked_add(bytes as u64)
            .ok_or_else(|| std::io::Error::other("ADB byte count overflow"))?;
        if self.completed.saturating_sub(self.reported) >= 256 * 1024
            || self.last_report.elapsed() >= Duration::from_millis(100)
        {
            crate::worker::emit_progress(self.phase, self.completed, self.total)
                .map_err(std::io::Error::other)?;
            self.reported = self.completed;
            self.last_report = Instant::now();
        }
        Ok(())
    }
}

pub(crate) struct ProgressReader<'a> {
    reader: &'a mut File,
    progress: TransferProgress,
}
impl<'a> ProgressReader<'a> {
    pub(crate) fn new(reader: &'a mut File, total: u64) -> Self {
        Self {
            reader,
            progress: TransferProgress::new("push", Some(total)),
        }
    }
    pub(crate) fn completed(&self) -> u64 {
        self.progress.completed
    }
}
impl Read for ProgressReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.reader.read(buffer)?;
        if self.progress.completed.saturating_add(count as u64) > self.progress.total.unwrap_or(0) {
            return Err(std::io::Error::other(
                "Upload source size changed during transfer",
            ));
        }
        self.progress.add(count)?;
        Ok(count)
    }
}

pub(crate) struct ProgressWriter {
    file: File,
    progress: TransferProgress,
    limit: Option<u64>,
}
impl ProgressWriter {
    pub(crate) fn new(
        file: File,
        phase: &'static str,
        total: Option<u64>,
        limit: Option<u64>,
    ) -> Self {
        Self {
            file,
            progress: TransferProgress::new(phase, total),
            limit,
        }
    }
    pub(crate) fn completed(&self) -> u64 {
        self.progress.completed
    }
}
impl Write for ProgressWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let next = self
            .progress
            .completed
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| std::io::Error::other("ADB byte count overflow"))?;
        if self.limit.is_some_and(|limit| next > limit) {
            return Err(std::io::Error::other(
                "ADB download exceeded its size limit",
            ));
        }
        let written = self.file.write(bytes)?;
        self.progress.add(written)?;
        Ok(written)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_capture_is_bounded_even_for_control_characters() {
        let mut output = TextOutput::new(false);
        for _ in 0..10 {
            output.write_all(&vec![0; 128 * 1024]).unwrap();
        }
        assert!(output.truncated());
        assert_eq!(output.text().len(), MAX_CAPTURE_BYTES);
        let frame = WorkerMessage::Result {
            value: serde_json::json!({"stdout": output.text(), "stderr": "", "truncated": true, "exit_code": null}),
        };
        assert!(serde_json::to_vec(&frame).unwrap().len() < crate::service::MAX_FRAME_BYTES);
    }

    #[test]
    fn incomplete_utf8_is_retained_and_bad_bytes_are_consumed() {
        let mut output = TextOutput::new(false);
        output.stream_bytes(&[0xe4, 0xb8]).unwrap();
        assert_eq!(output.pending, [0xe4, 0xb8]);
        output.stream_bytes(&[0xad, 0xff, b'a']).unwrap();
        assert!(output.pending.is_empty());
    }

    #[test]
    fn download_limits_stop_before_excess_bytes_reach_disk() {
        let file = tempfile::tempfile().unwrap();
        let handle = file.try_clone().unwrap();
        let mut writer = ProgressWriter::new(file, "pull", Some(4), Some(4));
        writer.write_all(b"1234").unwrap();
        assert!(writer.write_all(b"5").is_err());
        assert_eq!(handle.metadata().unwrap().len(), 4);
    }
}
