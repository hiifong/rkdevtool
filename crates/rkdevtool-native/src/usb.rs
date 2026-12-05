//! Native RockUSB transports and physical device identity.

use crate::locks::DeviceLock;
use crate::{DeviceDescriptor, NativeError, Result};
use rkdevtool_core::{
    Capability, ChipInfo, DeviceIo, Error, FlashId, FlashInfo, ResetOpcode, StorageIndex,
};
use std::time::Duration;

#[cfg(not(target_os = "windows"))]
type UsbDevice = rockusb::nusb::Device;
#[cfg(target_os = "windows")]
type UsbDevice = rockusb::windows::Device;

struct Candidate {
    descriptor: DeviceDescriptor,
    incarnation: String,
    connection_instance: Option<String>,
    #[cfg(not(target_os = "windows"))]
    info: nusb::DeviceInfo,
    #[cfg(target_os = "windows")]
    interface_path: String,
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
    let infos = rockusb::windows::devices_with_modes()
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
    incarnation: String,
    connection_instance: Option<String>,
    device: Option<UsbDevice>,
    _lock: DeviceLock,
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
        let device = open_candidate(candidate).await?;
        Ok(Self {
            id: id.to_string(),
            incarnation,
            connection_instance,
            device: Some(device),
            _lock: lock,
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

#[async_trait::async_trait]
impl DeviceIo for NativeDevice {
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
        let (device, incarnation, connection_instance) = wait_for_loader(|| async {
            let candidate = find_candidate(id).await.map_err(transport)?;
            let incarnation = candidate.incarnation.clone();
            let connection_instance = candidate.connection_instance.clone();
            let mut device = open_candidate(candidate).await.map_err(transport)?;
            device.flash_info().await.map_err(transport)?;
            Ok((device, incarnation, connection_instance))
        })
        .await?;
        self.device = Some(device);
        self.incarnation = incarnation;
        self.connection_instance = connection_instance;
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
                            match open_candidate(candidate).await {
                                Ok(device) => {
                                    self.incarnation = incarnation;
                                    self.connection_instance = connection_instance;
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
