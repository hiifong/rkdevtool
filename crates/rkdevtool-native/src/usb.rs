//! Native RockUSB transports and physical device identity.

use crate::locks::DeviceLock;
use crate::{DeviceDescriptor, NativeError, Result};
use rkdevtool_core::{
    Capability, ChipInfo, DeviceIo, Error, FlashId, FlashInfo, ResetOpcode, StorageIndex,
};
use std::path::Path;
use std::time::Duration;

#[cfg(not(target_os = "windows"))]
type UsbDevice = rkdevtool_rockusb::nusb::Device;
#[cfg(target_os = "windows")]
type UsbDevice = rkdevtool_rockusb::windows::Device;

struct Candidate {
    descriptor: DeviceDescriptor,
    usb_identity: UsbIdentity,
    usb3_ready: Option<bool>,
    incarnation: String,
    connection_instance: Option<String>,
    #[cfg(not(target_os = "windows"))]
    info: nusb::DeviceInfo,
    #[cfg(target_os = "windows")]
    interface_path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UsbIdentity {
    vendor_id: u16,
    product_id: u16,
    mode: String,
    serial_number: Option<String>,
}

impl UsbIdentity {
    fn matches_usb3(&self, candidate: &Self, tag: &[u8; 8]) -> bool {
        self.vendor_id == candidate.vendor_id
            && self.product_id == candidate.product_id
            && self.mode == candidate.mode
            && candidate.serial_number.as_deref().map(str::as_bytes) == Some(tag.as_slice())
    }
}

fn is_super_speed(speed: Option<nusb::Speed>) -> Option<bool> {
    speed.map(|speed| matches!(speed, nusb::Speed::Super | nusb::Speed::SuperPlus))
}

#[cfg(not(target_os = "windows"))]
fn candidate_speed(info: &nusb::DeviceInfo) -> Option<bool> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        is_super_speed(info.speed())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = info;
        None
    }
}

#[cfg(not(target_os = "windows"))]
fn connection_instance(info: &nusb::DeviceInfo) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        // Bus/address numbers can be reused. The sysfs object distinguishes a
        // replacement device even when it receives the same address and port.
        let metadata = std::fs::metadata(info.sysfs_path()).ok()?;
        Some(format!(
            "{:?}:{}:{}:{}:{}",
            info.id(),
            info.device_address(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec()
        ))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Some(format!("{:?}:{}", info.id(), info.device_address()))
    }
}

#[cfg(not(target_os = "windows"))]
fn identity(info: &nusb::DeviceInfo) -> String {
    #[cfg(target_os = "macos")]
    {
        info.location_id().to_string()
    }
    #[cfg(target_os = "linux")]
    {
        linux_identity(info.busnum(), info.port_chain(), info.device_address())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        format!("{}:{}", info.bus_id(), info.device_address())
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_identity(bus: u8, ports: &[u8], address: u8) -> String {
    if ports.is_empty() {
        return format!("usb:{bus}:address-{address}");
    }
    format!(
        "usb:{bus}:{}",
        ports
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(".")
    )
}

#[cfg(not(target_os = "windows"))]
async fn candidates() -> Result<Vec<Candidate>> {
    let infos = nusb::list_devices()
        .await
        .map_err(|error| NativeError::new("transport", format!("Enumerate USB: {error}")))?;
    let mut devices = Vec::new();
    for info in infos.filter(|info| info.vendor_id() == 0x2207 && info.product_id() >> 8 != 0) {
        let id = identity(&info);
        let mode = if info.usb_version() & 1 == 0 {
            "Maskrom"
        } else {
            "Loader"
        }
        .to_string();
        let connection_instance = connection_instance(&info);
        devices.push(Candidate {
            usb_identity: UsbIdentity {
                vendor_id: info.vendor_id(),
                product_id: info.product_id(),
                mode: mode.clone(),
                serial_number: info.serial_number().map(str::to_owned),
            },
            usb3_ready: candidate_speed(&info),
            incarnation: connection_instance
                .clone()
                .unwrap_or_else(|| format!("{:?}:{}", info.id(), info.device_address())),
            connection_instance,
            descriptor: DeviceDescriptor {
                label: format!("{id} : {}", mode.to_ascii_uppercase()),
                id,
                mode,
            },
            info,
        });
    }
    Ok(devices)
}

#[cfg(target_os = "windows")]
async fn candidates() -> Result<Vec<Candidate>> {
    let usb_infos: Vec<_> = nusb::list_devices()
        .await
        .map(|devices| devices.collect())
        .unwrap_or_default();
    let infos = rkdevtool_rockusb::windows::devices_with_modes()
        .await
        .map_err(|error| {
            NativeError::new(
                "transport",
                format!("Enumerate official Rockusb driver: {error}"),
            )
        })?;
    Ok(infos
        .into_iter()
        .map(|info| {
            // Keep full topology in the public opaque ID so Maskrom and Loader remain
            // the same board even though Windows changes their interface paths.
            let usb = usb_infos.iter().find(|usb| {
                usb.instance_id()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&info.instance_id)
            });
            let physical = usb
                .filter(|usb| !usb.bus_id().is_empty() && !usb.port_chain().is_empty())
                .map(|usb| {
                    format!(
                        "windows:{}:{}",
                        usb.bus_id(),
                        usb.port_chain()
                            .iter()
                            .map(u8::to_string)
                            .collect::<Vec<_>>()
                            .join(".")
                    )
                });
            let id = physical.unwrap_or_else(|| info.interface_path.clone());
            let mode = info.mode.as_str().to_string();
            let label = format!(
                "{} : {}",
                info.short_location.as_deref().unwrap_or("Rockchip"),
                mode.to_ascii_uppercase()
            );
            Candidate {
                usb_identity: UsbIdentity {
                    vendor_id: 0x2207,
                    product_id: info.product_id,
                    mode: mode.clone(),
                    serial_number: usb.and_then(|usb| usb.serial_number().map(str::to_owned)),
                },
                usb3_ready: usb.and_then(|usb| is_super_speed(usb.speed())),
                descriptor: DeviceDescriptor { id, mode, label },
                incarnation: usb
                    .map(|usb| format!("{:?}:{}", usb.id(), usb.device_address()))
                    .unwrap_or_else(|| info.interface_path.clone()),
                connection_instance: usb
                    .map(|usb| format!("{:?}:{}", usb.id(), usb.device_address())),
                interface_path: info.interface_path,
            }
        })
        .collect())
}

pub async fn list_devices() -> Result<Vec<DeviceDescriptor>> {
    let mut devices = candidates()
        .await?
        .into_iter()
        .map(|candidate| candidate.descriptor)
        .collect::<Vec<_>>();
    devices.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(devices)
}

async fn find_candidate(id: &str) -> Result<Candidate> {
    let mut matches = candidates()
        .await?
        .into_iter()
        .filter(|candidate| candidate.descriptor.id == id);
    let found = matches.next().ok_or_else(|| {
        NativeError::new(
            "device_disconnected",
            format!("Device {id} is not connected"),
        )
    })?;
    if matches.next().is_some() {
        return Err(NativeError::new(
            "ambiguous_device",
            "USB identity is not unique; reconnect or explicitly select the target",
        ));
    }
    Ok(found)
}

async fn open_candidate(candidate: Candidate) -> Result<UsbDevice> {
    #[cfg(not(target_os = "windows"))]
    {
        UsbDevice::from_usb_device_info(candidate.info)
            .await
            .map_err(|error| NativeError::new("transport", format!("Open RockUSB device: {error}")))
    }
    #[cfg(target_os = "windows")]
    {
        UsbDevice::from_interface_path(&candidate.interface_path).map_err(|error| {
            NativeError::new(
                "transport",
                format!("Open installed Rockusb driver: {error}"),
            )
        })
    }
}

pub struct NativeDevice {
    id: String,
    usb_identity: UsbIdentity,
    usb3_ready: Option<bool>,
    incarnation: String,
    connection_instance: Option<String>,
    device: Option<UsbDevice>,
    // A USB3 transition can change hub topology. Keep every acquired identity
    // locked until the session ends, including the original public device ID.
    locks: Vec<(String, DeviceLock)>,
}

impl NativeDevice {
    pub async fn open(id: &str) -> Result<Self> {
        if id.is_empty() {
            return Err(NativeError::invalid("A device ID is required"));
        }
        let lock = DeviceLock::acquire(&std::env::temp_dir().join("rkdevtool-device-locks"), id)?;
        let candidate = find_candidate(id).await?;
        let incarnation = candidate.incarnation.clone();
        let connection_instance = candidate.connection_instance.clone();
        let usb_identity = candidate.usb_identity.clone();
        let usb3_ready = candidate.usb3_ready;
        let device = open_candidate(candidate).await?;
        Ok(Self {
            id: id.to_string(),
            usb_identity,
            usb3_ready,
            incarnation,
            connection_instance,
            device: Some(device),
            locks: vec![(id.to_string(), lock)],
        })
    }
    fn device(&mut self) -> rkdevtool_core::Result<&mut UsbDevice> {
        self.device
            .as_mut()
            .ok_or_else(|| Error::transport("Device interface is reconnecting"))
    }
}

fn transport(error: impl std::fmt::Display) -> Error {
    Error::transport(error.to_string())
}

fn acquire_transition_lock(
    root: &Path,
    locked_ids: &[String],
    id: &str,
) -> Result<Option<DeviceLock>> {
    if locked_ids.iter().any(|locked| locked == id) {
        Ok(None)
    } else {
        DeviceLock::acquire(root, id).map(Some)
    }
}

fn is_new_maskrom(
    id: &str,
    previous_incarnation: &str,
    observed_disconnect: bool,
    descriptor: &DeviceDescriptor,
    incarnation: &str,
) -> bool {
    descriptor.id == id
        && descriptor.mode.eq_ignore_ascii_case("maskrom")
        && (observed_disconnect || incarnation != previous_incarnation)
}

async fn wait_for_loader<T, Probe, Attempt>(mut probe: Probe) -> rkdevtool_core::Result<T>
where
    Probe: FnMut() -> Attempt,
    Attempt: std::future::Future<Output = rkdevtool_core::Result<T>>,
{
    let mut last_error = String::from("Loader is starting");
    let transition = async {
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            match probe().await {
                Ok(connection) => return connection,
                Err(error) => last_error = error.to_string(),
            }
        }
    };
    // Enumeration, opening and the readiness probe all share one budget. In
    // particular, a stalled bulk probe must not bypass the reconnect deadline.
    match tokio::time::timeout(Duration::from_secs(30), transition).await {
        Ok(connection) => Ok(connection),
        Err(_) => Err(Error::transport(format!(
            "Loader for the selected physical device did not become ready within 30 seconds: {last_error}"
        ))),
    }
}

#[cfg(any(not(target_os = "windows"), test))]
async fn send_usb3_request<Attempt>(request: Attempt) -> rkdevtool_core::Result<()>
where
    Attempt: std::future::Future<Output = rkdevtool_core::Result<()>>,
{
    tokio::time::timeout(Duration::from_secs(30), request)
        .await
        .map_err(|_| Error::transport("USB3 request did not complete within 30 seconds"))?
}

struct Usb3Observation<T> {
    incarnation: String,
    usb3_ready: Option<bool>,
    candidate: T,
}

async fn wait_for_usb3<T, Connection, Probe, Attempt, Connect, Open>(
    mut probe: Probe,
    mut connect: Connect,
) -> rkdevtool_core::Result<Connection>
where
    Probe: FnMut() -> Attempt,
    Attempt: std::future::Future<Output = rkdevtool_core::Result<Option<Usb3Observation<T>>>>,
    Connect: FnMut(T) -> Open,
    Open: std::future::Future<Output = rkdevtool_core::Result<Connection>>,
{
    let mut last_error = String::from("waiting for the selected USB3 marker");
    let transition = async {
        let mut previous = None;
        let mut stable = 0;
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            match probe().await {
                Ok(Some(observation)) => {
                    if previous.as_deref() == Some(observation.incarnation.as_str()) {
                        stable += 1;
                    } else {
                        previous = Some(observation.incarnation);
                        stable = 1;
                    }
                    if stable < 8 {
                        continue;
                    }
                    if observation.usb3_ready != Some(true) {
                        return Err(Error::transport(
                            "The selected USB3 device reconnected, but SuperSpeed could not be confirmed",
                        ));
                    }
                    match connect(observation.candidate).await {
                        Ok(connection) => return Ok(connection),
                        Err(error) => last_error = error.to_string(),
                    }
                    previous = None;
                    stable = 0;
                }
                observation => {
                    previous = None;
                    stable = 0;
                    if let Err(error) = observation {
                        last_error = error.to_string();
                    }
                }
            }
        }
    };
    match tokio::time::timeout(Duration::from_secs(30), transition).await {
        Ok(result) => result,
        Err(_) => Err(Error::transport(format!(
            "The selected device did not reconnect at SuperSpeed within 30 seconds: {last_error}"
        ))),
    }
}

#[async_trait::async_trait]
impl DeviceIo for NativeDevice {
    async fn is_maskrom(&mut self) -> rkdevtool_core::Result<bool> {
        Ok(self.usb_identity.mode.eq_ignore_ascii_case("maskrom"))
    }
    fn usb3_ready(&self) -> Option<bool> {
        self.device.as_ref().and(self.usb3_ready)
    }
    fn connection_instance(&self) -> Option<String> {
        self.device.as_ref().and(self.connection_instance.clone())
    }
    async fn test_unit_ready(&mut self) -> rkdevtool_core::Result<()> {
        self.device()?.test_unit_ready().await.map_err(transport)
    }
    async fn chip_info(&mut self) -> rkdevtool_core::Result<ChipInfo> {
        self.device()?.chip_info().await.map_err(transport)
    }
    async fn flash_id(&mut self) -> rkdevtool_core::Result<FlashId> {
        self.device()?.flash_id().await.map_err(transport)
    }
    async fn flash_info(&mut self) -> rkdevtool_core::Result<FlashInfo> {
        self.device()?.flash_info().await.map_err(transport)
    }
    async fn capability(&mut self) -> rkdevtool_core::Result<Capability> {
        self.device()?.capability().await.map_err(transport)
    }
    async fn read_secure_mode(&mut self) -> rkdevtool_core::Result<bool> {
        self.device()?.secure_mode().await.map_err(transport)
    }
    async fn read_com_log(&mut self, data: &mut [u8]) -> rkdevtool_core::Result<()> {
        let data: &mut [u8; 65536] = data
            .try_into()
            .map_err(|_| Error::invalid("Serial log reads require exactly 65536 bytes"))?;
        self.device()?.read_com_log(data).await.map_err(transport)
    }
    async fn switch_usb3(&mut self, tag: [u8; 8]) -> rkdevtool_core::Result<bool> {
        let target = self.usb_identity.clone();
        let result = {
            let device = self.device()?;
            #[cfg(not(target_os = "windows"))]
            let result =
                send_usb3_request(async { device.switch_usb3(tag).await.map_err(transport) }).await;
            // The official Windows driver performs synchronous file I/O. Tokio
            // cannot preempt those kernel calls; keep their existing boundary.
            #[cfg(target_os = "windows")]
            let result = device.switch_usb3(tag).await.map_err(transport);
            result
        };
        // Even a failed or timed-out reply can follow an applied switch. Never
        // reuse the old interface after an attempted USB identity transition.
        self.device = None;
        self.connection_instance = None;
        self.usb3_ready = None;
        result?;
        let locked_ids = self
            .locks
            .iter()
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        let (candidate_id, identity, device, incarnation, instance, lock) = wait_for_usb3(
            || async {
                let mut matches = candidates()
                    .await
                    .map_err(transport)?
                    .into_iter()
                    .filter(|candidate| target.matches_usb3(&candidate.usb_identity, &tag));
                let Some(candidate) = matches.next() else {
                    return Ok(None);
                };
                if matches.next().is_some() {
                    return Err(Error::transport(
                        "More than one USB device has the selected USB3 marker",
                    ));
                }
                Ok(Some(Usb3Observation {
                    incarnation: candidate.incarnation.clone(),
                    usb3_ready: candidate.usb3_ready,
                    candidate,
                }))
            },
            |candidate: Candidate| {
                let lock = acquire_transition_lock(
                    &std::env::temp_dir().join("rkdevtool-device-locks"),
                    &locked_ids,
                    &candidate.descriptor.id,
                );
                async move {
                    let id = candidate.descriptor.id.clone();
                    let lock = lock.map_err(transport)?;
                    let identity = candidate.usb_identity.clone();
                    let incarnation = candidate.incarnation.clone();
                    let instance = candidate.connection_instance.clone();
                    let device = open_candidate(candidate).await.map_err(transport)?;
                    Ok((id, identity, device, incarnation, instance, lock))
                }
            },
        )
        .await?;
        if let Some(lock) = lock {
            self.locks.push((candidate_id.clone(), lock));
        }
        self.id = candidate_id;
        self.usb_identity = identity;
        self.incarnation = incarnation;
        self.connection_instance = instance;
        self.usb3_ready = Some(true);
        self.device = Some(device);
        Ok(true)
    }
    async fn storage(&mut self) -> rkdevtool_core::Result<StorageIndex> {
        self.device()?.storage().await.map_err(transport)
    }
    async fn switch_storage(&mut self, storage: StorageIndex) -> rkdevtool_core::Result<()> {
        self.device()?
            .switch_storage(storage)
            .await
            .map_err(transport)
    }
    async fn read_lba(&mut self, start: u32, data: &mut [u8]) -> rkdevtool_core::Result<u32> {
        self.device()?
            .read_lba(start, data)
            .await
            .map_err(transport)
    }
    async fn write_lba(&mut self, start: u32, data: &[u8]) -> rkdevtool_core::Result<u32> {
        self.device()?
            .write_lba(start, data)
            .await
            .map_err(transport)
    }
    async fn erase_lba(&mut self, start: u32, count: u16) -> rkdevtool_core::Result<()> {
        self.device()?
            .erase_lba(start, count)
            .await
            .map_err(transport)
    }
    async fn erase_force(&mut self, start: u32, count: u16) -> rkdevtool_core::Result<()> {
        self.device()?
            .erase_force(start, count)
            .await
            .map_err(transport)
    }
    async fn write_maskrom_area(&mut self, area: u16, data: &[u8]) -> rkdevtool_core::Result<()> {
        self.device()?
            .write_maskrom_area(area, data)
            .await
            .map_err(transport)
    }
    async fn erase_block(
        &mut self,
        chip: u8,
        start: u32,
        count: u16,
        force: bool,
    ) -> rkdevtool_core::Result<()> {
        self.device()?
            .erase_block(chip, start, count, force)
            .await
            .map_err(transport)
    }
    async fn read_sector(
        &mut self,
        chip: u8,
        start: u32,
        data: &mut [u8],
    ) -> rkdevtool_core::Result<u32> {
        self.device()?
            .read_sector(chip, start, data)
            .await
            .map_err(transport)
    }
    async fn write_sector(
        &mut self,
        chip: u8,
        start: u32,
        data: &[u8],
    ) -> rkdevtool_core::Result<u32> {
        self.device()?
            .write_sector(chip, start, data)
            .await
            .map_err(transport)
    }
    async fn reset_device(&mut self, opcode: ResetOpcode) -> rkdevtool_core::Result<()> {
        self.connection_instance = None;
        self.device()?.reset_device(opcode).await.map_err(transport)
    }
    async fn reconnect(&mut self) -> rkdevtool_core::Result<()> {
        self.device = None;
        self.connection_instance = None;
        let id = &self.id;
        let (device, incarnation, connection_instance, usb_identity, usb3_ready) =
            wait_for_loader(|| async {
                let candidate = find_candidate(id).await.map_err(transport)?;
                let incarnation = candidate.incarnation.clone();
                let connection_instance = candidate.connection_instance.clone();
                let usb_identity = candidate.usb_identity.clone();
                let usb3_ready = candidate.usb3_ready;
                let mut device = open_candidate(candidate).await.map_err(transport)?;
                device.flash_info().await.map_err(transport)?;
                Ok((
                    device,
                    incarnation,
                    connection_instance,
                    usb_identity,
                    usb3_ready,
                ))
            })
            .await?;
        self.device = Some(device);
        self.incarnation = incarnation;
        self.connection_instance = connection_instance;
        self.usb_identity = usb_identity;
        self.usb3_ready = usb3_ready;
        Ok(())
    }
    async fn reconnect_maskrom(&mut self) -> rkdevtool_core::Result<()> {
        self.device = None;
        self.connection_instance = None;
        let previous = self.incarnation.clone();
        let mut disconnected = false;
        let mut last_error = String::from("waiting for USB re-enumeration");
        let transition = async {
            loop {
                match find_candidate(&self.id).await {
                    Ok(candidate) => {
                        if is_new_maskrom(
                            &self.id,
                            &previous,
                            disconnected,
                            &candidate.descriptor,
                            &candidate.incarnation,
                        ) {
                            let incarnation = candidate.incarnation.clone();
                            let connection_instance = candidate.connection_instance.clone();
                            let usb_identity = candidate.usb_identity.clone();
                            let usb3_ready = candidate.usb3_ready;
                            match open_candidate(candidate).await {
                                Ok(device) => {
                                    self.incarnation = incarnation;
                                    self.connection_instance = connection_instance;
                                    self.usb_identity = usb_identity;
                                    self.usb3_ready = usb3_ready;
                                    self.device = Some(device);
                                    return Ok(());
                                }
                                Err(error) => last_error = error.to_string(),
                            }
                        }
                    }
                    Err(error) => {
                        if error.code == "device_disconnected" {
                            disconnected = true;
                        }
                        last_error = error.to_string();
                    }
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        };
        match tokio::time::timeout(Duration::from_secs(30), transition).await {
            Ok(result) => result,
            Err(_) => Err(Error::transport(format!(
                "The selected physical device did not re-enumerate in Maskrom within 30 seconds: {last_error}"
            ))),
        }
    }
    async fn sleep(&mut self, duration: Duration) -> rkdevtool_core::Result<()> {
        tokio::time::sleep(duration).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[derive(Debug)]
    struct ProbeConnection(Arc<AtomicUsize>);
    impl Drop for ProbeConnection {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn usb3_transition_matches_marker_and_all_original_usb_identity_fields() {
        let target = UsbIdentity {
            vendor_id: 0x2207,
            product_id: 0x350a,
            mode: "Loader".into(),
            serial_number: Some("previous".into()),
        };
        let mut candidate = target.clone();
        candidate.serial_number = Some("RK123456".into());
        assert!(target.matches_usb3(&candidate, b"RK123456"));
        for wrong in [
            UsbIdentity {
                vendor_id: 0x1234,
                ..candidate.clone()
            },
            UsbIdentity {
                product_id: 0x350b,
                ..candidate.clone()
            },
            UsbIdentity {
                mode: "Maskrom".into(),
                ..candidate.clone()
            },
            UsbIdentity {
                serial_number: Some("RK654321".into()),
                ..candidate.clone()
            },
            UsbIdentity {
                serial_number: None,
                ..candidate.clone()
            },
        ] {
            assert!(!target.matches_usb3(&wrong, b"RK123456"));
        }
        assert_eq!(is_super_speed(Some(nusb::Speed::Super)), Some(true));
        assert_eq!(is_super_speed(Some(nusb::Speed::SuperPlus)), Some(true));
        assert_eq!(is_super_speed(Some(nusb::Speed::High)), Some(false));
        assert_eq!(is_super_speed(None), None);
    }

    #[test]
    fn usb3_transition_preserves_the_old_lock_and_claims_the_new_topology() {
        let root = tempfile::tempdir().unwrap();
        let original = DeviceLock::acquire(root.path(), "usb2-port").unwrap();
        let locked_ids = ["usb2-port".into()];
        assert!(
            acquire_transition_lock(root.path(), &locked_ids, "usb2-port")
                .unwrap()
                .is_none()
        );
        let transitioned = acquire_transition_lock(root.path(), &locked_ids, "usb3-port").unwrap();
        assert!(transitioned.is_some());
        for id in ["usb2-port", "usb3-port"] {
            assert_eq!(
                DeviceLock::acquire(root.path(), id).err().unwrap().code,
                "device_busy"
            );
        }
        drop(transitioned);
        assert!(DeviceLock::acquire(root.path(), "usb3-port").is_ok());
        assert_eq!(
            DeviceLock::acquire(root.path(), "usb2-port")
                .err()
                .unwrap()
                .code,
            "device_busy"
        );
        drop(original);
    }

    #[tokio::test(start_paused = true)]
    async fn usb3_wait_requires_eight_consecutive_matches_for_one_incarnation() {
        let observations = Arc::new(AtomicUsize::new(0));
        let started = tokio::time::Instant::now();
        let result = wait_for_usb3(
            || {
                let index = observations.fetch_add(1, Ordering::SeqCst);
                async move {
                    if index == 7 {
                        return Ok(None);
                    }
                    Ok(Some(Usb3Observation {
                        incarnation: if index < 4 { "old" } else { "new" }.into(),
                        usb3_ready: Some(true),
                        candidate: index,
                    }))
                }
            },
            |candidate| async move { Ok(candidate) },
        )
        .await
        .unwrap();
        assert_eq!(result, 15);
        assert_eq!(observations.load(Ordering::SeqCst), 16);
        assert_eq!(started.elapsed(), Duration::from_secs(4));
    }

    #[tokio::test(start_paused = true)]
    async fn usb3_wait_rejects_unknown_or_usb2_link_speed_without_opening() {
        for speed in [None, Some(false)] {
            let error = wait_for_usb3(
                || async {
                    Ok(Some(Usb3Observation {
                        incarnation: "new".into(),
                        usb3_ready: speed,
                        candidate: (),
                    }))
                },
                |()| async {
                    panic!("a non-SuperSpeed connection must not be claimed");
                    #[allow(unreachable_code)]
                    Ok(())
                },
            )
            .await
            .unwrap_err();
            assert!(error.message.contains("SuperSpeed could not be confirmed"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn usb3_wait_deadline_covers_a_stalled_open_and_drops_its_partial_connection() {
        let dropped = Arc::new(AtomicUsize::new(0));
        let started = tokio::time::Instant::now();
        let result = wait_for_usb3(
            || async {
                Ok(Some(Usb3Observation {
                    incarnation: "new".into(),
                    usb3_ready: Some(true),
                    candidate: (),
                }))
            },
            |()| {
                let dropped = dropped.clone();
                async move {
                    let connection = ProbeConnection(dropped);
                    std::future::pending::<()>().await;
                    Ok(connection)
                }
            },
        )
        .await;
        assert!(result.unwrap_err().message.contains("within 30 seconds"));
        assert_eq!(started.elapsed(), Duration::from_secs(30));
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn usb3_request_has_its_own_deadline_before_reenumeration_starts() {
        let dropped = Arc::new(AtomicUsize::new(0));
        let started = tokio::time::Instant::now();
        let request = {
            let dropped = dropped.clone();
            async move {
                let _pending = ProbeConnection(dropped);
                std::future::pending::<rkdevtool_core::Result<()>>().await
            }
        };
        let error = send_usb3_request(request).await.unwrap_err();
        assert!(error
            .message
            .contains("USB3 request did not complete within 30 seconds"));
        assert_eq!(started.elapsed(), Duration::from_secs(30));
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        assert!(
            send_usb3_request(async { Err(Error::transport("command rejected")) })
                .await
                .is_err()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn loader_wait_enforces_the_whole_deadline_and_drops_a_stalled_connection() {
        let dropped = Arc::new(AtomicUsize::new(0));
        let started = tokio::time::Instant::now();
        let wait = wait_for_loader(|| {
            let dropped = dropped.clone();
            async move {
                let connection = ProbeConnection(dropped);
                std::future::pending::<()>().await;
                Ok(connection)
            }
        });
        // The outer deadline also makes this regression test terminate if a
        // stalled USB probe accidentally escapes the production deadline again.
        let result = tokio::time::timeout(Duration::from_secs(31), wait).await;
        assert!(
            result.is_ok(),
            "a stalled probe exceeded the reconnect budget"
        );
        let error = result.unwrap().unwrap_err();
        assert!(error.message.contains("within 30 seconds"));
        assert_eq!(started.elapsed(), Duration::from_secs(30));
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn loader_wait_retries_failed_probes_and_returns_only_the_ready_connection() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let ready = wait_for_loader(|| {
            let attempts = attempts.clone();
            let dropped = dropped.clone();
            async move {
                let connection = ProbeConnection(dropped);
                if attempts.fetch_add(1, Ordering::SeqCst) < 2 {
                    Err(Error::transport("Loader has not taken over USB yet"))
                } else {
                    Ok(connection)
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        assert_eq!(dropped.load(Ordering::SeqCst), 2);
        drop(ready);
        assert_eq!(dropped.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn linux_device_identity_preserves_all_hub_ports() {
        assert_ne!(linux_identity(1, &[2, 3], 6), linux_identity(1, &[2, 4], 7));
        assert_eq!(
            linux_identity(1, &[2, 3], 6),
            linux_identity(1, &[2, 3], 99)
        );
        assert_eq!(linux_identity(1, &[], 7), "usb:1:address-7");
    }

    #[test]
    fn maskrom_transition_requires_the_same_port_and_a_new_usb_incarnation() {
        let descriptor = |id: &str, mode: &str| DeviceDescriptor {
            id: id.into(),
            mode: mode.into(),
            label: String::new(),
        };
        let maskrom = descriptor("port-a", "Maskrom");
        assert!(
            !is_new_maskrom("port-a", "old", false, &maskrom, "old"),
            "an old usbplug can retain a Maskrom descriptor"
        );
        assert!(is_new_maskrom("port-a", "old", false, &maskrom, "new"));
        assert!(is_new_maskrom("port-a", "old", true, &maskrom, "old"), "an observed physical disconnect proves a new generation even if a Windows path is reused");
        assert!(!is_new_maskrom(
            "port-a",
            "old",
            true,
            &descriptor("port-b", "Maskrom"),
            "new"
        ));
        assert!(!is_new_maskrom(
            "port-a",
            "old",
            true,
            &descriptor("port-a", "Loader"),
            "new"
        ));
    }
}
