//! Preparation is read-only; physical disk handles are acquired only after confirmation.
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rkdevtool_core::disk::{prepare_disk_image, DiskImagePlan, DiskWriteContent};
use rkdevtool_core::CancellationToken;
use rkdevtool_formats::ByteSource;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use crate::disk_platform::PhysicalDisk;
use crate::{disk_platform, NativeError, Result};

const BUFFER_SIZE: usize = 1024 * 1024;
pub type ProgressSink = dyn Fn(DiskEvent) + Send + Sync;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DiskEvent {
    pub stage: String,
    pub completed: u64,
    pub total: Option<u64>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PreparedDisk {
    pub plan_id: String,
    pub disk: PhysicalDisk,
    pub format: String,
    pub image_bytes: u64,
    pub write_bytes: u64,
    pub warnings: Vec<String>,
}

pub(crate) struct DiskPlan {
    pub source_path: PathBuf,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub source_hash: [u8; 32],
    source_block_hashes: Vec<[u8; 32]>,
    source_modified: Option<std::time::SystemTime>,
    pub disk: PhysicalDisk,
    pub layout: DiskImagePlan,
    // Retain decompressed input until write and verification finish.
    pub staging: Option<tempfile::NamedTempFile>,
}
struct State {
    plans: HashMap<String, DiskPlan>,
    active: Option<CancellationToken>,
}

#[derive(Clone)]
pub struct DiskService {
    state: Arc<Mutex<State>>,
    cache: PathBuf,
}
struct ActiveGuard(Arc<Mutex<State>>);
/// Reserved synchronously by IPC before its blocking worker is queued, so an
/// immediate Cancel cannot be lost before the worker starts running.
pub struct DiskOperation {
    active: ActiveGuard,
    cancel: CancellationToken,
}
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.lock() {
            state.active = None;
        }
    }
}

impl DiskService {
    pub fn new(cache: PathBuf) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                plans: HashMap::new(),
                active: None,
            })),
            cache,
        }
    }
    pub fn list(&self) -> Result<Vec<PhysicalDisk>> {
        disk_platform::list_disks()
    }
    pub fn reserve(&self) -> Result<DiskOperation> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| NativeError::new("disk_state", "Disk state unavailable"))?;
        if state.active.is_some() {
            return Err(NativeError::new(
                "device_busy",
                "A disk operation is already running",
            ));
        }
        let cancel = CancellationToken::default();
        state.active = Some(cancel.clone());
        Ok(DiskOperation {
            active: ActiveGuard(self.state.clone()),
            cancel,
        })
    }
    pub fn cancel(&self) {
        if let Ok(state) = self.state.lock() {
            if let Some(cancel) = &state.active {
                cancel.cancel();
            }
        }
    }
    pub fn prepare(
        &self,
        path: &Path,
        disk_id: &str,
        progress: &ProgressSink,
    ) -> Result<PreparedDisk> {
        self.prepare_reserved(self.reserve()?, path, disk_id, progress)
    }
    pub fn prepare_reserved(
        &self,
        operation: DiskOperation,
        path: &Path,
        disk_id: &str,
        progress: &ProgressSink,
    ) -> Result<PreparedDisk> {
        let DiskOperation {
            active: _active,
            cancel,
        } = operation;
        check_cancel(&cancel)?;
        self.state.lock().unwrap().plans.clear();
        let disk = disk_platform::list_disks()?
            .into_iter()
            .find(|disk| disk.id == disk_id)
            .ok_or_else(|| {
                NativeError::new("target_changed", "Selected disk is no longer available")
            })?;
        if disk.system || disk.read_only {
            return Err(NativeError::invalid(
                "Select a writable external disk; system disks are protected",
            ));
        }
        disk_platform::ensure_source_off_disk(&disk, path)?;
        fs::create_dir_all(&self.cache)?;
        disk_platform::ensure_source_off_disk(&disk, &self.cache)?;
        let (source_path, staging) = materialize(path, &self.cache, disk.size, &cancel, progress)?;
        let mut plan = prepare_path(&source_path, disk, &cancel, progress)?;
        plan.staging = staging;
        let id = random_token()?;
        let summary = PreparedDisk {
            plan_id: id.clone(),
            disk: plan.disk.clone(),
            format: plan.layout.format.clone(),
            image_bytes: plan.layout.source_bytes,
            write_bytes: plan.layout.write_bytes,
            warnings: plan.layout.warnings.clone(),
        };
        self.state.lock().unwrap().plans.insert(id, plan);
        emit(
            progress,
            "ready",
            1,
            Some(1),
            "Image validated; no disk data has been changed",
        );
        Ok(summary)
    }
    pub fn flash(&self, plan_id: &str, confirmation: &str, progress: &ProgressSink) -> Result<()> {
        self.flash_reserved(self.reserve()?, plan_id, confirmation, progress)
    }
    pub fn flash_reserved(
        &self,
        operation: DiskOperation,
        plan_id: &str,
        confirmation: &str,
        progress: &ProgressSink,
    ) -> Result<()> {
        let DiskOperation {
            active: _active,
            cancel,
        } = operation;
        check_cancel(&cancel)?;
        let plan = {
            let mut state = self.state.lock().unwrap();
            let plan = state
                .plans
                .get(plan_id)
                .ok_or_else(|| NativeError::invalid("Prepare the image again before writing"))?;
            if plan.disk.id != confirmation {
                return Err(NativeError::new(
                    "confirmation_required",
                    "Confirmation must exactly match the target disk path",
                ));
            }
            state.plans.remove(plan_id).unwrap()
        };
        #[cfg(target_os = "macos")]
        {
            write_physical(plan, &cancel, progress)
        }
        #[cfg(not(target_os = "macos"))]
        {
            if crate::disk_helper::is_privileged() {
                write_physical(plan, &cancel, progress)
            } else {
                crate::disk_helper::flash_elevated(&plan, &cancel, progress)
            }
        }
    }
}

pub(crate) fn emit(
    progress: &ProgressSink,
    stage: &str,
    completed: u64,
    total: Option<u64>,
    message: &str,
) {
    progress(DiskEvent {
        stage: stage.into(),
        completed,
        total,
        message: message.into(),
    });
}
pub(crate) fn check_cancel(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(NativeError::new(
            "cancelled",
            "Disk operation cancelled; the disk may contain an incomplete image",
        ))
    } else {
        Ok(())
    }
}
pub(crate) fn random_token() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| NativeError::new("random", e.to_string()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

struct DiskSource {
    file: File,
    length: u64,
    modified: Option<std::time::SystemTime>,
    cancel: Option<CancellationToken>,
}
impl DiskSource {
    fn check_unchanged(&self) -> Result<()> {
        let metadata = self.file.metadata()?;
        if metadata.len() != self.length
            || self
                .modified
                .is_some_and(|value| metadata.modified().ok() != Some(value))
        {
            return Err(NativeError::new(
                "source_changed",
                "Source image changed during preparation",
            ));
        }
        Ok(())
    }
}
#[async_trait::async_trait]
impl ByteSource for DiskSource {
    fn len(&self) -> u64 {
        self.length
    }
    async fn read_at(
        &mut self,
        offset: u64,
        buffer: &mut [u8],
    ) -> rkdevtool_formats::Result<usize> {
        if self
            .cancel
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(rkdevtool_formats::Error::new("Disk preparation cancelled"));
        }
        self.check_unchanged()
            .map_err(|e| rkdevtool_formats::Error::new(e.to_string()))?;
        if offset >= self.length {
            return Ok(0);
        }
        let count = (self.length - offset).min(buffer.len() as u64) as usize;
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|e| rkdevtool_formats::Error::new(e.to_string()))?;
        self.file
            .read(&mut buffer[..count])
            .map_err(|e| rkdevtool_formats::Error::new(e.to_string()))
    }
}
pub(crate) fn prepare_path(
    path: &Path,
    disk: PhysicalDisk,
    cancel: &CancellationToken,
    progress: &ProgressSink,
) -> Result<DiskPlan> {
    check_cancel(cancel)?;
    let path = fs::canonicalize(path)?;
    let file = File::open(&path)?;
    prepare_file(path, file, disk, cancel, progress)
}

fn prepare_file(
    path: PathBuf,
    file: File,
    disk: PhysicalDisk,
    cancel: &CancellationToken,
    progress: &ProgressSink,
) -> Result<DiskPlan> {
    check_cancel(cancel)?;
    let mut source = source_from_file(file)?;
    source.cancel = Some(cancel.clone());
    emit(
        progress,
        "inspect",
        0,
        None,
        "Validating image layout and target capacity",
    );
    let layout =
        futures::executor::block_on(prepare_disk_image(&mut source, disk.size, disk.block_size));
    check_cancel(cancel)?;
    let layout = layout?;
    let (source_hash, source_block_hashes) =
        fingerprint_source(&mut source, cancel, progress, layout.checksum.as_ref())?;
    Ok(DiskPlan {
        source_path: path,
        source_hash,
        source_block_hashes,
        source_modified: source.modified,
        disk,
        layout,
        staging: None,
    })
}
fn open_source(path: &Path) -> Result<DiskSource> {
    source_from_file(File::open(path)?)
}
fn source_from_file(file: File) -> Result<DiskSource> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(NativeError::invalid(
            "Image must be a nonempty regular file",
        ));
    }
    Ok(DiskSource {
        file,
        length: meta.len(),
        modified: meta.modified().ok(),
        cancel: None,
    })
}
fn fingerprint_source(
    source: &mut DiskSource,
    cancel: &CancellationToken,
    progress: &ProgressSink,
    checksum: Option<&rkdevtool_formats::FirmwareChecksum>,
) -> Result<([u8; 32], Vec<[u8; 32]>)> {
    source.check_unchanged()?;
    source.file.seek(SeekFrom::Start(0))?;
    let total = source.length;
    let chunks = usize::try_from(total.div_ceil(BUFFER_SIZE as u64))
        .map_err(|_| NativeError::invalid("Image is too large to validate"))?;
    let mut hashes = Vec::new();
    hashes
        .try_reserve_exact(chunks)
        .map_err(|_| NativeError::invalid("Insufficient memory for image validation"))?;
    let mut hash = Sha256::new();
    let mut verifier = checksum.map(rkdevtool_formats::FirmwareChecksum::verifier);
    let mut buffer = vec![0; BUFFER_SIZE];
    let mut count = 0;
    emit(
        progress,
        "hash_source",
        0,
        Some(total),
        "Checking source image integrity",
    );
    while count < total {
        check_cancel(cancel)?;
        let read = (total - count).min(buffer.len() as u64) as usize;
        source.file.read_exact(&mut buffer[..read])?;
        hash.update(&buffer[..read]);
        if let Some(verifier) = &mut verifier {
            verifier.update(&buffer[..read]);
        }
        hashes.push(Sha256::digest(&buffer[..read]).into());
        count += read as u64;
        emit(
            progress,
            "hash_source",
            count,
            Some(total),
            "Checking source image integrity",
        );
    }
    source.check_unchanged()?;
    if let Some(verifier) = verifier {
        verifier
            .finish()
            .map_err(|e| NativeError::invalid(e.message))?;
    }
    Ok((hash.finalize().into(), hashes))
}

/// A source block is checked against preparation immediately before its bytes
/// are used. The checked buffer is also the buffer copied into the disk write;
/// no unchecked reread can occur between validation and writing.
struct VerifiedSource<'a> {
    source: &'a mut DiskSource,
    hashes: &'a [[u8; 32]],
    cancel: &'a CancellationToken,
    cached_block: Option<u64>,
    buffer: Vec<u8>,
}
impl<'a> VerifiedSource<'a> {
    fn new(
        source: &'a mut DiskSource,
        plan: &'a DiskPlan,
        cancel: &'a CancellationToken,
    ) -> Result<Self> {
        if source.length != plan.layout.source_bytes || source.modified != plan.source_modified {
            return Err(NativeError::new(
                "source_changed",
                "Source image changed after preparation; prepare it again",
            ));
        }
        source.check_unchanged()?;
        Ok(Self {
            source,
            hashes: &plan.source_block_hashes,
            cancel,
            cached_block: None,
            buffer: vec![0; BUFFER_SIZE],
        })
    }

    fn read_exact_at(&mut self, offset: u64, output: &mut [u8]) -> Result<()> {
        let end = offset
            .checked_add(output.len() as u64)
            .filter(|end| *end <= self.source.length)
            .ok_or_else(|| NativeError::invalid("Source read exceeds the prepared image"))?;
        let mut position = offset;
        while position < end {
            check_cancel(self.cancel)?;
            self.source.check_unchanged()?;
            let block = position / BUFFER_SIZE as u64;
            let start = block * BUFFER_SIZE as u64;
            let block_length = (self.source.length - start).min(BUFFER_SIZE as u64) as usize;
            if self.cached_block != Some(block) {
                self.cached_block = None;
                self.source.file.seek(SeekFrom::Start(start))?;
                self.source
                    .file
                    .read_exact(&mut self.buffer[..block_length])?;
                self.source.check_unchanged()?;
                let digest: [u8; 32] = Sha256::digest(&self.buffer[..block_length]).into();
                let index = usize::try_from(block)
                    .map_err(|_| NativeError::invalid("Image block index overflows"))?;
                if self.hashes.get(index) != Some(&digest) {
                    return Err(NativeError::new(
                        "source_changed",
                        format!("Source image changed at byte {start}; prepare it again"),
                    ));
                }
                self.cached_block = Some(block);
            }
            let within = (position - start) as usize;
            let count = (end - position).min((block_length - within) as u64) as usize;
            let copied = (position - offset) as usize;
            output[copied..copied + count].copy_from_slice(&self.buffer[within..within + count]);
            position += count as u64;
        }
        Ok(())
    }
}

fn materialize(
    path: &Path,
    cache: &Path,
    capacity: u64,
    cancel: &CancellationToken,
    progress: &ProgressSink,
) -> Result<(PathBuf, Option<tempfile::NamedTempFile>)> {
    let mut input = open_source(path)?.file;
    let mut magic = [0; 6];
    let count = input.read(&mut magic)?;
    input.seek(SeekFrom::Start(0))?;
    let header = &magic[..count];
    let mut decoder: Box<dyn Read> = if header.starts_with(b"\xfd7zXZ\0") {
        Box::new(lzma_rust2::XzReader::new_mem_limit(input, true, 256 * 1024))
    } else if header.starts_with(&[0x1f, 0x8b]) {
        Box::new(flate2::read::MultiGzDecoder::new(input))
    } else if header.starts_with(b"BZh") {
        Box::new(bzip2::read::MultiBzDecoder::new(input))
    } else if header.starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
        || (header.len() >= 4
            && (0x50..=0x5f).contains(&header[0])
            && header[1..4] == [0x2a, 0x4d, 0x18])
    {
        Box::new(crate::disk_zstd::DiskZstdReader::new(input))
    } else if header.starts_with(b"PK\x03\x04") {
        let mut archive =
            zip::ZipArchive::new(input).map_err(|e| NativeError::invalid(e.to_string()))?;
        if archive.len() > 1024 {
            return Err(NativeError::invalid(
                "ZIP contains too many members; extract the disk image first",
            ));
        }
        let mut candidates = Vec::new();
        for i in 0..archive.len() {
            let member = archive
                .by_index(i)
                .map_err(|e| NativeError::invalid(e.to_string()))?;
            if !member.is_dir() && member.name().to_ascii_lowercase().ends_with(".img") {
                candidates.push(i);
            }
        }
        if candidates.len() != 1 {
            return Err(NativeError::invalid(
                "ZIP must contain exactly one .img disk image",
            ));
        }
        let mut member = archive
            .by_index(candidates[0])
            .map_err(|e| NativeError::invalid(e.to_string()))?;
        let mut output = tempfile::NamedTempFile::new_in(cache)?;
        decompress(
            &mut member,
            output.as_file_mut(),
            capacity,
            cancel,
            progress,
        )?;
        return Ok((output.path().to_owned(), Some(output)));
    } else {
        let lower = path.to_string_lossy().to_ascii_lowercase();
        if [".xz", ".gz", ".bz2", ".zst", ".zip", ".7z"]
            .iter()
            .any(|suffix| lower.ends_with(suffix))
        {
            return Err(NativeError::invalid("Unsupported or invalid compressed image; use .img, .img.xz, .img.gz, .img.bz2, .img.zst or a single-image ZIP"));
        }
        return Ok((fs::canonicalize(path)?, None));
    };
    let mut output = tempfile::NamedTempFile::new_in(cache)?;
    decompress(
        &mut decoder,
        output.as_file_mut(),
        capacity,
        cancel,
        progress,
    )?;
    Ok((output.path().to_owned(), Some(output)))
}
fn decompress(
    reader: &mut dyn Read,
    output: &mut File,
    capacity: u64,
    cancel: &CancellationToken,
    progress: &ProgressSink,
) -> Result<()> {
    let limit = capacity.saturating_mul(2).saturating_add(32 * 1024 * 1024);
    let mut buffer = vec![0; BUFFER_SIZE];
    let mut completed = 0u64;
    emit(
        progress,
        "decompress",
        0,
        None,
        "Decompressing image into the application cache",
    );
    loop {
        check_cancel(cancel)?;
        let count = reader.read(&mut buffer).map_err(|e| {
            NativeError::new("decompression", format!("Cannot decompress image: {e}"))
        })?;
        if count == 0 {
            break;
        }
        completed += count as u64;
        if completed > limit {
            return Err(NativeError::invalid(
                "Decompressed image exceeds the target disk preparation limit",
            ));
        }
        output.write_all(&buffer[..count]).map_err(|e| {
            NativeError::new("io", format!("Cannot stage image; check cache space: {e}"))
        })?;
        emit(
            progress,
            "decompress",
            completed,
            None,
            "Decompressing image into the application cache",
        );
    }
    output.sync_all()?;
    Ok(())
}

pub(crate) fn write_physical(
    plan: DiskPlan,
    cancel: &CancellationToken,
    progress: &ProgressSink,
) -> Result<()> {
    disk_platform::ensure_source_off_disk(&plan.disk, &plan.source_path)?;
    let source = open_source(&plan.source_path)?;
    write_physical_source(plan, source, cancel, progress)
}

fn write_physical_source(
    plan: DiskPlan,
    mut source: DiskSource,
    cancel: &CancellationToken,
    progress: &ProgressSink,
) -> Result<()> {
    let mut source = VerifiedSource::new(&mut source, &plan, cancel)?;
    check_cancel(cancel)?;
    emit(
        progress,
        "unmount",
        0,
        None,
        "Unmounting and locking the selected disk",
    );
    let mut target = disk_platform::open_disk(&plan.disk, cancel, progress)?;
    // Authorization may wait for minutes. Metadata is checked again here, and
    // each source block is checked against its prepared digest before use.
    source.source.check_unchanged()?;
    let written = execute(&plan.layout, &mut source, &mut target, cancel, progress)?;
    source.source.check_unchanged()?;
    emit(progress, "sync", 0, None, "Flushing disk writes");
    target.sync_for_readback().map_err(|error| {
        NativeError::new(
            "disk_sync",
            format!("Cannot prepare disk read-back verification: {error}"),
        )
    })?;
    verify(&plan.layout, &written, &mut target, cancel, progress)?;
    source.source.check_unchanged()?;
    emit(
        progress,
        "completed",
        plan.layout.write_bytes,
        Some(plan.layout.write_bytes),
        "Disk image written and verified; safely eject the disk before removal",
    );
    Ok(())
}
fn range_bytes(
    content: &DiskWriteContent,
    offset: u64,
    buffer: &mut [u8],
    source: &mut VerifiedSource<'_>,
) -> Result<()> {
    buffer.fill(0);
    match content {
        DiskWriteContent::Source {
            offset: start,
            length,
        } => {
            if offset < *length {
                let count = (length - offset).min(buffer.len() as u64) as usize;
                source.read_exact_at(start + offset, &mut buffer[..count])?;
            }
        }
        DiskWriteContent::Bytes(bytes) => {
            let start = offset as usize;
            if start < bytes.len() {
                let count = buffer.len().min(bytes.len() - start);
                buffer[..count].copy_from_slice(&bytes[start..start + count]);
            }
        }
        DiskWriteContent::Fill(pattern) => {
            for (i, byte) in buffer.iter_mut().enumerate() {
                *byte = pattern[(offset as usize + i) % 4];
            }
        }
    }
    Ok(())
}
fn execute(
    layout: &DiskImagePlan,
    source: &mut VerifiedSource<'_>,
    target: &mut (impl Write + Seek),
    cancel: &CancellationToken,
    progress: &ProgressSink,
) -> Result<Vec<[u8; 32]>> {
    let mut buffer = vec![0; BUFFER_SIZE];
    let mut completed = 0;
    let mut written = Vec::new();
    written
        .try_reserve_exact(layout.ranges.len())
        .map_err(|_| NativeError::invalid("Insufficient memory for disk verification"))?;
    emit(
        progress,
        "write",
        0,
        Some(layout.write_bytes),
        "Writing disk image",
    );
    for range in &layout.ranges {
        target.seek(SeekFrom::Start(range.target_offset))?;
        let mut offset = 0;
        let mut digest = Sha256::new();
        while offset < range.length {
            check_cancel(cancel)?;
            source.source.check_unchanged()?;
            let count = (range.length - offset).min(buffer.len() as u64) as usize;
            range_bytes(&range.content, offset, &mut buffer[..count], source)?;
            target.write_all(&buffer[..count])?;
            digest.update(&buffer[..count]);
            offset += count as u64;
            completed += count as u64;
            emit(
                progress,
                "write",
                completed,
                Some(layout.write_bytes),
                &format!("Writing {}", range.name),
            );
        }
        written.push(digest.finalize().into());
    }
    target.flush()?;
    Ok(written)
}
fn verify(
    layout: &DiskImagePlan,
    written: &[[u8; 32]],
    target: &mut (impl Read + Seek),
    cancel: &CancellationToken,
    progress: &ProgressSink,
) -> Result<()> {
    if written.len() != layout.ranges.len() {
        return Err(NativeError::invalid(
            "Incomplete disk write verification record",
        ));
    }
    let mut actual = vec![0; BUFFER_SIZE];
    let mut completed = 0;
    emit(
        progress,
        "verify",
        0,
        Some(layout.write_bytes),
        "Verifying disk image",
    );
    for (range, expected) in layout.ranges.iter().zip(written) {
        target.seek(SeekFrom::Start(range.target_offset))?;
        let mut offset = 0;
        let mut digest = Sha256::new();
        while offset < range.length {
            check_cancel(cancel)?;
            let count = (range.length - offset).min(actual.len() as u64) as usize;
            target.read_exact(&mut actual[..count])?;
            digest.update(&actual[..count]);
            offset += count as u64;
            completed += count as u64;
            emit(
                progress,
                "verify",
                completed,
                Some(layout.write_bytes),
                &format!("Verifying {}", range.name),
            );
        }
        let actual: [u8; 32] = digest.finalize().into();
        if &actual != expected {
            return Err(NativeError::new(
                "verification_failed",
                format!(
                    "Disk verification failed in {} (range starts at byte {})",
                    range.name, range.target_offset
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn test_disk(size: u64) -> PhysicalDisk {
        PhysicalDisk {
            id: "file-backed-test-only".into(),
            name: "test".into(),
            size,
            block_size: 512,
            removable: true,
            system: false,
            read_only: false,
            mountpoints: Vec::new(),
            identity: "test".into(),
        }
    }
    #[test]
    fn disk_preparation_rejects_a_corrupted_package_before_opening_a_target() {
        use rkdevtool_formats::rkaf::{update_crc, RkafHeader, UPDATE_HEADER_SIZE};
        let mut source = vec![0; UPDATE_HEADER_SIZE];
        let mut header = RkafHeader::default();
        for (name, path, sector, payload) in [
            (
                "parameter",
                "parameter.txt",
                0,
                b"TYPE:GPT\nCMDLINE:mtdparts=:-@0x200(boot:bootable)\n".as_slice(),
            ),
            ("idblock", "idblock.img", 0x40, &[0x44; 512]),
            ("boot", "boot.img", 0x200, &[0x66; 512]),
        ] {
            let part = &mut header.parts[header.num_parts as usize];
            part.name[..name.len()].copy_from_slice(name.as_bytes());
            part.full_path[..path.len()].copy_from_slice(path.as_bytes());
            part.flash_offset = sector;
            part.part_offset = source.len() as u32;
            part.part_byte_count = payload.len() as u32;
            part.padded_size = 1;
            header.num_parts += 1;
            source.extend_from_slice(payload);
            source.resize(source.len().next_multiple_of(2048), 0);
        }
        header.length = source.len() as u32;
        source[..UPDATE_HEADER_SIZE].copy_from_slice(&header.encode().unwrap());
        source.extend_from_slice(&update_crc(0, &source).to_le_bytes());
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&source).unwrap();
        let prepare = |path: &Path| {
            prepare_path(
                path,
                test_disk(4096 * 512),
                &CancellationToken::default(),
                &|_| {},
            )
        };
        assert!(prepare(file.path()).is_ok());
        file.seek(SeekFrom::Start(3 * 2048)).unwrap();
        file.write_all(&[0x77]).unwrap();
        let err = prepare(file.path()).err().unwrap();
        assert!(err.message.contains("RKAF CRC mismatch"), "{err}");
    }
    #[test]
    fn source_fingerprint_rejects_changes_to_already_hashed_bytes() {
        let mut input = tempfile::NamedTempFile::new().unwrap();
        let bytes = vec![0x41; BUFFER_SIZE * 2];
        input.write_all(&bytes).unwrap();
        let mut source = open_source(input.path()).unwrap();
        let modified = source.modified.unwrap() + std::time::Duration::from_secs(1);
        let mutator = input.reopen().unwrap();
        let progress = move |event: DiskEvent| {
            if event.completed == BUFFER_SIZE as u64 {
                let mut file = &mutator;
                file.seek(SeekFrom::Start(0)).unwrap();
                file.write_all(&[0x42]).unwrap();
                file.set_times(std::fs::FileTimes::new().set_modified(modified))
                    .unwrap();
            }
        };
        assert_eq!(
            fingerprint_source(&mut source, &CancellationToken::default(), &progress, None)
                .unwrap_err()
                .code,
            "source_changed"
        );
    }
    #[test]
    fn source_chunks_reject_authorization_changes_even_with_preserved_metadata() {
        let mut input = tempfile::NamedTempFile::new().unwrap();
        input.write_all(&vec![0x41; 4096]).unwrap();
        let mut source = open_source(input.path()).unwrap();
        let cancel = CancellationToken::default();
        let plan = prepare_path(input.path(), test_disk(8192), &cancel, &|_| {}).unwrap();

        input.as_file_mut().seek(SeekFrom::Start(0)).unwrap();
        input.write_all(&vec![0x42; 4096]).unwrap();
        input
            .as_file()
            .set_times(std::fs::FileTimes::new().set_modified(source.modified.unwrap()))
            .unwrap();
        source.check_unchanged().unwrap();
        let mut checked = VerifiedSource::new(&mut source, &plan, &cancel).unwrap();
        let mut output = std::io::Cursor::new(vec![9; 8192]);
        assert_eq!(
            execute(&plan.layout, &mut checked, &mut output, &cancel, &|_| {})
                .unwrap_err()
                .code,
            "source_changed"
        );
        assert_eq!(output.into_inner(), vec![9; 8192]);
    }
    #[test]
    fn changed_later_source_block_is_rejected_before_that_block_is_written() {
        let mut input = tempfile::NamedTempFile::new().unwrap();
        input.write_all(&vec![0x41; BUFFER_SIZE * 2]).unwrap();
        let mut source = open_source(input.path()).unwrap();
        let cancel = CancellationToken::default();
        let plan = prepare_path(
            input.path(),
            test_disk((BUFFER_SIZE * 2) as u64),
            &cancel,
            &|_| {},
        )
        .unwrap();
        let modified = source.modified.unwrap();
        let mutator = input.reopen().unwrap();
        let progress = move |event: DiskEvent| {
            if event.stage == "write" && event.completed == BUFFER_SIZE as u64 {
                let mut file = &mutator;
                file.seek(SeekFrom::Start(BUFFER_SIZE as u64)).unwrap();
                file.write_all(&[0x42]).unwrap();
                file.set_times(std::fs::FileTimes::new().set_modified(modified))
                    .unwrap();
            }
        };
        let mut checked = VerifiedSource::new(&mut source, &plan, &cancel).unwrap();
        let mut output = std::io::Cursor::new(vec![9; BUFFER_SIZE * 2]);
        assert_eq!(
            execute(&plan.layout, &mut checked, &mut output, &cancel, &progress)
                .unwrap_err()
                .code,
            "source_changed"
        );
        let bytes = output.into_inner();
        assert!(bytes[..BUFFER_SIZE].iter().all(|byte| *byte == 0x41));
        assert!(bytes[BUFFER_SIZE..].iter().all(|byte| *byte == 9));
    }
    #[test]
    fn verified_source_reuses_checked_bytes_without_an_unchecked_reread() {
        let mut input = tempfile::NamedTempFile::new().unwrap();
        input.write_all(&[0x41; 4096]).unwrap();
        let mut source = open_source(input.path()).unwrap();
        let cancel = CancellationToken::default();
        let plan = prepare_path(input.path(), test_disk(4096), &cancel, &|_| {}).unwrap();
        let modified = source.modified.unwrap();
        let mut checked = VerifiedSource::new(&mut source, &plan, &cancel).unwrap();
        let mut bytes = [0; 512];
        checked.read_exact_at(0, &mut bytes).unwrap();
        input.as_file_mut().seek(SeekFrom::Start(512)).unwrap();
        input.write_all(&[0x42; 512]).unwrap();
        input
            .as_file()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        checked.read_exact_at(512, &mut bytes).unwrap();
        assert_eq!(bytes, [0x41; 512]);
    }
    #[test]
    fn readback_uses_written_digests_and_never_reopens_or_rereads_the_source() {
        let mut input = tempfile::NamedTempFile::new().unwrap();
        input.write_all(&vec![0x41; BUFFER_SIZE + 10]).unwrap();
        input
            .as_file_mut()
            .seek(SeekFrom::Start(BUFFER_SIZE as u64))
            .unwrap();
        input.write_all(&[0x42; 10]).unwrap();
        let mut source = open_source(input.path()).unwrap();
        let cancel = CancellationToken::default();
        let mut plan = prepare_path(
            input.path(),
            test_disk((BUFFER_SIZE * 2) as u64),
            &cancel,
            &|_| {},
        )
        .unwrap();
        plan.layout.ranges = vec![
            rkdevtool_core::disk::DiskWriteRange {
                name: "source crossing block boundary".into(),
                target_offset: 0,
                length: 512,
                content: DiskWriteContent::Source {
                    offset: BUFFER_SIZE as u64 - 3,
                    length: 6,
                },
            },
            rkdevtool_core::disk::DiskWriteRange {
                name: "generated metadata".into(),
                target_offset: 512,
                length: 512,
                content: DiskWriteContent::Bytes(vec![0x81; 9]),
            },
            rkdevtool_core::disk::DiskWriteRange {
                name: "sparse fill".into(),
                target_offset: 1024,
                length: 512,
                content: DiskWriteContent::Fill([1, 2, 3, 4]),
            },
        ];
        plan.layout.write_bytes = 1536;
        let mut checked = VerifiedSource::new(&mut source, &plan, &cancel).unwrap();
        let mut target = std::io::Cursor::new(vec![0; 1536]);
        let written = execute(&plan.layout, &mut checked, &mut target, &cancel, &|_| {}).unwrap();
        drop(checked);
        drop(source);
        input.as_file_mut().set_len(0).unwrap();
        verify(&plan.layout, &written, &mut target, &cancel, &|_| {}).unwrap();
        assert_eq!(
            &target.get_ref()[..6],
            &[0x41, 0x41, 0x41, 0x42, 0x42, 0x42]
        );
        assert!(target.get_ref()[6..512].iter().all(|byte| *byte == 0));
        assert_eq!(&target.get_ref()[512..521], &[0x81; 9]);
        assert_eq!(&target.get_ref()[1024..1028], &[1, 2, 3, 4]);
        target.get_mut()[1024] ^= 0xff;
        assert_eq!(
            verify(&plan.layout, &written, &mut target, &cancel, &|_| {})
                .unwrap_err()
                .code,
            "verification_failed"
        );
    }
    #[test]
    fn file_preparation_does_not_reopen_the_source_path() {
        let mut input = tempfile::NamedTempFile::new().unwrap();
        input.write_all(&vec![0x91; 8192]).unwrap();
        let file = File::open(input.path()).unwrap();
        let inaccessible = input.path().with_extension("no-longer-present");
        let disk = test_disk(16384);
        let plan = prepare_file(
            inaccessible.clone(),
            file.try_clone().unwrap(),
            disk,
            &CancellationToken::default(),
            &|_| {},
        )
        .unwrap();
        assert_eq!(plan.source_path, inaccessible);
        let mut source = source_from_file(file).unwrap();
        let cancel = CancellationToken::default();
        let mut checked = VerifiedSource::new(&mut source, &plan, &cancel).unwrap();
        let mut output = std::io::Cursor::new(vec![0; 16384]);
        let written = execute(&plan.layout, &mut checked, &mut output, &cancel, &|_| {}).unwrap();
        verify(&plan.layout, &written, &mut output, &cancel, &|_| {}).unwrap();
        assert_eq!(&output.into_inner()[..8192], &vec![0x91; 8192]);
    }
    #[test]
    fn raw_image_is_written_padded_and_verified_in_regular_file_only() {
        let mut input = tempfile::NamedTempFile::new().unwrap();
        input.write_all(&vec![0x5a; 8193]).unwrap();
        let mut source = open_source(input.path()).unwrap();
        let cancel = CancellationToken::default();
        let plan = prepare_path(input.path(), test_disk(32768), &cancel, &|_| {}).unwrap();
        let mut checked = VerifiedSource::new(&mut source, &plan, &cancel).unwrap();
        let mut target = tempfile::tempfile().unwrap();
        target.set_len(32768).unwrap();
        let written = execute(&plan.layout, &mut checked, &mut target, &cancel, &|_| {}).unwrap();
        verify(&plan.layout, &written, &mut target, &cancel, &|_| {}).unwrap();
        target.seek(SeekFrom::Start(0)).unwrap();
        let mut bytes = vec![0; 8704];
        target.read_exact(&mut bytes).unwrap();
        assert!(bytes[..8193].iter().all(|b| *b == 0x5a));
        assert!(bytes[8193..].iter().all(|b| *b == 0));
        target.seek(SeekFrom::Start(1)).unwrap();
        target.write_all(&[0]).unwrap();
        assert_eq!(
            verify(&plan.layout, &written, &mut target, &cancel, &|_| {})
                .unwrap_err()
                .code,
            "verification_failed"
        );
    }
    #[test]
    fn compression_is_checked_and_temporary_output_is_removed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("disk.img.gz");
        let mut encoder = flate2::write::GzEncoder::new(
            File::create(&path).unwrap(),
            flate2::Compression::default(),
        );
        encoder.write_all(&vec![42; 4096]).unwrap();
        encoder.finish().unwrap();
        let (staged, owner) = materialize(
            &path,
            directory.path(),
            8192,
            &CancellationToken::default(),
            &|_| {},
        )
        .unwrap();
        assert_eq!(fs::read(&staged).unwrap(), vec![42; 4096]);
        drop(owner);
        assert!(!staged.exists());
        fs::write(&path, b"invalid gzip").unwrap();
        assert!(materialize(
            &path,
            directory.path(),
            8192,
            &CancellationToken::default(),
            &|_| {}
        )
        .is_err());
    }
    #[test]
    fn cancellation_happens_before_first_write() {
        let mut input = tempfile::NamedTempFile::new().unwrap();
        input.write_all(&vec![1; 512]).unwrap();
        let mut source = open_source(input.path()).unwrap();
        let cancel = CancellationToken::default();
        let plan = prepare_path(input.path(), test_disk(512), &cancel, &|_| {}).unwrap();
        let mut checked = VerifiedSource::new(&mut source, &plan, &cancel).unwrap();
        let mut output = std::io::Cursor::new(vec![9; 512]);
        cancel.cancel();
        assert_eq!(
            execute(&plan.layout, &mut checked, &mut output, &cancel, &|_| {})
                .unwrap_err()
                .code,
            "cancelled"
        );
        assert_eq!(output.into_inner(), vec![9; 512]);
    }
    #[test]
    fn xz_bzip2_and_zip_inputs_are_staged_without_archive_paths() {
        let directory = tempfile::tempdir().unwrap();
        let bytes = vec![0x81; 8192];
        let mut xz = lzma_rust2::XzWriter::new(Vec::new(), Default::default()).unwrap();
        xz.write_all(&bytes).unwrap();
        let mut bz = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::default());
        bz.write_all(&bytes).unwrap();
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file(
            "../../untrusted/disk.img",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(&bytes).unwrap();
        for (name, compressed) in [
            ("disk.img.xz", xz.finish().unwrap()),
            ("disk.img.bz2", bz.finish().unwrap()),
            ("disk.zip", zip.finish().unwrap().into_inner()),
        ] {
            let path = directory.path().join(name);
            fs::write(&path, &compressed).unwrap();
            let (output, owner) = materialize(
                &path,
                directory.path(),
                16384,
                &CancellationToken::default(),
                &|_| {},
            )
            .unwrap();
            assert!(output.starts_with(directory.path()));
            assert_eq!(fs::read(output).unwrap(), bytes);
            drop(owner);
            fs::write(&path, &compressed[..compressed.len() / 2]).unwrap();
            assert!(
                materialize(
                    &path,
                    directory.path(),
                    16384,
                    &CancellationToken::default(),
                    &|_| {}
                )
                .is_err(),
                "truncation: {name}"
            );
        }
    }
    #[test]
    fn ambiguous_zip_and_decompression_bombs_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("images.zip");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        for name in ["first.img", "second.img"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&[0; 512]).unwrap();
        }
        zip.finish().unwrap();
        assert!(materialize(
            &path,
            directory.path(),
            1024,
            &CancellationToken::default(),
            &|_| {}
        )
        .is_err());
        let mut output = tempfile::tempfile().unwrap();
        let mut bomb = std::io::repeat(0).take(40 * 1024 * 1024);
        assert!(decompress(
            &mut bomb,
            &mut output,
            512,
            &CancellationToken::default(),
            &|_| {}
        )
        .is_err());
    }
    #[test]
    fn cancellation_reserved_before_worker_queue_is_not_lost() {
        let directory = tempfile::tempdir().unwrap();
        let service = DiskService::new(directory.path().join("cache"));
        let operation = service.reserve().unwrap();
        assert!(service.reserve().is_err());
        service.cancel();
        let error = service
            .prepare_reserved(operation, Path::new("nonexistent"), "no-disk", &|_| {})
            .unwrap_err();
        assert_eq!(error.code, "cancelled");
        assert!(!directory.path().join("cache").exists());
        assert!(service.reserve().is_ok());
    }
    #[test]
    fn source_mutation_after_open_invalidates_preparation() {
        let mut input = tempfile::NamedTempFile::new().unwrap();
        input.write_all(&[1; 512]).unwrap();
        let source = open_source(input.path()).unwrap();
        input.as_file_mut().set_len(1024).unwrap();
        assert_eq!(source.check_unchanged().unwrap_err().code, "source_changed");
    }
}
