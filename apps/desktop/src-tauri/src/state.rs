use rkdevtool_native::{DeviceDescriptor, NativeError, NativeService};
use serde::Serialize;
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Device {
    pub location_id: String,
    pub mode: String,
    pub label: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct DeviceSnapshot {
    pub revision: u64,
    pub devices: Vec<Device>,
    pub selected_device_id: Option<String>,
    pub busy: bool,
}

/// This registry is the desktop's sole writer of target selection and revisions.
/// Enumeration and operation acquisition use the same async mutex, so a stale
/// enumeration cannot commit after a newer selection.
pub struct Registry {
    snapshot: DeviceSnapshot,
    initial_selection: bool,
    operation: Option<u64>,
    next_operation: u64,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            snapshot: DeviceSnapshot {
                revision: 0,
                devices: Vec::new(),
                selected_device_id: None,
                busy: false,
            },
            initial_selection: true,
            operation: None,
            next_operation: 1,
        }
    }
}

impl Registry {
    pub fn snapshot(&self) -> DeviceSnapshot {
        self.snapshot.clone()
    }

    pub fn refresh(&mut self, devices: Vec<DeviceDescriptor>, service_busy: bool) -> bool {
        let previous = self.snapshot.clone();
        self.snapshot.devices = devices
            .into_iter()
            .map(|device| Device {
                location_id: device.id,
                mode: device.mode,
                label: device.label,
            })
            .collect();
        self.snapshot
            .devices
            .sort_by(|a, b| a.location_id.cmp(&b.location_id));
        if self.initial_selection && !self.snapshot.devices.is_empty() {
            if self.snapshot.devices.len() == 1 {
                self.snapshot.selected_device_id =
                    Some(self.snapshot.devices[0].location_id.clone());
            }
            // Never choose a new board after a selection or an ambiguous first scan.
            self.initial_selection = false;
        }
        self.snapshot.busy = self.operation.is_some() || service_busy;
        self.publish_change(previous)
    }

    pub fn select(
        &mut self,
        id: Option<String>,
        service_busy: bool,
    ) -> Result<DeviceSnapshot, NativeError> {
        if self.operation.is_some() || service_busy {
            return Err(NativeError::new(
                "device_busy",
                "Wait for the current operation before changing its target",
            ));
        }
        if let Some(id) = &id {
            if !self
                .snapshot
                .devices
                .iter()
                .any(|device| device.location_id == *id)
            {
                return Err(NativeError::new(
                    "device_disconnected",
                    "The requested device is not connected",
                ));
            }
        }
        self.initial_selection = false;
        let previous = self.snapshot.clone();
        self.snapshot.selected_device_id = id;
        self.snapshot.busy = false;
        self.publish_change(previous);
        Ok(self.snapshot())
    }

    pub fn begin(&mut self, requested: &str, service_busy: bool) -> Result<u64, NativeError> {
        if self.operation.is_some() || service_busy {
            return Err(NativeError::new(
                "device_busy",
                "Another desktop operation is running",
            ));
        }
        if self.snapshot.selected_device_id.as_deref() != Some(requested) {
            return Err(NativeError::new(
                "target_changed",
                "The operation target differs from the selected device; select it again",
            ));
        }
        if !self
            .snapshot
            .devices
            .iter()
            .any(|device| device.location_id == requested)
        {
            return Err(NativeError::new(
                "device_disconnected",
                "The selected device is not connected",
            ));
        }
        let token = self.next_operation;
        self.next_operation += 1;
        self.operation = Some(token);
        self.snapshot.busy = true;
        self.snapshot.revision += 1;
        Ok(token)
    }

    pub fn finish(&mut self, token: u64, service_busy: bool) {
        if self.operation != Some(token) {
            return;
        }
        self.operation = None;
        let busy = service_busy;
        if self.snapshot.busy != busy {
            self.snapshot.busy = busy;
            self.snapshot.revision += 1;
        }
    }

    fn publish_change(&mut self, previous: DeviceSnapshot) -> bool {
        if self.snapshot != previous {
            self.snapshot.revision = previous.revision + 1;
            true
        } else {
            false
        }
    }
}

#[derive(Clone)]
pub struct DesktopState {
    pub service: NativeService,
    pub registry: Arc<Mutex<Registry>>,
}

impl DesktopState {
    pub fn new(service: NativeService) -> Self {
        Self {
            service,
            registry: Arc::new(Mutex::new(Registry::default())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn board(id: &str) -> DeviceDescriptor {
        DeviceDescriptor {
            id: id.into(),
            mode: "Loader".into(),
            label: id.into(),
        }
    }
    #[test]
    fn disconnected_selection_is_preserved_when_another_board_remains() {
        let mut state = Registry::default();
        state.refresh(vec![board("a")], false);
        state.refresh(vec![board("a"), board("b")], false);
        state.refresh(vec![board("b")], false);
        assert_eq!(state.snapshot().selected_device_id.as_deref(), Some("a"));
        assert_eq!(state.begin("b", false).unwrap_err().code, "target_changed");
        assert_eq!(
            state.begin("a", false).unwrap_err().code,
            "device_disconnected"
        );
    }
    #[test]
    fn ambiguous_first_scan_requires_explicit_selection() {
        let mut state = Registry::default();
        state.refresh(vec![board("a"), board("b")], false);
        state.refresh(vec![board("a")], false);
        assert_eq!(state.snapshot().selected_device_id, None);
        assert!(state.select(Some("a".into()), false).is_ok());
    }
    #[test]
    fn operation_acquisition_blocks_selection_and_other_operations() {
        let mut state = Registry::default();
        state.refresh(vec![board("a")], false);
        let token = state.begin("a", false).unwrap();
        assert_eq!(state.select(None, false).unwrap_err().code, "device_busy");
        assert_eq!(state.begin("a", false).unwrap_err().code, "device_busy");
        state.refresh(vec![board("a"), board("b")], false);
        assert!(state.snapshot().busy);
        state.finish(token, false);
        assert!(state.select(Some("b".into()), false).is_ok());
    }
    #[test]
    fn revisions_are_monotonic_and_unchanged_scans_do_not_publish() {
        let mut state = Registry::default();
        assert!(state.refresh(vec![board("a")], false));
        let first = state.snapshot().revision;
        assert!(!state.refresh(vec![board("a")], false));
        assert_eq!(state.snapshot().revision, first);
        state.select(None, false).unwrap();
        assert!(state.snapshot().revision > first);
    }
    #[test]
    fn old_operation_cleanup_cannot_release_a_new_operation() {
        let mut state = Registry::default();
        state.refresh(vec![board("a")], false);
        let first = state.begin("a", false).unwrap();
        state.finish(first, false);
        let second = state.begin("a", false).unwrap();
        state.finish(first, false);
        assert!(state.snapshot().busy);
        state.finish(second, false);
        assert!(!state.snapshot().busy);
    }
}
