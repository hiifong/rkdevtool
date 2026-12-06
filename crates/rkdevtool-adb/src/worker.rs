use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
};

use adb_client::{ADBDeviceExt, ADBListItemType, RebootType};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};

use crate::{
    streams::{emit, ProgressReader, ProgressWriter, TextOutput},
    types::{WorkerMessage, WorkerRequest},
    AdbError, AdbFile, AdbRebootTarget, AdbRequest, Result,
};

pub(crate) const MAX_SCREENSHOT_BYTES: u64 = 32 * 1024 * 1024;
const MAX_REMOTE_PATH_BYTES: usize = 4096;
const HOME_COMMAND: &str =
    "if [ -n \"$HOME\" ] && [ -d \"$HOME\" ]; then cd \"$HOME\" || exit; fi; pwd -P";

/// Entry point for the private, single-operation ADB worker protocol.
///
/// Hosts must dispatch this before starting their GUI or parsing ordinary CLI commands.
pub fn worker_main() -> Result<()> {
    let result = (|| {
        let mut reader = BufReader::new(std::io::stdin());
        let mut input = Vec::new();
        (&mut reader)
            .take(crate::service::MAX_REQUEST_BYTES as u64 + 1)
            .read_until(b'\n', &mut input)?;
        if input.len() > crate::service::MAX_REQUEST_BYTES {
            return Err(AdbError::invalid(
                "ADB worker request exceeds the size limit",
            ));
        }
        let envelope: WorkerRequest = serde_json::from_slice(&input)?;
        validate_request(&envelope.request)?;
        execute(envelope, reader)
    })();
    match result {
        Ok(value) => match emit(&WorkerMessage::Result { value }) {
            Ok(()) => Ok(()),
            Err(error) => {
                emit(&WorkerMessage::Error {
                    error: error.clone(),
                })?;
                Err(error)
            }
        },
        Err(error) => {
            emit(&WorkerMessage::Error {
                error: error.clone(),
            })?;
            Err(error)
        }
    }
}

pub(crate) fn validate_request(request: &AdbRequest) -> Result<()> {
    if let Some(device_id) = request.device_id() {
        if device_id.is_empty() || device_id.len() > 512 || device_id.chars().any(char::is_control)
        {
            return Err(AdbError::invalid("An exact ADB USB device ID is required"));
        }
    }
    match request {
        AdbRequest::Shell { command, .. } => {
            if command.is_empty() || command.len() > 64 * 1024 || command.contains('\0') {
                return Err(AdbError::invalid(
                    "Shell command must contain 1–65536 bytes without NUL",
                ));
            }
        }
        AdbRequest::Terminal { cols, rows, .. } => {
            crate::types::validate_terminal_size(*cols, *rows)?
        }
        AdbRequest::List { path, .. } => validate_remote_path(path)?,
        AdbRequest::Push {
            source,
            destination,
            ..
        } => {
            validate_remote_path(destination)?;
            if destination.ends_with('/') {
                return Err(AdbError::invalid(
                    "Upload destination must be a complete remote file path",
                ));
            }
            let metadata = std::fs::symlink_metadata(source)?;
            if !metadata.is_file() {
                return Err(AdbError::invalid("Upload source must be a regular file"));
            }
            // adb_client currently implements STAT v1, which cannot verify a larger upload.
            if metadata.len() > u64::from(u32::MAX) {
                return Err(AdbError::invalid(
                    "Direct ADB uploads larger than 4 GiB are not yet supported",
                ));
            }
        }
        AdbRequest::Pull {
            source,
            destination,
            ..
        } => {
            validate_remote_path(source)?;
            validate_output_path(destination)?;
        }
        AdbRequest::Screenshot { destination, .. } => validate_output_path(destination)?,
        AdbRequest::ListDevices
        | AdbRequest::Info { .. }
        | AdbRequest::Reboot { .. }
        | AdbRequest::CaptureScreenshot { .. } => {}
    }
    Ok(())
}

fn validate_output_path(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() || path.file_name().is_none() {
        return Err(AdbError::invalid("A local output file path is required"));
    }
    Ok(())
}

fn validate_remote_path(path: &str) -> Result<()> {
    if !path.starts_with('/')
        || path.len() > MAX_REMOTE_PATH_BYTES
        || path.chars().any(char::is_control)
    {
        return Err(AdbError::invalid(
            "Remote path must be absolute, at most 4096 bytes, and contain no control characters",
        ));
    }
    Ok(())
}

fn execute(envelope: WorkerRequest, input: BufReader<std::io::Stdin>) -> Result<Value> {
    if matches!(envelope.request, AdbRequest::ListDevices) {
        return Ok(serde_json::to_value(crate::devices::list()?)?);
    }
    let device_id = envelope
        .request
        .device_id()
        .ok_or_else(|| AdbError::invalid("Missing ADB device ID"))?;
    let target = crate::devices::select(device_id)?;
    if let AdbRequest::Terminal { cols, rows, .. } = envelope.request {
        return match target {
            crate::devices::Target::Server(entry) => {
                crate::server::run_terminal(&entry, cols, rows, input)
            }
            crate::devices::Target::Usb(selected) => {
                let key_path = crate::keys::ensure_key(&envelope.key_dir)?;
                crate::terminal::run(selected, &key_path, cols, rows, input)
            }
        };
    }
    let mut server_entry = None;
    let device: Box<dyn ADBDeviceExt> = match target {
        crate::devices::Target::Server(entry) => {
            emit_log("Using the exact board through the existing local ADB server")?;
            let device = crate::server::client(&entry)?;
            server_entry = Some(entry);
            Box::new(device)
        }
        crate::devices::Target::Usb(selected) => {
            emit_log("Connecting directly to the selected ADB USB interface; unlock the device and approve this computer if prompted")?;
            crate::usb::validate_client_interface(&selected)?;
            let key_path = crate::keys::ensure_key(&envelope.key_dir)?;
            Box::new(
                adb_client::usb::ADBUSBDevice::new_from_transport(
                    adb_client::usb::USBTransport::new_from_device(selected),
                    Some(key_path),
                )
                .map_err(adb_error)?,
            )
        }
    };
    match envelope.request {
        AdbRequest::ListDevices => Err(AdbError::invalid(
            "Unexpected list request after connecting",
        )),
        AdbRequest::Terminal { .. } => Err(AdbError::invalid(
            "Unexpected terminal request after ordinary ADB connection",
        )),
        AdbRequest::Info { .. } => {
            let mut output = TextOutput::new(false);
            shell_command(
                device.as_ref(),
                server_entry.as_ref(),
                "getprop",
                Some(&mut output),
                None,
            )?;
            if output.truncated() {
                return Err(AdbError::new(
                    "output_limit",
                    "Device properties exceeded the output limit",
                ));
            }
            let properties: BTreeMap<_, _> =
                output.text().lines().filter_map(parse_property).collect();
            if properties.is_empty() {
                emit_log("Android getprop properties are unavailable on this system; shell and file operations remain available")?;
            }
            let mut output = TextOutput::new(false);
            let home = match shell_command(
                device.as_ref(),
                server_entry.as_ref(),
                HOME_COMMAND,
                Some(&mut output),
                None,
            ) {
                Ok(status) if status.is_none_or(|status| status == 0) && !output.truncated() => {
                    parse_home(&output.text()).unwrap_or_else(|| "/".into())
                }
                _ => "/".into(),
            };
            Ok(json!({"properties": properties, "home": home}))
        }
        AdbRequest::Shell { command, .. } => {
            let mut output = TextOutput::new(true);
            let mut errors = TextOutput::with_kind(true, "stderr");
            let exit_code = shell_command(
                device.as_ref(),
                server_entry.as_ref(),
                &command,
                Some(&mut output),
                Some(&mut errors),
            )?;
            output.finish()?;
            errors.finish()?;
            // The upstream direct-USB implementation uses legacy shell: stderr is merged and no exit status is supplied.
            Ok(
                json!({"exit_code": exit_code, "stdout": output.text(), "stderr": errors.text(), "truncated": output.truncated() || errors.truncated()}),
            )
        }
        AdbRequest::List { path, .. } => {
            let items = device.list(&path).map_err(adb_error)?;
            if items.len() > 10_000 {
                return Err(AdbError::new(
                    "output_limit",
                    "Directory has more than 10000 entries",
                ));
            }
            let mut files = Vec::with_capacity(items.len());
            for item in items {
                let (kind, entry) = match item {
                    ADBListItemType::Directory(entry) => ("directory", entry),
                    ADBListItemType::File(entry) => ("file", entry),
                    ADBListItemType::Symlink(entry) => ("symlink", entry),
                    ADBListItemType::Fifo(entry)
                    | ADBListItemType::CharacterDevice(entry)
                    | ADBListItemType::BlockDevice(entry)
                    | ADBListItemType::Socket(entry)
                    | ADBListItemType::Other(entry) => ("other", entry),
                };
                if entry.name == "." || entry.name == ".." {
                    continue;
                }
                if entry.name.len() > 1024
                    || entry.name.contains('/')
                    || entry.name.chars().any(char::is_control)
                {
                    return Err(AdbError::new(
                        "protocol",
                        "Device returned an invalid directory entry",
                    ));
                }
                files.push(AdbFile {
                    path: format!("{}/{}", path.trim_end_matches('/'), entry.name),
                    name: entry.name,
                    kind: kind.into(),
                    size: entry.size.into(),
                    modified: entry.time.into(),
                    mode: entry.permissions,
                });
            }
            files.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(json!({"files": files}))
        }
        AdbRequest::Push {
            source,
            destination,
            ..
        } => {
            let mut file = File::open(&source)?;
            let metadata = file.metadata()?;
            if !metadata.is_file() {
                return Err(AdbError::invalid("Upload source must be a regular file"));
            }
            let size = metadata.len();
            if size > u64::from(u32::MAX) {
                return Err(AdbError::invalid(
                    "Direct ADB uploads larger than 4 GiB are not yet supported",
                ));
            }
            emit_progress("push", 0, Some(size))?;
            let mut input = ProgressReader::new(&mut file, size);
            device.push(&mut input, &destination).map_err(adb_error)?;
            if input.completed() != size {
                return Err(AdbError::new(
                    "transfer",
                    "Upload source size changed during transfer",
                ));
            }
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                metadata.permissions().mode() & 0o777
            };
            #[cfg(not(unix))]
            let mode = 0o644_u32;
            // Upstream SEND uses 0777. Restore the source's ordinary permission bits and verify them through sync STAT.
            let command = format!("chmod {mode:03o} {}", shell_quote(&destination));
            let mut output = TextOutput::new(false);
            shell_command(
                device.as_ref(),
                server_entry.as_ref(),
                &command,
                Some(&mut output),
                None,
            )?;
            let remote = device.stat(&destination).map_err(adb_error)?;
            if u64::from(remote.file_size) != size {
                return Err(AdbError::new(
                    "transfer",
                    "Uploaded file size could not be verified",
                ));
            }
            if remote.file_perm & 0o777 != mode {
                emit_log("File uploaded; this device filesystem did not preserve the source permission bits (shared Android storage may use fixed permissions)")?;
            }
            emit_progress("push", size, Some(size))?;
            Ok(json!({"bytes": size, "path": destination}))
        }
        AdbRequest::Pull {
            source,
            destination,
            ..
        } => {
            let metadata = device.stat(&source).map_err(adb_error)?;
            if metadata.file_perm & 0o170000 != 0o100000 {
                return Err(AdbError::invalid("Download source must be a regular file"));
            }
            let size = u64::from(metadata.file_size);
            let mut file = open_output(&destination)?;
            emit_progress("pull", 0, Some(size))?;
            let mut output = ProgressWriter::new(file.try_clone()?, "pull", Some(size), Some(size));
            device.pull(&source, &mut output).map_err(adb_error)?;
            output.flush()?;
            if output.completed() != size {
                return Err(AdbError::new(
                    "transfer",
                    "Downloaded file size differs from the device metadata",
                ));
            }
            file.flush()?;
            emit_progress("pull", size, Some(size))?;
            Ok(json!({"bytes": size, "path": destination}))
        }
        AdbRequest::Screenshot { destination, .. } => {
            let mut file = open_output(&destination)?;
            let size = capture_png(device.as_ref(), &mut file)?;
            let preview_url = if size <= crate::image::MAX_PREVIEW_BYTES {
                Some(png_preview(&mut file)?)
            } else {
                None
            };
            Ok(json!({"bytes": size, "path": destination, "preview_url": preview_url}))
        }
        AdbRequest::CaptureScreenshot { .. } => {
            let mut file = tempfile::tempfile()?;
            let size = capture_png(device.as_ref(), &mut file)?;
            let preview_url = png_preview(&mut file)?;
            Ok(json!({"bytes": size, "preview_url": preview_url}))
        }
        AdbRequest::Reboot { target, .. } => {
            device
                .reboot(match target {
                    AdbRebootTarget::System => RebootType::System,
                    AdbRebootTarget::Recovery => RebootType::Recovery,
                    AdbRebootTarget::Bootloader => RebootType::Bootloader,
                })
                .map_err(adb_error)?;
            Ok(json!({"completed": true, "target": target}))
        }
    }
}

fn shell_command(
    device: &dyn ADBDeviceExt,
    server: Option<&crate::server::ServerEntry>,
    command: &str,
    stdout: Option<&mut dyn Write>,
    stderr: Option<&mut dyn Write>,
) -> Result<Option<u32>> {
    if let Some(server) = server {
        crate::server::shell_command(server, command, stdout, stderr)
    } else {
        device
            .shell_command(command, stdout, stderr)
            .map(|status| status.map(u32::from))
            .map_err(adb_error)
    }
}

fn parse_home(output: &str) -> Option<String> {
    let path = output
        .strip_suffix("\r\n")
        .or_else(|| output.strip_suffix('\n'))
        .unwrap_or(output);
    if !path.starts_with('/')
        || path.len() > MAX_REMOTE_PATH_BYTES
        || path.chars().any(char::is_control)
    {
        return None;
    }
    Some(path.to_owned())
}

fn capture_png(device: &dyn ADBDeviceExt, file: &mut File) -> Result<u64> {
    emit_progress("screenshot", 0, None)?;
    let writer = ProgressWriter::new(
        file.try_clone()?,
        "screenshot",
        None,
        Some(MAX_SCREENSHOT_BYTES),
    );
    // Keep stdin open until screencap closes its binary exec stream. EOF would close the remote exec too early.
    let (release, reader) = std::sync::mpsc::channel();
    let result = device.exec(
        "screencap -p",
        Box::new(WaitForRemote(reader)),
        Box::new(writer),
    );
    let _ = release.send(());
    result.map_err(adb_error)?;
    validate_png(file)?;
    let size = file.metadata()?.len();
    emit_progress("screenshot", size, Some(size))?;
    Ok(size)
}

fn png_preview(file: &mut File) -> Result<String> {
    let size = file.metadata()?.len();
    if size > crate::image::MAX_PREVIEW_BYTES {
        return Err(AdbError::new(
            "output_limit",
            "Screenshot exceeds the 16 MiB preview limit",
        ));
    }
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(crate::image::MAX_PREVIEW_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > crate::image::MAX_PREVIEW_BYTES {
        return Err(AdbError::new(
            "output_limit",
            "Screenshot exceeds the 16 MiB preview limit",
        ));
    }
    Ok(format!("data:image/png;base64,{}", STANDARD.encode(bytes)))
}

fn open_output(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .write(true)
        .truncate(true)
        .open(path)?)
}

pub(crate) fn validate_png(file: &mut File) -> Result<()> {
    let size = file.metadata()?.len();
    if !(8..=MAX_SCREENSHOT_BYTES).contains(&size) {
        return Err(AdbError::new(
            "screenshot",
            "Screenshot is truncated or exceeds the 32 MiB limit",
        ));
    }
    file.seek(SeekFrom::Start(0))?;
    let mut signature = [0; 8];
    file.read_exact(&mut signature)?;
    if signature != [137, 80, 78, 71, 13, 10, 26, 10] {
        return Err(AdbError::new(
            "screenshot",
            "Device did not return a PNG screenshot; screencap may be unavailable or access was denied",
        ));
    }
    if size < 57 {
        return Err(invalid_png());
    }
    let mut offset = 8_u64;
    let mut first = true;
    let mut image_data = false;
    let mut buffer = [0_u8; 16 * 1024];
    while offset < size {
        if size - offset < 12 {
            return Err(invalid_png());
        }
        let mut header = [0; 8];
        file.read_exact(&mut header)?;
        let length = u32::from_be_bytes(header[..4].try_into().map_err(|_| invalid_png())?) as u64;
        let kind = &header[4..];
        if length > size - offset - 12 || !kind.iter().all(u8::is_ascii_alphabetic) {
            return Err(invalid_png());
        }
        if first && (kind != b"IHDR" || length != 13) {
            return Err(invalid_png());
        }
        if !first && kind == b"IHDR" {
            return Err(invalid_png());
        }
        let mut hash = crc32fast::Hasher::new();
        hash.update(kind);
        let mut remaining = length;
        while remaining > 0 {
            let count = remaining.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..count])?;
            if first {
                let width = u32::from_be_bytes(buffer[..4].try_into().map_err(|_| invalid_png())?);
                let height =
                    u32::from_be_bytes(buffer[4..8].try_into().map_err(|_| invalid_png())?);
                let valid_depth = match buffer[9] {
                    0 => matches!(buffer[8], 1 | 2 | 4 | 8 | 16),
                    2 | 4 | 6 => matches!(buffer[8], 8 | 16),
                    3 => matches!(buffer[8], 1 | 2 | 4 | 8),
                    _ => false,
                };
                if width == 0
                    || height == 0
                    || width > 32768
                    || height > 32768
                    || u64::from(width) * u64::from(height) > 100_000_000
                    || !valid_depth
                    || buffer[10] != 0
                    || buffer[11] != 0
                    || buffer[12] > 1
                {
                    return Err(invalid_png());
                }
            }
            hash.update(&buffer[..count]);
            remaining -= count as u64;
        }
        let mut checksum = [0; 4];
        file.read_exact(&mut checksum)?;
        if hash.finalize() != u32::from_be_bytes(checksum) {
            return Err(invalid_png());
        }
        offset += length + 12;
        if kind == b"IDAT" && length > 0 {
            image_data = true;
        }
        if kind == b"IEND" {
            return if length == 0 && image_data && offset == size {
                Ok(())
            } else {
                Err(invalid_png())
            };
        }
        first = false;
    }
    Err(invalid_png())
}

fn invalid_png() -> AdbError {
    AdbError::new(
        "screenshot",
        "Screenshot PNG is truncated, corrupt, or has invalid dimensions",
    )
}

struct WaitForRemote(std::sync::mpsc::Receiver<()>);
impl Read for WaitForRemote {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        let _ = self.0.recv();
        Ok(0)
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn parse_property(line: &str) -> Option<(String, String)> {
    let line = line.trim().strip_prefix('[')?.strip_suffix(']')?;
    let (key, value) = line.split_once("]: [")?;
    if key.is_empty() || key.len() > 512 || key.chars().any(char::is_control) {
        return None;
    }
    Some((key.to_owned(), value.to_owned()))
}

fn emit_log(text: &str) -> Result<()> {
    emit(&WorkerMessage::Event {
        event: crate::AdbEvent::text("log", text),
    })
}
pub(crate) fn emit_progress(phase: &str, completed: u64, total: Option<u64>) -> Result<()> {
    emit(&WorkerMessage::Event {
        event: crate::AdbEvent::progress(phase, completed, total),
    })
}

fn adb_error(error: adb_client::RustADBError) -> AdbError {
    if let adb_client::RustADBError::UsbError(error) = &error {
        return crate::usb::describe_error(*error, "Direct ADB USB connection or transfer");
    }
    let code = match &error {
        adb_client::RustADBError::UsbError(rusb::Error::Access) => "access_denied",
        adb_client::RustADBError::UsbError(rusb::Error::NoDevice)
        | adb_client::RustADBError::DeviceNotFound(_) => "device_not_found",
        adb_client::RustADBError::DeviceBusy
        | adb_client::RustADBError::UsbError(rusb::Error::Busy) => "device_busy",
        adb_client::RustADBError::UsbError(rusb::Error::Timeout) => "timeout",
        _ => "adb",
    };
    AdbError::new(code, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_validated_and_permissions_quote_shell_metacharacters() {
        for path in ["/sdcard/a b", "/data/local/tmp/a'$(id);b"] {
            validate_remote_path(path).unwrap();
        }
        for path in ["relative", "/tmp/\0bad", "/tmp/\nbad"] {
            assert!(validate_remote_path(path).is_err());
        }
        assert_eq!(shell_quote("/tmp/a'$(id);b"), "'/tmp/a'\\''$(id);b'");
        assert_eq!(
            parse_property("[ro.product.model]: [A [test]]"),
            Some(("ro.product.model".into(), "A [test]".into()))
        );
    }

    #[test]
    fn only_regular_uploads_are_accepted_including_empty_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("empty");
        File::create(&file).unwrap();
        let request = AdbRequest::Push {
            device_id: "exact-device".into(),
            source: file,
            destination: "/tmp/empty".into(),
        };
        validate_request(&request).unwrap();
        let directory = AdbRequest::Push {
            device_id: "exact-device".into(),
            source: dir.path().to_owned(),
            destination: "/tmp/file".into(),
        };
        assert!(validate_request(&directory).is_err());
    }

    #[test]
    fn screenshots_require_png_and_enforce_the_size_limit() {
        let png = include!("../tests/support/png.rs");
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"not a png").unwrap();
        assert_eq!(validate_png(&mut file).unwrap_err().code, "screenshot");
        file.seek(SeekFrom::Start(0)).unwrap();
        file.write_all(&png).unwrap();
        validate_png(&mut file).unwrap();
        file.set_len(png.len() as u64 - 1).unwrap();
        assert!(validate_png(&mut file).is_err());
        file.set_len(8).unwrap();
        assert!(validate_png(&mut file).is_err());
        file.set_len(MAX_SCREENSHOT_BYTES + 1).unwrap();
        assert!(validate_png(&mut file).is_err());
    }

    #[test]
    fn device_home_is_a_single_absolute_path_and_preserves_spaces() {
        assert_eq!(
            parse_home("/data/local/tmp\n"),
            Some("/data/local/tmp".into())
        );
        assert_eq!(parse_home("/home/a b \r\n"), Some("/home/a b ".into()));
        for invalid in [
            "relative\n",
            "/a\n/b\n",
            "/a\n\n",
            "error: denied\n",
            "/a\0b",
        ] {
            assert!(parse_home(invalid).is_none(), "{invalid:?}");
        }
    }

    #[test]
    fn capture_preview_preserves_png_bytes_and_rejects_oversized_previews() {
        let png: Vec<u8> = include!("../tests/support/png.rs");
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&png).unwrap();
        let preview = png_preview(&mut file).unwrap();
        assert_eq!(
            STANDARD
                .decode(preview.strip_prefix("data:image/png;base64,").unwrap())
                .unwrap(),
            png
        );
        file.set_len(crate::image::MAX_PREVIEW_BYTES + 1).unwrap();
        assert_eq!(png_preview(&mut file).unwrap_err().code, "output_limit");
    }
}
