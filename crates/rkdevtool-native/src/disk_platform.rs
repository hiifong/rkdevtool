//! Whole-disk adapters. Enumeration is read-only. Only open_disk unmounts
//! filesystems; callers must obtain consent and validate input file locations.
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    process::{Command, Output},
};

use rkdevtool_core::CancellationToken;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
#[cfg(not(target_os = "macos"))]
use std::fs::OpenOptions;

use crate::{NativeError, Result};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct PhysicalDisk {
    /// Canonical whole-disk device path, never a partition or mount point.
    pub id: String,
    pub name: String,
    pub size: u64,
    pub block_size: u32,
    pub removable: bool,
    pub system: bool,
    pub read_only: bool,
    pub mountpoints: Vec<String>,
    /// Opaque media identity used to detect replacement since selection.
    pub identity: String,
}

struct DiskRecord {
    disk: PhysicalDisk,
    #[allow(dead_code)]
    volumes: Vec<String>,
}

/// Owns the raw disk and all filesystem locks for the write/verify task.
/// Drop releases locks without remounting possibly incomplete media.
pub struct DiskHandle {
    file: File,
    #[cfg(windows)]
    _volumes: Vec<File>,
}

impl Read for DiskHandle {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.file.read(bytes)
    }
}
impl Write for DiskHandle {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.file.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
impl Seek for DiskHandle {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.file.seek(position)
    }
}
impl DiskHandle {
    /// Flush media writes and prevent Linux read-back from reusing the data
    /// that buffered writes left in this block device's page cache.
    pub fn sync_for_readback(&self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            use std::os::fd::AsRawFd;
            // Darwin sys/disk.h: _IO('d', 22). File::sync_all uses
            // F_FULLFSYNC on macOS, which raw /dev/rdisk devices do not support.
            const DKIOCSYNCHRONIZECACHE: libc::c_ulong = 0x2000_6416;
            retry_disk_sync(|| {
                // SAFETY: file owns the live raw-disk descriptor. This ioctl
                // flushes its media cache and takes no pointer or payload.
                if unsafe { libc::ioctl(self.file.as_raw_fd(), DKIOCSYNCHRONIZECACHE) } == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            })
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            self.file.sync_all()?;
            // Linux include/uapi/linux/fs.h: BLKFLSBUF = _IO(0x12, 97).
            // fsync flushes writes, but buffered reads can still hit the block
            // device page cache. Invalidate only this exclusively opened disk.
            retry_disk_sync(|| {
                // SAFETY: file owns the live disk descriptor. BLKFLSBUF takes
                // no pointer or payload; it flushes and invalidates this disk.
                if unsafe { libc::ioctl(self.file.as_raw_fd(), libc::_IO(0x12, 97)) } == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        self.file.sync_all()
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn retry_disk_sync(mut synchronize: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    loop {
        match synchronize() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

pub fn list_disks() -> Result<Vec<PhysicalDisk>> {
    Ok(platform_records()?
        .into_iter()
        .map(|record| record.disk)
        .collect())
}

fn validate_selection(expected: &PhysicalDisk, actual: &PhysicalDisk) -> Result<()> {
    if actual.system {
        return Err(NativeError::new(
            "disk_system",
            "System and internal disks cannot be overwritten",
        ));
    }
    if actual.read_only {
        return Err(NativeError::new(
            "disk_read_only",
            "The selected disk is read-only",
        ));
    }
    if expected.id != actual.id
        || expected.identity != actual.identity
        || expected.size != actual.size
        || expected.block_size != actual.block_size
    {
        return Err(NativeError::new(
            "disk_changed",
            "The selected disk changed; refresh and select it again",
        ));
    }
    if actual.size == 0 || !matches!(actual.block_size, 512 | 1024 | 2048 | 4096) {
        return Err(NativeError::new(
            "disk_geometry",
            "Unsupported disk geometry",
        ));
    }
    Ok(())
}

fn selected_record(expected: &PhysicalDisk) -> Result<DiskRecord> {
    let record = platform_records()?
        .into_iter()
        .find(|record| record.disk.id == expected.id)
        .ok_or_else(|| {
            NativeError::new(
                "disk_disconnected",
                "The selected disk is no longer connected",
            )
        })?;
    validate_selection(expected, &record.disk)?;
    Ok(record)
}

/// Reject an input/staging file on the selected target before unmounting it.
pub fn ensure_source_off_disk(disk: &PhysicalDisk, path: &Path) -> Result<()> {
    let record = selected_record(disk)?;
    let source = path.canonicalize().map_err(NativeError::from)?;
    if record
        .disk
        .mountpoints
        .iter()
        .any(|mount| path_inside_mount(&source, mount))
    {
        return Err(NativeError::new(
            "disk_contains_source",
            "The image or temporary file is on the selected disk; move it to another disk first",
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn path_inside_mount(source: &Path, mount: &str) -> bool {
    !mount.is_empty() && source.starts_with(Path::new(mount))
}
#[cfg(windows)]
fn path_inside_mount(source: &Path, mount: &str) -> bool {
    windows_path_inside_mount(&source.to_string_lossy(), mount)
}
#[cfg(any(windows, test))]
fn windows_path_inside_mount(source: &str, mount: &str) -> bool {
    let source = source.to_ascii_lowercase();
    let source = source.strip_prefix(r"\\?\").unwrap_or(&source);
    let mount = mount.trim_end_matches(['\\', '/']).to_ascii_lowercase();
    let mount = mount.strip_prefix(r"\\?\").unwrap_or(&mount);
    !mount.is_empty()
        && (source == mount
            || source
                .strip_prefix(mount)
                .is_some_and(|rest| rest.starts_with(['\\', '/'])))
}

/// Revalidate, unmount and exclusively open the selected whole disk.
pub fn open_disk(
    expected: &PhysicalDisk,
    cancel: &CancellationToken,
    _progress: &crate::disk::ProgressSink,
) -> Result<DiskHandle> {
    crate::disk::check_cancel(cancel)?;
    let record = selected_record(expected)?;
    #[cfg(target_os = "macos")]
    {
        platform_open(expected, &record, cancel, _progress)
    }
    #[cfg(not(target_os = "macos"))]
    {
        platform_open(expected, &record)
    }
}

fn disk_io(error: io::Error) -> NativeError {
    NativeError::new(
        if error.kind() == io::ErrorKind::PermissionDenied {
            "disk_permission"
        } else {
            "disk_io"
        },
        error.to_string(),
    )
}
fn checked_output(command: &mut Command) -> Result<Output> {
    let output = command.output().map_err(disk_io)?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let fallback = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        return Err(NativeError::new(
            "disk_access",
            if error.is_empty() { fallback } else { error },
        ));
    }
    Ok(output)
}

#[cfg(unix)]
fn attachment_identity(path: &Path) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(path).map_err(disk_io)?;
    Ok(format!(
        "{}:{}:{}:{}",
        metadata.rdev(),
        metadata.ino(),
        metadata.ctime(),
        metadata.ctime_nsec()
    ))
}

#[cfg(target_os = "linux")]
fn platform_records() -> Result<Vec<DiskRecord>> {
    let output = checked_output(Command::new("/usr/bin/lsblk").args([
        "--json",
        "--bytes",
        "--paths",
        "--output",
        "NAME,TYPE,SIZE,LOG-SEC,MODEL,SERIAL,WWN,RM,RO,HOTPLUG,TRAN,MOUNTPOINTS,MAJ:MIN",
    ]))?;
    let mut records = linux_records(
        &serde_json::from_slice(&output.stdout)
            .map_err(|error| NativeError::new("disk_enumeration", error.to_string()))?,
    )?;
    for record in &mut records {
        let name = Path::new(&record.disk.id)
            .file_name()
            .ok_or_else(|| NativeError::new("disk_enumeration", "Invalid device node"))?;
        let sequence =
            std::fs::read_to_string(Path::new("/sys/class/block").join(name).join("diskseq"))
                .ok()
                .filter(|value| {
                    !value.trim().is_empty()
                        && value.trim().bytes().all(|byte| byte.is_ascii_digit())
                });
        let node = attachment_identity(Path::new(&record.disk.id))?;
        record.disk.identity.push_str(&format!(
            "|{}|{}",
            sequence.as_deref().unwrap_or_default().trim(),
            node
        ));
    }
    Ok(records)
}

#[cfg(any(target_os = "linux", test))]
fn linux_records(value: &serde_json::Value) -> Result<Vec<DiskRecord>> {
    use serde_json::Value;
    fn text(value: &Value, key: &str) -> String {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }
    fn integer(value: &Value, key: &str) -> u64 {
        value
            .get(key)
            .and_then(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()))
            .unwrap_or(0)
    }
    fn flag(value: &Value, key: &str) -> bool {
        value.get(key).is_some_and(|value| {
            value.as_bool().unwrap_or_else(|| {
                value.as_u64() == Some(1) || matches!(value.as_str(), Some("1" | "true"))
            })
        })
    }
    fn descendants<'a>(value: &'a Value, result: &mut Vec<&'a Value>) {
        result.push(value);
        if let Some(entries) = value.get("children").and_then(Value::as_array) {
            for entry in entries {
                descendants(entry, result);
            }
        }
    }
    let entries = value
        .get("blockdevices")
        .and_then(Value::as_array)
        .ok_or_else(|| NativeError::new("disk_enumeration", "lsblk did not return a disk list"))?;
    let mut result = Vec::new();
    let mut root_found = false;
    for entry in entries {
        if text(entry, "type") != "disk" {
            continue;
        }
        let mut children = Vec::new();
        descendants(entry, &mut children);
        let mountpoints: Vec<String> = children
            .iter()
            .flat_map(|value| {
                value
                    .get("mountpoints")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|mount| !mount.is_empty())
                    .map(str::to_owned)
            })
            .collect();
        root_found |= mountpoints.iter().any(|mount| mount == "/");
        let external = flag(entry, "rm") || flag(entry, "hotplug") || text(entry, "tran") == "usb";
        let system = !external
            || mountpoints.iter().any(|mount| {
                mount == "/"
                    || mount == "[SWAP]"
                    || ["/boot", "/usr", "/var", "/home", "/nix", "/opt"]
                        .iter()
                        .any(|prefix| Path::new(mount).starts_with(prefix))
            });
        let id = text(entry, "name");
        if !id.starts_with("/dev/") || id.contains("..") {
            continue;
        }
        let size = integer(entry, "size");
        let block_size = u32::try_from(integer(entry, "log-sec")).unwrap_or(0);
        let model = text(entry, "model").trim().to_owned();
        let identity = format!(
            "{}|{}|{}|{}|{}|{}",
            id,
            text(entry, "maj:min"),
            text(entry, "serial"),
            text(entry, "wwn"),
            size,
            block_size
        );
        let volumes = children
            .iter()
            .rev()
            .filter(|value| {
                value
                    .get("mountpoints")
                    .and_then(Value::as_array)
                    .is_some_and(|mounts| {
                        mounts
                            .iter()
                            .any(|mount| mount.as_str().is_some_and(|m| m.starts_with('/')))
                    })
            })
            .map(|value| text(value, "name"))
            .collect();
        result.push(DiskRecord {
            disk: PhysicalDisk {
                name: if model.is_empty() { id.clone() } else { model },
                id,
                size,
                block_size,
                removable: flag(entry, "rm"),
                system,
                read_only: entry.get("ro").is_none_or(|value| {
                    value.as_bool().unwrap_or_else(|| value.as_u64() != Some(0))
                }),
                mountpoints,
                identity,
            },
            volumes,
        });
    }
    // Restricted namespaces may omit the root device. Fail closed if ownership
    // of the host system disk cannot be established.
    if !root_found {
        for record in &mut result {
            record.disk.system = true;
        }
    }
    Ok(result)
}

#[cfg(target_os = "linux")]
fn platform_open(expected: &PhysicalDisk, record: &DiskRecord) -> Result<DiskHandle> {
    use std::os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, OpenOptionsExt},
    };
    for volume in &record.volumes {
        checked_output(Command::new("/bin/umount").args(["--", volume]))?;
    }
    selected_record(expected)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_EXCL | libc::O_CLOEXEC)
        .open(&expected.id)
        .map_err(disk_io)?;
    if !file
        .metadata()
        .map_err(disk_io)?
        .file_type()
        .is_block_device()
    {
        return Err(NativeError::new(
            "disk_target",
            "The selected target is not a block device",
        ));
    }
    let mut size = 0u64;
    let mut block_size = 0u32;
    const BLKGETSIZE64: libc::c_ulong = 0x8008_1272;
    // BLKGETSIZE64 and BLKSSZGET write exactly the supplied integer payloads.
    let geometry_ok = unsafe {
        libc::ioctl(file.as_raw_fd(), BLKGETSIZE64, &mut size) == 0
            && libc::ioctl(file.as_raw_fd(), libc::BLKSSZGET, &mut block_size) == 0
    };
    if !geometry_ok {
        return Err(disk_io(io::Error::last_os_error()));
    }
    if size != expected.size || block_size != expected.block_size {
        return Err(NativeError::new(
            "disk_changed",
            "Disk geometry changed while opening it",
        ));
    }
    selected_record(expected)?;
    Ok(DiskHandle { file })
}

#[cfg(target_os = "macos")]
fn mac_plist(args: &[&str]) -> Result<plist::Value> {
    let output = checked_output(Command::new("/usr/sbin/diskutil").args(args))?;
    plist::Value::from_reader_xml(output.stdout.as_slice())
        .map_err(|error| NativeError::new("disk_enumeration", error.to_string()))
}

#[cfg(any(target_os = "macos", test))]
fn mac_whole_disk(identifier: &str) -> Option<&str> {
    let suffix = identifier.strip_prefix("disk")?;
    let count = suffix.bytes().take_while(u8::is_ascii_digit).count();
    if count == 0 {
        return None;
    }
    let rest = &suffix[count..];
    if !rest.is_empty() && !rest.starts_with('s') {
        return None;
    }
    Some(&identifier[..4 + count])
}

#[cfg(target_os = "macos")]
fn mac_mounts() -> Result<Vec<(String, String)>> {
    // getfsstat copies into caller-owned storage (getmntinfo uses shared static
    // memory and would race concurrent discovery requests).
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    if count < 0 {
        return Err(disk_io(io::Error::last_os_error()));
    }
    let capacity = usize::try_from(count).unwrap_or(0).saturating_add(16);
    if capacity > 16384 {
        return Err(NativeError::new(
            "disk_enumeration",
            "Too many mounted filesystems",
        ));
    }
    let mut entries = Vec::<libc::statfs>::with_capacity(capacity);
    let bytes = i32::try_from(capacity * std::mem::size_of::<libc::statfs>())
        .map_err(|_| NativeError::new("disk_enumeration", "Mount table is too large"))?;
    // The kernel initializes up to capacity statfs structures in this allocation.
    let count = unsafe { libc::getfsstat(entries.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
    if count < 0 {
        return Err(disk_io(io::Error::last_os_error()));
    }
    if count as usize > capacity {
        return Err(NativeError::new(
            "disk_enumeration",
            "Mount table changed; retry discovery",
        ));
    }
    unsafe {
        entries.set_len(count as usize);
    }
    let text = |bytes: &[libc::c_char]| {
        String::from_utf8_lossy(
            &bytes
                .iter()
                .take_while(|byte| **byte != 0)
                .map(|byte| *byte as u8)
                .collect::<Vec<_>>(),
        )
        .into_owned()
    };
    Ok(entries
        .iter()
        .map(|entry| (text(&entry.f_mntonname), text(&entry.f_mntfromname)))
        .collect())
}

#[cfg(target_os = "macos")]
fn platform_records() -> Result<Vec<DiskRecord>> {
    use plist::Value;
    fn text<'a>(value: &'a Value, key: &str) -> &'a str {
        value
            .as_dictionary()
            .and_then(|v| v.get(key))
            .and_then(Value::as_string)
            .unwrap_or_default()
    }
    fn number(value: &Value, key: &str) -> u64 {
        value
            .as_dictionary()
            .and_then(|v| v.get(key))
            .and_then(Value::as_unsigned_integer)
            .unwrap_or(0)
    }
    fn flag(value: &Value, key: &str) -> bool {
        value
            .as_dictionary()
            .and_then(|v| v.get(key))
            .and_then(Value::as_boolean)
            .unwrap_or(false)
    }
    fn array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
        value
            .as_dictionary()
            .and_then(|v| v.get(key))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
    fn append_mounts(value: &Value, mounts: &mut Vec<String>) {
        let mount = text(value, "MountPoint");
        if !mount.is_empty() {
            mounts.push(mount.to_owned());
        }
        for partition in array(value, "Partitions") {
            append_mounts(partition, mounts);
        }
    }
    let root = mac_plist(&["info", "-plist", "/"])?;
    let root_parent = text(&root, "ParentWholeDisk");
    let root_id = text(&root, "DeviceIdentifier");
    let root_whole = mac_whole_disk(if root_parent.is_empty() {
        root_id
    } else {
        root_parent
    })
    .ok_or_else(|| NativeError::new("disk_enumeration", "Cannot identify the system disk"))?;
    let listing = mac_plist(&["list", "-plist", "physical"])?;
    let apfs = mac_plist(&["apfs", "list", "-plist"])?;
    let mounts = mac_mounts()?;
    let mut boot_disks = vec![root_whole.to_owned()];
    for container in array(&apfs, "Containers") {
        let is_root = text(container, "ContainerReference") == root_whole
            || array(container, "Volumes").iter().any(|volume| {
                text(volume, "MountPoint") == "/" || text(volume, "DeviceIdentifier") == root_id
            });
        if is_root {
            for store in array(container, "PhysicalStores") {
                if let Some(disk) = mac_whole_disk(text(store, "DeviceIdentifier")) {
                    boot_disks.push(disk.to_owned());
                }
            }
        }
    }
    let mut result = Vec::new();
    for entry in array(&listing, "AllDisksAndPartitions") {
        let identifier = text(entry, "DeviceIdentifier");
        if mac_whole_disk(identifier) != Some(identifier) {
            continue;
        }
        let info = mac_plist(&["info", "-plist", identifier])?;
        if !(flag(&info, "WholeDisk") || flag(&info, "Whole")) {
            continue;
        }
        let mut mountpoints = Vec::new();
        append_mounts(entry, &mut mountpoints);
        for container in array(&apfs, "Containers") {
            if array(container, "PhysicalStores")
                .iter()
                .any(|store| mac_whole_disk(text(store, "DeviceIdentifier")) == Some(identifier))
            {
                for volume in array(container, "Volumes") {
                    append_mounts(volume, &mut mountpoints);
                }
                let container_id = text(container, "ContainerReference");
                for (mount, device) in &mounts {
                    if device.strip_prefix("/dev/").and_then(mac_whole_disk) == Some(container_id) {
                        mountpoints.push(mount.clone());
                    }
                }
            }
        }
        for (mount, device) in &mounts {
            if device.strip_prefix("/dev/").and_then(mac_whole_disk) == Some(identifier) {
                mountpoints.push(mount.clone());
            }
        }
        mountpoints.sort();
        mountpoints.dedup();
        let size = number(&info, "TotalSize").max(number(&info, "Size"));
        let block_size = u32::try_from(number(&info, "DeviceBlockSize")).unwrap_or(0);
        let id = format!("/dev/{identifier}");
        let identity = format!(
            "{}|{}|{}|{}|{}|{}",
            id,
            text(&info, "DeviceTreePath"),
            text(&info, "MediaUUID"),
            size,
            block_size,
            attachment_identity(Path::new(&id))?,
        );
        let explicitly_external = info
            .as_dictionary()
            .and_then(|value| value.get("Internal"))
            .and_then(Value::as_boolean)
            == Some(false)
            || text(&info, "DeviceLocation") == "External";
        let internal = !explicitly_external
            || flag(&info, "Internal")
            || text(&info, "DeviceLocation") == "Internal";
        result.push(DiskRecord {
            disk: PhysicalDisk {
                id,
                name: text(&info, "MediaName").to_owned(),
                size,
                block_size,
                removable: flag(&info, "Removable") || flag(&info, "RemovableMedia"),
                // Internal media includes APFS stores without visible mounts.
                system: internal || boot_disks.iter().any(|disk| disk == identifier),
                read_only: !flag(&info, "WritableMedia")
                    || flag(&info, "ReadOnlyMedia")
                    || flag(&info, "ReadOnly"),
                mountpoints,
                identity,
            },
            volumes: Vec::new(),
        });
    }
    Ok(result)
}

#[cfg(target_os = "macos")]
fn platform_open(
    expected: &PhysicalDisk,
    _record: &DiskRecord,
    cancel: &CancellationToken,
    progress: &crate::disk::ProgressSink,
) -> Result<DiskHandle> {
    use std::os::{fd::AsRawFd, unix::fs::FileTypeExt};
    crate::disk::check_cancel(cancel)?;
    checked_output(Command::new("/usr/sbin/diskutil").args(["unmountDisk", &expected.id]))
        .map_err(|error| {
            NativeError::new(
                "disk_unmount",
                format!("Cannot unmount {}: {error}", expected.id),
            )
        })?;
    selected_record(expected)?;
    let identifier = expected
        .id
        .strip_prefix("/dev/disk")
        .filter(|suffix| !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit()))
        .ok_or_else(|| NativeError::new("disk_target", "Invalid whole-disk path"))?;
    let raw_path = std::path::PathBuf::from(format!("/dev/rdisk{identifier}"));
    crate::disk::emit(
        progress,
        "authorize",
        0,
        None,
        "Waiting for administrator authorization to open the selected disk",
    );
    let file = crate::disk_authopen::open(
        &raw_path,
        libc::O_RDWR | libc::O_CLOEXEC | libc::O_EXLOCK | libc::O_NONBLOCK,
        cancel,
    )?;
    crate::disk::check_cancel(cancel)?;
    if !file
        .metadata()
        .map_err(|error| {
            NativeError::new(
                "disk_geometry",
                format!("Cannot inspect {}: {error}", raw_path.display()),
            )
        })?
        .file_type()
        .is_char_device()
    {
        return Err(NativeError::new(
            "disk_target",
            "The selected target is not a raw disk",
        ));
    }
    let mut count = 0u64;
    let mut block_size = 0u32;
    const DKIOCGETBLOCKCOUNT: libc::c_ulong = 0x4008_6419;
    const DKIOCGETBLOCKSIZE: libc::c_ulong = 0x4004_6418;
    // Darwin disk.h: DKIOCGETBLOCKCOUNT and DKIOCGETBLOCKSIZE, exact payloads.
    let geometry_ok = unsafe {
        libc::ioctl(file.as_raw_fd(), DKIOCGETBLOCKCOUNT, &mut count) == 0
            && libc::ioctl(file.as_raw_fd(), DKIOCGETBLOCKSIZE, &mut block_size) == 0
    };
    if !geometry_ok {
        return Err(NativeError::new(
            "disk_geometry",
            format!(
                "Cannot read geometry of {}: {}",
                raw_path.display(),
                io::Error::last_os_error()
            ),
        ));
    }
    if count.checked_mul(u64::from(block_size)) != Some(expected.size)
        || block_size != expected.block_size
    {
        return Err(NativeError::new(
            "disk_changed",
            "Disk geometry changed while opening it",
        ));
    }
    selected_record(expected)?;
    Ok(DiskHandle { file })
}

#[cfg(windows)]
fn powershell(script: &str) -> Result<Output> {
    use std::os::windows::process::CommandExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buffer = vec![0u16; 32768];
    // Obtain an OS-owned directory without trusting caller PATH/SystemRoot.
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if length == 0 || length >= buffer.len() {
        return Err(disk_io(io::Error::last_os_error()));
    }
    let system = std::path::PathBuf::from(String::from_utf16_lossy(&buffer[..length]));
    let windows = system
        .parent()
        .ok_or_else(|| NativeError::new("disk_enumeration", "Cannot locate Windows"))?;
    let home = system.join(r"WindowsPowerShell\v1.0");
    checked_output(
        Command::new(home.join("powershell.exe"))
            .env_clear()
            .env("SystemRoot", windows)
            .env("WINDIR", windows)
            .env("PATH", &system)
            .env("PSModulePath", home.join("Modules"))
            .creation_flags(0x0800_0000)
            .args(["-NoProfile", "-NonInteractive", "-Command", script]),
    )
}

#[cfg(windows)]
fn platform_records() -> Result<Vec<DiskRecord>> {
    // Fixed script and sanitized module search path, including in the elevated
    // helper. Disk numbers are JSON fields, never command interpolation.
    let output = powershell(
        r#"$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); $all=@(Get-Partition); $r=@(Get-Disk | ForEach-Object { $d=$_; $p=@($all | Where-Object { $_.DiskNumber -eq $d.Number }); [pscustomobject]@{ Number=$d.Number; Name=$d.FriendlyName; Serial=$d.SerialNumber; UniqueId=$d.UniqueId; Size=$d.Size; BlockSize=$d.LogicalSectorSize; Bus=[string]$d.BusType; System=($d.IsBoot -or $d.IsSystem); ReadOnly=$d.IsReadOnly; Mounts=@($p | ForEach-Object { $_.AccessPaths } | Where-Object { $_ }); Volumes=@($p | ForEach-Object { $_.AccessPaths } | Where-Object { $_ -like '\\?\Volume{*' }) } }); ConvertTo-Json -InputObject $r -Depth 5 -Compress"#,
    )?;
    windows_records(
        &serde_json::from_slice(&output.stdout)
            .map_err(|error| NativeError::new("disk_enumeration", error.to_string()))?,
    )
}

#[cfg(any(windows, test))]
fn windows_records(value: &serde_json::Value) -> Result<Vec<DiskRecord>> {
    use serde_json::Value;
    let entries = value.as_array().ok_or_else(|| {
        NativeError::new("disk_enumeration", "Windows did not return a disk list")
    })?;
    Ok(entries
        .iter()
        .filter_map(|entry| {
            let number = entry.get("Number")?.as_u64()?;
            let size = entry.get("Size")?.as_u64()?;
            let block_size = u32::try_from(entry.get("BlockSize")?.as_u64()?).ok()?;
            let id = format!(r"\\.\PhysicalDrive{number}");
            let text = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or_default();
            let strings = |key: &str| {
                entry
                    .get(key)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            };
            // A secondary embedded eMMC can report MMC without being the OS
            // disk. USB readers/enclosures and removable SD media are targets.
            let external = matches!(text("Bus"), "USB" | "SD");
            let identity = format!(
                "{}|{}|{}|{}|{}",
                id,
                text("Serial"),
                text("UniqueId"),
                size,
                block_size
            );
            Some(DiskRecord {
                disk: PhysicalDisk {
                    id,
                    name: text("Name").to_owned(),
                    size,
                    block_size,
                    removable: external,
                    system: !external
                        || entry.get("System").and_then(Value::as_bool).unwrap_or(true),
                    read_only: entry
                        .get("ReadOnly")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                    mountpoints: strings("Mounts"),
                    identity,
                },
                volumes: strings("Volumes"),
            })
        })
        .collect())
}

#[cfg(windows)]
fn windows_ioctl(file: &File, request: u32, output: &mut [u8]) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let mut returned = 0u32;
    // Synchronous request: the handle and exact-length output stay live.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            request,
            std::ptr::null(),
            0,
            output.as_mut_ptr().cast(),
            output.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(disk_io(io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(windows)]
fn platform_open(expected: &PhysicalDisk, record: &DiskRecord) -> Result<DiskHandle> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::{
        Storage::FileSystem::{FILE_FLAG_WRITE_THROUGH, FILE_SHARE_READ, FILE_SHARE_WRITE},
        System::Ioctl::{
            FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
        },
    };
    let mut volumes = Vec::new();
    for volume in &record.volumes {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(volume.trim_end_matches('\\'))
            .map_err(disk_io)?;
        // FSCTL_LOCK_VOLUME / FSCTL_DISMOUNT_VOLUME. Retaining these handles
        // prevents filesystem remounts during raw writes and verification.
        windows_ioctl(&file, FSCTL_LOCK_VOLUME, &mut [])?;
        windows_ioctl(&file, FSCTL_DISMOUNT_VOLUME, &mut [])?;
        volumes.push(file);
    }
    selected_record(expected)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_WRITE_THROUGH)
        .open(&expected.id)
        .map_err(disk_io)?;
    let mut geometry = [0u8; 256];
    windows_ioctl(&file, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &mut geometry)?;
    let block_size = u32::from_le_bytes(geometry[20..24].try_into().expect("fixed geometry field"));
    let size = u64::from_le_bytes(geometry[24..32].try_into().expect("fixed geometry field"));
    let mut number = [0u8; 12];
    windows_ioctl(&file, IOCTL_STORAGE_GET_DEVICE_NUMBER, &mut number)?;
    let disk_number =
        u32::from_le_bytes(number[4..8].try_into().expect("fixed device-number field"));
    if size != expected.size
        || block_size != expected.block_size
        || expected.id != format!(r"\\.\PhysicalDrive{disk_number}")
    {
        return Err(NativeError::new(
            "disk_changed",
            "Disk identity or geometry changed while opening it",
        ));
    }
    selected_record(expected)?;
    Ok(DiskHandle {
        file,
        _volumes: volumes,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn platform_records() -> Result<Vec<DiskRecord>> {
    Err(NativeError::new(
        "unsupported",
        "Physical disk access is unavailable on this platform",
    ))
}
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn platform_open(_expected: &PhysicalDisk, _record: &DiskRecord) -> Result<DiskHandle> {
    Err(NativeError::new(
        "unsupported",
        "Physical disk access is unavailable on this platform",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn raw_disk_sync_retries_interrupts_but_preserves_media_errors() {
        let mut attempts = 0;
        retry_disk_sync(|| {
            attempts += 1;
            if attempts == 1 {
                Err(io::Error::from_raw_os_error(libc::EINTR))
            } else {
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(attempts, 2);

        for code in [
            libc::ENOTTY,
            libc::EIO,
            libc::ENXIO,
            libc::EACCES,
            libc::EPERM,
        ] {
            let mut attempts = 0;
            let error = retry_disk_sync(|| {
                attempts += 1;
                Err(io::Error::from_raw_os_error(code))
            })
            .unwrap_err();
            assert_eq!(error.raw_os_error(), Some(code));
            assert_eq!(attempts, 1);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn raw_disk_readback_requires_media_cache_control() {
        // Ordinary-file sync succeeds, but a media ioctl must reject this
        // descriptor. No physical disk is opened by this regression.
        let file = tempfile::tempfile().unwrap();
        file.sync_all().unwrap();
        let handle = DiskHandle { file };
        let error = handle.sync_for_readback().unwrap_err();
        // The kernel rejects the ordinary file; a sandbox may reject the
        // media ioctl first. Both must propagate instead of reporting success.
        assert!(
            [Some(libc::ENOTTY), Some(libc::EPERM), Some(libc::EACCES)]
                .contains(&error.raw_os_error()),
            "{error}"
        );
    }

    fn sample_disk() -> PhysicalDisk {
        PhysicalDisk {
            id: "/dev/test".into(),
            name: "Test".into(),
            size: 1024 * 1024,
            block_size: 512,
            removable: true,
            system: false,
            read_only: false,
            mountpoints: vec!["/media/test".into()],
            identity: "serial-a".into(),
        }
    }

    #[test]
    fn changed_identity_geometry_and_protected_disks_are_rejected() {
        let expected = sample_disk();
        assert!(validate_selection(&expected, &expected).is_ok());
        for change in ["identity", "size", "block", "system", "readonly"] {
            let mut actual = expected.clone();
            match change {
                "identity" => actual.identity = "serial-b".into(),
                "size" => actual.size *= 2,
                "block" => actual.block_size = 4096,
                "system" => actual.system = true,
                "readonly" => actual.read_only = true,
                _ => unreachable!(),
            }
            assert!(validate_selection(&expected, &actual).is_err(), "{change}");
        }
    }

    #[test]
    fn linux_protects_internal_system_and_swap_and_keeps_external_media() {
        let fixture = json!({"blockdevices":[
            {"name":"/dev/nvme0n1","type":"disk","size":1000000,"log-sec":512,"rm":false,"ro":false,
             "children":[{"name":"/dev/nvme0n1p1","type":"part","children":[{"name":"/dev/mapper/root","type":"crypt","mountpoints":["/"]}]}]},
            {"name":"/dev/sda","type":"disk","size":2000000,"log-sec":4096,"rm":false,"tran":"usb","ro":false,"serial":"SD1",
             "children":[{"name":"/dev/sda1","type":"part","mountpoints":["/media/user/sd"]}]},
            {"name":"/dev/sdb","type":"disk","size":2000000,"log-sec":512,"rm":true,"children":[{"name":"/dev/sdb1","mountpoints":["[SWAP]"]}]},
            {"name":"/dev/sdc","type":"disk","size":2000000,"log-sec":512,"rm":false,"tran":"sata"},
            {"name":"/dev/loop0","type":"loop","size":1000000,"log-sec":512}]});
        let records = linux_records(&fixture).unwrap();
        assert_eq!(records.len(), 4);
        assert!(records[0].disk.system);
        assert!(!records[1].disk.system);
        assert_eq!(records[1].volumes, ["/dev/sda1"]);
        assert_eq!(records[1].disk.block_size, 4096);
        assert!(records[2].disk.system);
        assert!(records[3].disk.system);
    }

    #[test]
    fn linux_unknown_root_fails_closed() {
        let records = linux_records(&json!({"blockdevices":[{"name":"/dev/sda","type":"disk","size":1024,"log-sec":512,"rm":true}]})).unwrap();
        assert!(records[0].disk.system);
    }

    #[test]
    fn mac_partition_identifiers_never_become_arbitrary_device_paths() {
        assert_eq!(mac_whole_disk("disk12s3s1"), Some("disk12"));
        assert_eq!(mac_whole_disk("disk12"), Some("disk12"));
        for input in ["disk", "rdisk1", "disk1/../../etc", "disk1foo"] {
            assert_eq!(mac_whole_disk(input), None);
        }
    }

    #[test]
    fn windows_requires_explicit_system_and_read_only_metadata() {
        let records = windows_records(&json!([
            {"Number":1,"Size":1048576,"BlockSize":512,"Name":"External","Serial":"A","UniqueId":"1",
             "System":false,"ReadOnly":false,"Bus":"USB","Mounts":["E:\\"],"Volumes":["\\\\?\\Volume{test}\\"]},
            {"Number":0,"Size":1048576,"BlockSize":512},
            {"Number":2,"Size":1048576,"BlockSize":512,"System":false,"ReadOnly":false,"Bus":"NVMe"}
        ])).unwrap();
        assert_eq!(records[0].disk.id, r"\\.\PhysicalDrive1");
        assert!(!records[0].disk.system);
        assert!(records[0].disk.removable);
        assert!(records[1].disk.system);
        assert!(records[1].disk.read_only);
        assert!(records[2].disk.system);
    }

    #[test]
    fn windows_source_paths_match_dos_mounts_and_volume_guids() {
        assert!(windows_path_inside_mount(r"\\?\E:\image.img", r"E:\"));
        assert!(windows_path_inside_mount(
            r"\\?\Volume{A}\image.img",
            r"\\?\Volume{a}\"
        ));
        assert!(windows_path_inside_mount(
            r"\\?\C:\Mount\Card\image.img",
            r"C:\Mount\Card\"
        ));
        assert!(!windows_path_inside_mount(
            r"\\?\C:\Mount\Card-old\image.img",
            r"C:\Mount\Card\"
        ));
    }

    #[cfg(not(windows))]
    #[test]
    fn source_mount_check_uses_path_components() {
        assert!(path_inside_mount(
            Path::new("/media/card/image.img"),
            "/media/card"
        ));
        assert!(!path_inside_mount(
            Path::new("/media/card-backup/image.img"),
            "/media/card"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn attachment_identity_distinguishes_replaced_device_nodes() {
        let first = tempfile::NamedTempFile::new().unwrap();
        let replacement = tempfile::NamedTempFile::new().unwrap();
        assert_ne!(
            attachment_identity(first.path()).unwrap(),
            attachment_identity(replacement.path()).unwrap()
        );
        assert_eq!(
            attachment_identity(first.path()).unwrap(),
            attachment_identity(first.path()).unwrap()
        );
    }
}
