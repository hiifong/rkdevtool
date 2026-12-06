//! Coordinates discovery and strict selection across direct USB and an existing ADB server.
use std::collections::{HashMap, HashSet};

use rusb::{Context, Device};

use crate::{
    server::{self, ServerEntry},
    streams::emit,
    types::WorkerMessage,
    usb, AdbDevice, AdbError, AdbEvent, Result,
};

pub(crate) enum Target {
    Usb(Device<Context>),
    Server(ServerEntry),
}

pub(crate) fn list() -> Result<Vec<AdbDevice>> {
    let server = server::probe_existing();
    let direct = usb::list_devices();
    match (direct, server) {
        (Ok(direct), Ok(server)) => Ok(merge(direct, server.unwrap_or_default())),
        (Ok(direct), Err(error)) => {
            warning(format!(
                "Could not inspect the existing ADB server: {error}"
            ))?;
            Ok(direct)
        }
        (Err(error), Ok(Some(server))) if !server.is_empty() => {
            warning(format!("Direct USB enumeration is unavailable; using devices from the existing ADB server: {error}"))?;
            Ok(server.iter().map(ServerEntry::device).collect())
        }
        (Err(error), _) => Err(error),
    }
}

pub(crate) fn select(id: &str) -> Result<Target> {
    if id.starts_with("adb-server:") {
        return Ok(Target::Server(server::select(id)?));
    }
    // A previous USB identity may map to a server transport only while the exact
    // original board remains present and its serial is unique in both sources.
    let direct = usb::list_devices()?;
    let selected = direct
        .iter()
        .find(|device| device.id == id)
        .ok_or_else(|| {
            AdbError::new(
                "device_not_found",
                "The selected USB board is no longer present; refresh devices and select it again",
            )
        })?;
    match server::probe_existing() {
        Ok(Some(entries)) => {
            if let Some(entry) = matching_server(selected, &direct, &entries) {
                return Ok(Target::Server(server::select(&entry.id())?));
            }
        }
        Ok(None) => {}
        Err(error) => warning(format!(
            "Existing ADB server could not be inspected; retaining the exact USB target: {error}"
        ))?,
    }
    Ok(Target::Usb(usb::select_device(id)?))
}

fn merge(direct: Vec<AdbDevice>, server: Vec<ServerEntry>) -> Vec<AdbDevice> {
    let direct_counts = counts(direct.iter().map(|device| device.serial.as_str()));
    let server_counts = counts(server.iter().map(|entry| entry.serial.as_str()));
    let mut used = HashSet::new();
    let mut devices = Vec::new();
    for device in direct {
        if !device.serial.is_empty()
            && direct_counts.get(&device.serial) == Some(&1)
            && server_counts.get(&device.serial) == Some(&1)
        {
            if let Some(entry) = server.iter().find(|entry| entry.serial == device.serial) {
                used.insert(entry.id());
                devices.push(entry.device());
                continue;
            }
        }
        devices.push(device);
    }
    devices.extend(
        server
            .into_iter()
            .filter(|entry| !used.contains(&entry.id()))
            .map(|entry| entry.device()),
    );
    devices.sort_by(|left, right| left.id.cmp(&right.id));
    devices
}

fn matching_server<'a>(
    selected: &AdbDevice,
    direct: &[AdbDevice],
    server: &'a [ServerEntry],
) -> Option<&'a ServerEntry> {
    if selected.serial.is_empty()
        || direct
            .iter()
            .filter(|device| device.serial == selected.serial)
            .count()
            != 1
    {
        return None;
    }
    let mut matches = server
        .iter()
        .filter(|entry| entry.serial == selected.serial);
    let first = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(first)
}
fn counts<'a>(serials: impl Iterator<Item = &'a str>) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for serial in serials {
        *counts.entry(serial.to_owned()).or_insert(0) += 1;
    }
    counts
}
fn warning(text: String) -> Result<()> {
    emit(&WorkerMessage::Event {
        event: AdbEvent::text("log", text),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn usb(id: &str, serial: &str) -> AdbDevice {
        AdbDevice {
            id: id.into(),
            serial: serial.into(),
            label: "board".into(),
            state: "available".into(),
            transport: "usb".into(),
        }
    }
    fn server(id: u32, serial: &str) -> ServerEntry {
        ServerEntry {
            serial: serial.into(),
            usb_path: format!("port-{id}"),
            model: "board".into(),
            state: "device".into(),
            transport_id: id,
        }
    }
    #[test]
    fn unique_serials_prefer_server_without_hiding_unknown_or_ambiguous_usb_devices() {
        let direct = vec![
            usb("usb-one", "one"),
            usb("usb-empty", ""),
            usb("usb-two-a", "two"),
            usb("usb-two-b", "two"),
        ];
        let devices = merge(direct.clone(), vec![server(1, "one"), server(2, "two")]);
        assert_eq!(devices.len(), 5);
        assert!(devices
            .iter()
            .any(|device| device.serial == "one" && device.transport == "server"));
        assert!(!devices.iter().any(|device| device.id == "usb-one"));
        assert!(devices.iter().any(|device| device.id == "usb-empty"));
        assert!(devices.iter().any(|device| device.id == "usb-two-a"));
        assert!(matching_server(&direct[2], &direct, &[server(2, "two")]).is_none());
        assert!(matching_server(&direct[1], &direct, &[server(9, "")]).is_none());
    }
    #[test]
    fn duplicated_server_serials_never_trigger_a_usb_fallback_mapping() {
        let direct = vec![usb("usb-one", "one")];
        let servers = vec![server(1, "one"), server(2, "one")];
        assert_eq!(merge(direct.clone(), servers.clone()).len(), 3);
        assert!(matching_server(&direct[0], &direct, &servers).is_none());
        assert!(matching_server(&direct[0], &direct, &[server(1, "one")]).is_some());
    }
}
