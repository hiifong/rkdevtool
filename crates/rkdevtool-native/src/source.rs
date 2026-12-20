//! Native file resources and bounded firmware extraction.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rkdevtool_formats::{ByteSource, Error as FormatError, FirmwareEntry};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::{NativeError, Result};

const COPY_BUFFER_SIZE: usize = 1024 * 1024;
const PARTITION_METADATA: &str = "partition-metadata.txt";

pub struct FileSource {
    file: tokio::fs::File,
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
}

impl FileSource {
    pub async fn open(path: &Path) -> Result<Self> {
        let file = tokio::fs::File::open(path)
            .await
            .map_err(|error| NativeError::new("io", format!("Open {}: {error}", path.display())))?;
        let metadata = file.metadata().await?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err(NativeError::invalid(format!(
                "Input must be a nonempty regular file: {}",
                path.display()
            )));
        }
        Ok(Self {
            file,
            path: path.to_path_buf(),
            size: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }

    async fn check_unchanged(&self) -> rkdevtool_formats::Result<()> {
        let metadata = self.file.metadata().await.map_err(|error| {
            FormatError::new(format!(
                "Read metadata for {}: {error}",
                self.path.display()
            ))
        })?;
        if metadata.len() != self.size
            || self
                .modified
                .is_some_and(|modified| metadata.modified().ok() != Some(modified))
        {
            return Err(FormatError::new(format!(
                "Input file changed while reading: {}",
                self.path.display()
            )));
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl ByteSource for FileSource {
    fn len(&self) -> u64 {
        self.size
    }

    async fn read_at(&mut self, offset: u64, bytes: &mut [u8]) -> rkdevtool_formats::Result<usize> {
        if offset >= self.size || bytes.is_empty() {
            return Ok(0);
        }
        self.check_unchanged().await?;
        let available = usize::try_from((self.size - offset).min(bytes.len() as u64))
            .map_err(|_| FormatError::new("Read range exceeds native address space"))?;
        self.file
            .seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|error| FormatError::new(format!("Seek {}: {error}", self.path.display())))?;
        self.file
            .read(&mut bytes[..available])
            .await
            .map_err(|error| {
                FormatError::new(format!(
                    "Read {} at offset {offset}: {error}",
                    self.path.display()
                ))
            })
    }
}

/// A newly created output file; existing files and symlinks are never truncated.
pub struct FileSink {
    file: tokio::fs::File,
}

impl FileSink {
    pub async fn create(path: &Path) -> Result<Self> {
        let file = tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
            .await
            .map_err(|error| {
                NativeError::new("io", format!("Create {}: {error}", path.display()))
            })?;
        Ok(Self { file })
    }

    pub async fn flush(&mut self) -> Result<()> {
        self.file.flush().await?;
        self.file.sync_all().await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl rkdevtool_core::ByteSink for FileSink {
    async fn write(&mut self, bytes: &[u8]) -> rkdevtool_core::Result<()> {
        self.file
            .write_all(bytes)
            .await
            .map_err(|error| rkdevtool_core::Error::io(error.to_string()))
    }
}

/// Normalize only an archive-relative member name.
pub fn safe_output_path(root: &Path, name: &str) -> Result<PathBuf> {
    let normalized = rkdevtool_formats::container::safe_member_path(name)
        .map_err(|error| NativeError::invalid(error.to_string()))?;
    Ok(root.join(normalized))
}

async fn extraction_root(output: &Path) -> Result<PathBuf> {
    let absolute = if output.is_absolute() {
        output.to_path_buf()
    } else {
        std::env::current_dir()?.join(output)
    };
    let name = absolute
        .file_name()
        .ok_or_else(|| NativeError::invalid("Select a named extraction directory"))?;
    let parent = absolute
        .parent()
        .ok_or_else(|| NativeError::invalid("Extraction directory has no parent"))?;
    let root = tokio::fs::canonicalize(parent).await?.join(name);
    match tokio::fs::symlink_metadata(&root).await {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            return Err(NativeError::invalid(format!(
                "Extraction destination must be a directory without a symbolic link: {}",
                root.display()
            )));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            tokio::fs::create_dir(&root).await?;
        }
        Err(error) => return Err(error.into()),
    }
    Ok(tokio::fs::canonicalize(root).await?)
}

/// Every member parent must remain under the canonical destination and cannot be
/// a preexisting symbolic link. Final files use create_new, including on failure.
async fn checked_member_parent(root: &Path, relative: &Path, create: bool) -> Result<()> {
    let mut parent = root.to_path_buf();
    if let Some(parents) = relative.parent() {
        for component in parents.components() {
            let std::path::Component::Normal(name) = component else {
                return Err(NativeError::invalid("Invalid firmware member parent"));
            };
            parent.push(name);
            match tokio::fs::symlink_metadata(&parent).await {
                Ok(metadata) => {
                    if metadata.file_type().is_symlink() || !metadata.is_dir() {
                        return Err(NativeError::invalid(format!(
                            "Firmware member parent is not a plain directory: {}",
                            parent.display()
                        )));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {
                    tokio::fs::create_dir(&parent).await?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error.into()),
            }
            if !tokio::fs::canonicalize(&parent).await?.starts_with(root) {
                return Err(NativeError::invalid(
                    "Firmware output parent escapes its destination",
                ));
            }
        }
    }
    Ok(())
}

fn unique_entries(entries: Vec<FirmwareEntry>) -> Result<Vec<FirmwareEntry>> {
    let mut names = HashMap::new();
    let mut result = Vec::new();
    for mut entry in entries {
        entry.path = rkdevtool_formats::container::safe_member_path(&entry.path)
            .map_err(|error| NativeError::invalid(error.to_string()))?;
        let key = if cfg!(any(target_os = "windows", target_os = "macos")) {
            entry.path.to_lowercase()
        } else {
            entry.path.clone()
        };
        let region = (entry.source_offset, entry.source_length);
        if let Some(previous) = names.insert(key, region) {
            if previous != region {
                return Err(NativeError::invalid(format!(
                    "Conflicting firmware members target the same file: {}",
                    entry.path
                )));
            }
            continue;
        }
        result.push(entry);
    }
    Ok(result)
}

/// Preserve the desktop extractor's seven-column RKAF metadata alongside the
/// materialized images. Values retain their raw on-disk fields for diagnostics.
async fn partition_metadata(source: &mut FileSource, base: Option<u64>) -> Result<Option<String>> {
    let Some(base) = base else {
        return Ok(None);
    };
    let mut bytes = [0; rkdevtool_formats::rkaf::UPDATE_HEADER_SIZE];
    rkdevtool_formats::read_exact_at(source, base, &mut bytes)
        .await
        .map_err(|error| NativeError::new("invalid_firmware", error.to_string()))?;
    let header = rkdevtool_formats::rkaf::RkafHeader::decode(&bytes)
        .map_err(|error| NativeError::new("invalid_firmware", error.to_string()))?;
    let field = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes.split(|byte| *byte == 0).next().unwrap_or_default())
            .into_owned()
    };
    let mut metadata = String::new();
    for part in header.parts.iter().take(header.num_parts as usize) {
        let path = field(&part.full_path);
        if !path.is_empty() {
            writeln!(
                metadata,
                "{},{},{:#010x},{:#010x},{:#010x},{:#010x},{:#010x}",
                field(&part.name),
                path,
                part.flash_size,
                part.flash_offset,
                part.part_offset,
                part.padded_size,
                part.part_byte_count
            )
            .map_err(|error| NativeError::new("io", error.to_string()))?;
        }
    }
    Ok(Some(metadata))
}

/// Materialize an indexed firmware using one bounded buffer. Existing output
/// files are rejected before extraction; failed outputs are retained for diagnosis.
pub async fn extract_firmware(input: &Path, output: &Path) -> Result<Value> {
    let mut source = FileSource::open(input).await?;
    let index = rkdevtool_formats::inspect(&mut source)
        .await
        .map_err(|error| NativeError::new("invalid_firmware", error.to_string()))?;
    let mut members = index.entries;
    if index.info.format == "SSFW" {
        // A shared RAM Loader is referenced inside one of these complete packages.
        members.retain(|member| member.storage_mask.is_some());
    }
    // Keep the extractor's established RKFW output, including the embedded RKAF
    // package. Flashing itself uses bounded source regions and needs no copy.
    if let Some(range) = index
        .rkaf_range
        .as_ref()
        .filter(|_| index.info.format == "RKFW")
    {
        let offset = range.start;
        let length = range.end - range.start;
        members.push(FirmwareEntry {
            name: "embedded-update".into(),
            path: "embedded-update.img".into(),
            source_offset: offset,
            source_length: length,
            flash_offset_sectors: None,
            flash_size_sectors: None,
            storage_mask: None,
        });
    }
    let entries = unique_entries(members)?;
    let metadata =
        partition_metadata(&mut source, index.rkaf_range.map(|range| range.start)).await?;
    if metadata.is_some()
        && entries
            .iter()
            .any(|entry| entry.path.eq_ignore_ascii_case(PARTITION_METADATA))
    {
        return Err(NativeError::invalid(
            "A firmware member conflicts with partition-metadata.txt",
        ));
    }
    let root = extraction_root(output).await?;
    if metadata.is_some() {
        match tokio::fs::symlink_metadata(root.join(PARTITION_METADATA)).await {
            Ok(_) => {
                return Err(NativeError::invalid(
                    "Extraction will not overwrite existing partition-metadata.txt",
                ))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    for entry in &entries {
        let destination = safe_output_path(&root, &entry.path)?;
        let relative = destination
            .strip_prefix(&root)
            .map_err(|_| NativeError::invalid("Firmware member escapes extraction destination"))?;
        checked_member_parent(&root, relative, false).await?;
        match tokio::fs::symlink_metadata(&destination).await {
            Ok(_) => {
                return Err(NativeError::invalid(format!(
                    "Extraction will not overwrite an existing path: {}",
                    destination.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    let mut buffer = vec![0; COPY_BUFFER_SIZE];
    let mut files = Vec::new();
    for entry in entries {
        let destination = safe_output_path(&root, &entry.path)?;
        let relative = destination
            .strip_prefix(&root)
            .map_err(|_| NativeError::invalid("Firmware member escapes extraction destination"))?;
        checked_member_parent(&root, relative, true).await?;
        let mut sink = FileSink::create(&destination).await?;
        let mut copied = 0;
        while copied < entry.source_length {
            let count = (entry.source_length - copied).min(buffer.len() as u64) as usize;
            rkdevtool_formats::read_exact_at(
                &mut source,
                entry.source_offset + copied,
                &mut buffer[..count],
            )
            .await
            .map_err(|error| NativeError::new("io", error.to_string()))?;
            sink.file.write_all(&buffer[..count]).await?;
            copied += count as u64;
        }
        sink.flush().await?;
        files.push(json!({
            "name": entry.name,
            "path": destination,
            "size": entry.source_length,
            "flash_offset_sectors": entry.flash_offset_sectors
        }));
    }
    let metadata_path = if let Some(metadata) = metadata {
        let path = root.join(PARTITION_METADATA);
        let mut sink = FileSink::create(&path).await?;
        sink.file.write_all(metadata.as_bytes()).await?;
        sink.flush().await?;
        Some(path)
    } else {
        None
    };
    Ok(json!({
        "output_dir": root,
        "metadata_path": metadata_path,
        "files": files,
        "firmware": index.info,
        "output": format!("Extracted {} firmware member(s)", files.len())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rkdevtool_core::ByteSink;
    use rkdevtool_formats::rkaf::{RkafHeader, UPDATE_HEADER_SIZE};

    fn package(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut header = RkafHeader::default();
        header.num_parts = entries.len() as u32;
        let mut bytes = vec![0; UPDATE_HEADER_SIZE];
        for (index, (name, payload, alias)) in entries.iter().enumerate() {
            let previous = alias.then(|| header.parts[index - 1]);
            let part = &mut header.parts[index];
            part.name[..name.len()].copy_from_slice(name.as_bytes());
            part.full_path[..name.len()].copy_from_slice(name.as_bytes());
            if let Some(previous) = previous {
                part.part_offset = previous.part_offset;
                part.part_byte_count = previous.part_byte_count;
                part.padded_size = previous.padded_size;
            } else {
                part.part_offset = bytes.len() as u32;
                part.part_byte_count = payload.len() as u32;
                part.padded_size = payload.len().div_ceil(2048) as u32;
                bytes.extend_from_slice(payload);
                bytes.resize(bytes.len().next_multiple_of(2048), 0);
            }
            part.flash_offset = u32::MAX;
        }
        header.length = bytes.len() as u32;
        bytes[..UPDATE_HEADER_SIZE].copy_from_slice(&header.encode().unwrap());
        bytes.extend_from_slice(&[0; 4]);
        bytes
    }

    #[test]
    fn archive_output_is_confined_to_the_destination() {
        let root = Path::new("extracted");
        assert_eq!(
            safe_output_path(root, "Image/boot.img").unwrap(),
            root.join("Image/boot.img")
        );
        for path in [
            "../boot.img",
            "/boot.img",
            "C:\\boot.img",
            "Image/../../boot.img",
            ".",
        ] {
            assert!(safe_output_path(root, path).is_err());
        }
    }

    #[tokio::test]
    async fn random_reads_support_offsets_above_four_gib_without_large_allocations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.img");
        let offset = (1u64 << 32) + 17;
        let mut file = tokio::fs::File::create(&path).await.unwrap();
        file.set_len(offset + 4).await.unwrap();
        file.seek(std::io::SeekFrom::Start(offset)).await.unwrap();
        file.write_all(b"tail").await.unwrap();
        file.flush().await.unwrap();
        drop(file);
        let mut source = FileSource::open(&path).await.unwrap();
        let mut bytes = [0; 4];
        rkdevtool_formats::read_exact_at(&mut source, offset, &mut bytes)
            .await
            .unwrap();
        assert_eq!(&bytes, b"tail");
        assert_eq!(source.len(), offset + 4);
    }

    #[tokio::test]
    async fn extraction_preserves_member_bytes_and_deduplicates_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("update.img");
        let payload = b"boot image payload\0\xff";
        tokio::fs::write(
            &input,
            package(&[
                ("Image/boot.img", payload, false),
                ("Image/boot.img", payload, true),
            ]),
        )
        .await
        .unwrap();
        let output = dir.path().join("out");
        let result = extract_firmware(&input, &output).await.unwrap();
        assert_eq!(
            tokio::fs::read(output.join("Image/boot.img"))
                .await
                .unwrap(),
            payload
        );
        assert_eq!(result["files"].as_array().unwrap().len(), 1);
        let metadata = tokio::fs::read_to_string(output.join(PARTITION_METADATA))
            .await
            .unwrap();
        assert_eq!(metadata.lines().count(), 2);
        assert!(metadata.lines().all(|line| line.split(',').count() == 7));
        assert!(metadata.contains("Image/boot.img,Image/boot.img,0x00000000,0xffffffff,0x00000800"));
    }

    #[tokio::test]
    async fn metadata_collisions_are_rejected_before_extracting_any_member() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("update.img");
        tokio::fs::write(&input, package(&[("boot.img", b"firmware", false)]))
            .await
            .unwrap();
        let output = dir.path().join("out");
        tokio::fs::create_dir(&output).await.unwrap();
        tokio::fs::write(output.join(PARTITION_METADATA), b"keep me")
            .await
            .unwrap();
        assert!(extract_firmware(&input, &output).await.is_err());
        assert!(!output.join("boot.img").exists());
        assert_eq!(
            tokio::fs::read(output.join(PARTITION_METADATA))
                .await
                .unwrap(),
            b"keep me"
        );
    }

    #[tokio::test]
    async fn firmware_cannot_claim_the_generated_metadata_filename() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("update.img");
        tokio::fs::write(&input, package(&[(PARTITION_METADATA, b"firmware", false)]))
            .await
            .unwrap();
        let output = dir.path().join("out");
        assert!(extract_firmware(&input, &output).await.is_err());
        assert!(!output.exists());
    }

    #[tokio::test]
    async fn existing_output_files_are_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("update.img");
        tokio::fs::write(&input, package(&[("boot.img", b"firmware", false)]))
            .await
            .unwrap();
        let output = dir.path().join("out");
        tokio::fs::create_dir(&output).await.unwrap();
        tokio::fs::write(output.join("boot.img"), b"keep me")
            .await
            .unwrap();
        assert!(extract_firmware(&input, &output).await.is_err());
        assert_eq!(
            tokio::fs::read(output.join("boot.img")).await.unwrap(),
            b"keep me"
        );
    }

    #[tokio::test]
    async fn an_input_output_collision_cannot_truncate_the_input() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("update.img");
        let original = package(&[("update.img", b"firmware", false)]);
        tokio::fs::write(&input, &original).await.unwrap();
        assert!(extract_firmware(&input, dir.path()).await.is_err());
        assert_eq!(tokio::fs::read(&input).await.unwrap(), original);
    }

    #[tokio::test]
    async fn file_sink_refuses_existing_files_and_detects_input_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.bin");
        tokio::fs::write(&path, b"old").await.unwrap();
        assert!(FileSink::create(&path).await.is_err());
        let mut source = FileSource::open(&path).await.unwrap();
        tokio::fs::write(&path, b"changed size").await.unwrap();
        assert!(source.read_at(0, &mut [0; 1]).await.is_err());
        let mut sink = FileSink::create(&dir.path().join("new.bin")).await.unwrap();
        sink.write(b"new").await.unwrap();
        sink.flush().await.unwrap();
    }

    #[tokio::test]
    async fn ssfw_extracts_complete_child_packages_without_flattening_their_contents() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("update.img");
        let output = dir.path().join("output");
        let child = package(&[
            ("download.bin", b"same-loader", false),
            ("boot.img", b"system", false),
        ]);
        let mut firmware = vec![0; 2048];
        firmware[..4].copy_from_slice(b"SSFW");
        firmware[8] = 64;
        firmware[16] = 2;
        for (i, name) in ["a.img", "b.img"].iter().enumerate() {
            let offset = firmware.len() as u64;
            let entry = &mut firmware[64 + i * 64..128 + i * 64];
            entry[..8].copy_from_slice(&offset.to_le_bytes());
            entry[8..16].copy_from_slice(&(child.len() as u64).to_le_bytes());
            entry[16] = 1 << i;
            entry[32..37].copy_from_slice(name.as_bytes());
            firmware.extend_from_slice(&child);
        }
        tokio::fs::write(&input, firmware).await.unwrap();
        let files = extract_firmware(&input, &output).await.unwrap();
        assert_eq!(files["files"].as_array().unwrap().len(), 2);
        assert_eq!(tokio::fs::read(output.join("a.img")).await.unwrap(), child);
        assert_eq!(tokio::fs::read(output.join("b.img")).await.unwrap(), child);
        assert!(!output.join("download.bin").exists());
    }

    #[tokio::test]
    async fn rkfw_extraction_retains_the_embedded_package_without_its_digest_tail() {
        let dir = tempfile::tempdir().unwrap();
        let embedded = package(&[("boot.img", b"payload", false)]);
        let mut firmware = vec![0; 0x100];
        firmware[..4].copy_from_slice(b"RKFW");
        firmware[0x21..0x25].copy_from_slice(&0x100u32.to_le_bytes());
        firmware[0x25..0x29].copy_from_slice(&(embedded.len() as u32).to_le_bytes());
        firmware.extend_from_slice(&embedded);
        firmware.extend_from_slice(b"0123456789abcdef0123456789abcdef");
        let input = dir.path().join("update.img");
        tokio::fs::write(&input, firmware).await.unwrap();
        let output = dir.path().join("out");
        extract_firmware(&input, &output).await.unwrap();
        assert_eq!(
            tokio::fs::read(output.join("embedded-update.img"))
                .await
                .unwrap(),
            embedded
        );
        assert_eq!(
            tokio::fs::read(output.join("boot.img")).await.unwrap(),
            b"payload"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinked_member_parents_and_output_roots_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("update.img");
        tokio::fs::write(&input, package(&[("Image/boot.img", b"payload", false)]))
            .await
            .unwrap();
        let outside = dir.path().join("outside");
        let output = dir.path().join("out");
        tokio::fs::create_dir(&outside).await.unwrap();
        tokio::fs::create_dir(&output).await.unwrap();
        std::os::unix::fs::symlink(&outside, output.join("Image")).unwrap();
        assert!(extract_firmware(&input, &output).await.is_err());
        assert!(!outside.join("boot.img").exists());
        std::os::unix::fs::symlink(&outside, dir.path().join("linked-out")).unwrap();
        assert!(extract_firmware(&input, &dir.path().join("linked-out"))
            .await
            .is_err());
    }
}
