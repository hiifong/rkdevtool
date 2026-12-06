use std::time::Duration;

use rusb::{Context, Device, Direction, TransferType, UsbContext};

use crate::{AdbDevice, AdbError, Result};

struct Candidate {
    device: Device<Context>,
    info: AdbDevice,
}

pub(crate) fn list_devices() -> Result<Vec<AdbDevice>> {
    Ok(candidates()?
        .into_iter()
        .map(|candidate| candidate.info)
        .collect())
}

pub(crate) fn select_device(device_id: &str) -> Result<Device<Context>> {
    let mut matches = candidates()?
        .into_iter()
        .filter(|candidate| candidate.info.id == device_id);
    let selected = matches.next().ok_or_else(|| {
        AdbError::new(
            "device_not_found",
            "The selected ADB USB device is no longer present; refresh devices and select it again",
        )
    })?;
    if matches.next().is_some() {
        return Err(AdbError::new(
            "ambiguous_device",
            "ADB USB identity matched more than one device",
        ));
    }
    Ok(selected.device)
}

/// The upstream transport selects the first matching endpoint across all configurations.
/// Refuse layouts for which that choice could claim an inactive or mismatched interface.
pub(crate) fn validate_client_interface(device: &Device<Context>) -> Result<()> {
    let handle = device.open().map_err(usb_error)?;
    let active = handle.active_configuration().map_err(usb_error)?;
    let descriptor = device.device_descriptor().map_err(usb_error)?;
    for index in 0..descriptor.num_configurations() {
        let config = device.config_descriptor(index).map_err(usb_error)?;
        for interface in config.interfaces() {
            for descriptor in interface.descriptors() {
                if (
                    descriptor.class_code(),
                    descriptor.sub_class_code(),
                    descriptor.protocol_code(),
                ) != (0xff, 0x42, 1)
                {
                    continue;
                }
                let bulk: Vec<_> = descriptor
                    .endpoint_descriptors()
                    .filter(|endpoint| endpoint.transfer_type() == TransferType::Bulk)
                    .collect();
                if bulk.is_empty() {
                    continue;
                }
                if config.number() != active
                    || descriptor.setting_number() != 0
                    || bulk.len() != 2
                    || !bulk
                        .iter()
                        .any(|endpoint| endpoint.direction() == Direction::In)
                    || !bulk
                        .iter()
                        .any(|endpoint| endpoint.direction() == Direction::Out)
                {
                    return Err(AdbError::new("unsupported", "This USB ADB configuration is not supported by the native sync client; reconnect the device with its default ADB interface"));
                }
                return Ok(());
            }
        }
    }
    Err(AdbError::new(
        "usb",
        "Active USB configuration has no complete ADB interface",
    ))
}

fn candidates() -> Result<Vec<Candidate>> {
    let context = Context::new().map_err(usb_error)?;
    let mut candidates = Vec::new();
    for device in context.devices().map_err(usb_error)?.iter() {
        let Ok(descriptor) = device.device_descriptor() else {
            continue;
        };
        if !has_adb_interface(&device, descriptor.num_configurations()) {
            continue;
        }
        let handle = device.open();
        let (serial, product, state) = match handle {
            Ok(handle) => {
                let language = handle
                    .read_languages(Duration::from_millis(250))
                    .ok()
                    .and_then(|languages| languages.first().copied());
                let serial = language
                    .and_then(|language| {
                        handle
                            .read_serial_number_string(
                                language,
                                &descriptor,
                                Duration::from_millis(250),
                            )
                            .ok()
                    })
                    .unwrap_or_default();
                let product = language
                    .and_then(|language| {
                        handle
                            .read_product_string(language, &descriptor, Duration::from_millis(250))
                            .ok()
                    })
                    .unwrap_or_default();
                (serial, product, "available")
            }
            Err(_) => (String::new(), String::new(), "offline"),
        };
        let ports = device.port_numbers().unwrap_or_default();
        let id = usb_id(
            descriptor.vendor_id(),
            descriptor.product_id(),
            device.bus_number(),
            device.address(),
            &ports,
            &serial,
        );
        let label = if product.is_empty() {
            format!(
                "ADB {:04x}:{:04x} (USB {}:{})",
                descriptor.vendor_id(),
                descriptor.product_id(),
                device.bus_number(),
                device.address()
            )
        } else {
            product
        };
        candidates.push(Candidate {
            info: AdbDevice {
                id,
                serial,
                label,
                state: state.into(),
                transport: "usb".into(),
            },
            device,
        });
    }
    candidates.sort_by(|a, b| a.info.id.cmp(&b.info.id));
    Ok(candidates)
}

fn has_adb_interface(device: &Device<Context>, count: u8) -> bool {
    (0..count)
        .filter_map(|index| device.config_descriptor(index).ok())
        .any(|config| {
            config.interfaces().any(|interface| {
                interface.descriptors().any(|descriptor| {
                    if descriptor.class_code() != 0xff
                        || descriptor.sub_class_code() != 0x42
                        || descriptor.protocol_code() != 0x01
                    {
                        return false;
                    }
                    let mut input = false;
                    let mut output = false;
                    for endpoint in descriptor
                        .endpoint_descriptors()
                        .filter(|endpoint| endpoint.transfer_type() == TransferType::Bulk)
                    {
                        match endpoint.direction() {
                            Direction::In => input = true,
                            Direction::Out => output = true,
                        }
                    }
                    input && output
                })
            })
        })
}

fn usb_id(vendor: u16, product: u16, bus: u8, address: u8, ports: &[u8], serial: &str) -> String {
    let ports = ports
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(".");
    let serial = serial
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("adb-usb:{vendor:04x}:{product:04x}:{bus}:{address}:{ports}:{serial}")
}

fn usb_error(error: rusb::Error) -> AdbError {
    describe_error(error, "ADB USB enumeration or configuration")
}

pub(crate) fn describe_error(error: rusb::Error, stage: &str) -> AdbError {
    let code = match error {
        rusb::Error::Access => "access_denied",
        rusb::Error::Busy => "device_busy",
        rusb::Error::NoDevice => "device_not_found",
        rusb::Error::Timeout => "timeout",
        _ => "usb",
    };
    let detail = match error {
        rusb::Error::Access => " The interface may be owned by another ADB server/application, or USB access may be denied. On macOS, exclusive interface access is also reported as Access denied. Select the matching existing-server device when available.",
        rusb::Error::Busy => " Another process owns this interface; select the matching existing-server device or close the other USB tool.",
        _ => "",
    };
    AdbError::new(code, format!("{stage} failed: {error}.{detail}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_identity_binds_bus_address_ports_and_serial_not_just_vid_pid() {
        let first = usb_id(0x2207, 0x0011, 1, 4, &[2, 3], "one");
        for other in [
            usb_id(0x2207, 0x0011, 1, 5, &[2, 3], "one"),
            usb_id(0x2207, 0x0011, 2, 4, &[2, 3], "one"),
            usb_id(0x2207, 0x0011, 1, 4, &[2, 4], "one"),
            usb_id(0x2207, 0x0011, 1, 4, &[2, 3], "two"),
        ] {
            assert_ne!(first, other);
        }
    }
}
