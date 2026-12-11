use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rkdevtool_native::disk::{DiskEvent, DiskOperation, DiskService, PhysicalDisk, PreparedDisk};
use rkdevtool_native::NativeError;
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

const EARLY_CANCELLATION_LIMIT: usize = 64;

#[derive(Default)]
struct DiskGate {
    active: Option<String>,
    // Tauri can schedule Cancel before its corresponding async command.
    cancelled: HashSet<String>,
}

impl DiskGate {
    fn begin(&mut self, id: &str) -> Result<(), NativeError> {
        validate_id(id)?;
        if self.cancelled.remove(id) {
            return Err(NativeError::new(
                "cancelled",
                "Disk operation cancelled before starting",
            ));
        }
        if self.active.is_some() {
            return Err(NativeError::new(
                "device_busy",
                "A disk operation is already running",
            ));
        }
        self.active = Some(id.to_owned());
        Ok(())
    }

    /// Returns true only when the registered service job must be cancelled.
    fn cancel(&mut self, id: &str) -> Result<bool, NativeError> {
        validate_id(id)?;
        if self.active.as_deref() == Some(id) {
            return Ok(true);
        }
        if !self.cancelled.contains(id) && self.cancelled.len() >= EARLY_CANCELLATION_LIMIT {
            return Err(NativeError::new(
                "disk_cancel_limit",
                "Too many pending disk cancellation requests",
            ));
        }
        self.cancelled.insert(id.to_owned());
        Ok(false)
    }

    fn finish(&mut self, id: &str) {
        if self.active.as_deref() == Some(id) {
            self.active = None;
        }
    }
}

fn validate_id(id: &str) -> Result<(), NativeError> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(NativeError::invalid("Invalid disk operation ID"));
    }
    Ok(())
}

pub struct DiskState {
    service: DiskService,
    gate: Arc<Mutex<DiskGate>>,
}

struct CompletionGuard {
    id: String,
    gate: Arc<Mutex<DiskGate>>,
}
impl Drop for CompletionGuard {
    fn drop(&mut self) {
        if let Ok(mut gate) = self.gate.lock() {
            gate.finish(&self.id);
        }
    }
}

impl DiskState {
    pub fn new(cache: PathBuf) -> Self {
        Self {
            service: DiskService::new(cache),
            gate: Arc::new(Mutex::new(DiskGate::default())),
        }
    }

    /// App shutdown cancellation is scoped to this window's disk service.
    pub fn cancel_all(&self) {
        let _registration = self.gate.lock().ok();
        self.service.cancel();
    }

    fn begin(&self, id: &str) -> Result<(DiskOperation, CompletionGuard), NativeError> {
        let mut gate = self
            .gate
            .lock()
            .map_err(|_| NativeError::new("disk_state", "Disk operation state unavailable"))?;
        gate.begin(id)?;
        let operation = match self.service.reserve() {
            Ok(operation) => operation,
            Err(error) => {
                gate.finish(id);
                return Err(error);
            }
        };
        Ok((
            operation,
            CompletionGuard {
                id: id.to_owned(),
                gate: self.gate.clone(),
            },
        ))
    }

    fn cancel(&self, id: &str) -> Result<(), NativeError> {
        let mut gate = self
            .gate
            .lock()
            .map_err(|_| NativeError::new("disk_state", "Disk operation state unavailable"))?;
        // Registration and cancellation share one lock: an early request
        // cannot miss a queued job or accidentally cancel a newer operation.
        if gate.cancel(id)? {
            self.service.cancel();
        }
        Ok(())
    }
}

#[derive(Clone, Serialize)]
struct DiskProgress {
    operation_id: String,
    event: DiskEvent,
}

#[tauri::command]
pub async fn disk_list(state: State<'_, DiskState>) -> Result<Vec<PhysicalDisk>, NativeError> {
    let service = state.service.clone();
    tauri::async_runtime::spawn_blocking(move || service.list())
        .await
        .map_err(|error| NativeError::new("disk_worker", error.to_string()))?
}

#[tauri::command]
pub async fn disk_prepare(
    app: AppHandle,
    state: State<'_, DiskState>,
    operation_id: String,
    path: String,
    disk_id: String,
) -> Result<PreparedDisk, NativeError> {
    let (operation, completion) = state.begin(&operation_id)?;
    let service = state.service.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _completion = completion;
        service.prepare_reserved(operation, &PathBuf::from(path), &disk_id, &move |event| {
            let _ = app.emit(
                "disk-progress",
                DiskProgress {
                    operation_id: operation_id.clone(),
                    event,
                },
            );
        })
    })
    .await
    .map_err(|error| NativeError::new("disk_worker", error.to_string()))?
}

#[tauri::command]
pub async fn disk_flash(
    app: AppHandle,
    state: State<'_, DiskState>,
    operation_id: String,
    plan_id: String,
    confirmation: String,
) -> Result<(), NativeError> {
    let (operation, completion) = state.begin(&operation_id)?;
    let service = state.service.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _completion = completion;
        service.flash_reserved(operation, &plan_id, &confirmation, &move |event| {
            let _ = app.emit(
                "disk-progress",
                DiskProgress {
                    operation_id: operation_id.clone(),
                    event,
                },
            );
        })
    })
    .await
    .map_err(|error| NativeError::new("disk_worker", error.to_string()))?
}

#[tauri::command]
pub fn disk_cancel(state: State<'_, DiskState>, operation_id: String) -> Result<(), NativeError> {
    state.cancel(&operation_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_before_registration_does_not_reserve_a_job() {
        let state = DiskState::new(PathBuf::from("unused-test-cache"));
        state.cancel("early").unwrap();
        assert_eq!(state.begin("early").err().unwrap().code, "cancelled");
        assert!(state.gate.lock().unwrap().active.is_none());
        // No slot was acquired and no enumeration or filesystem I/O ran.
        assert!(state.service.reserve().is_ok());
    }

    #[test]
    fn matching_cancel_reaches_the_reserved_job_before_any_io() {
        let state = DiskState::new(PathBuf::from("unused-test-cache"));
        let (operation, _completion) = state.begin("current").unwrap();
        state.cancel("current").unwrap();
        let error = state
            .service
            .prepare_reserved(
                operation,
                std::path::Path::new("missing-image"),
                "missing-disk",
                &|_| {},
            )
            .unwrap_err();
        assert_eq!(error.code, "cancelled");
    }

    #[test]
    fn stale_cancel_does_not_cancel_the_reserved_service_job() {
        let state = DiskState::new(PathBuf::from("unused-test-cache"));
        let (operation, _completion) = state.begin("current").unwrap();
        state.cancel("old").unwrap();
        // Plan lookup fails without disk I/O. A cancellation would have won
        // before this lookup if the stale request had reached the service.
        let error = state
            .service
            .flash_reserved(operation, "missing-plan", "missing-disk", &|_| {})
            .unwrap_err();
        assert_eq!(error.code, "invalid_input");
    }

    #[test]
    fn stale_cancellation_and_completion_cannot_affect_another_job() {
        let mut gate = DiskGate::default();
        gate.begin("current").unwrap();
        assert!(!gate.cancel("old").unwrap());
        gate.finish("old");
        assert_eq!(gate.active.as_deref(), Some("current"));
        assert!(gate.cancel("current").unwrap());
        assert_eq!(gate.begin("next").unwrap_err().code, "device_busy");
        gate.finish("current");
        gate.begin("next").unwrap();
    }

    #[test]
    fn completion_releases_only_its_own_registration() {
        let state = DiskState::new(PathBuf::from("unused-test-cache"));
        let operation = state.begin("first").unwrap();
        assert_eq!(state.begin("second").err().unwrap().code, "device_busy");
        drop(operation);
        assert!(state.begin("second").is_ok());
    }

    #[test]
    fn failed_service_reservation_releases_the_gate() {
        let state = DiskState::new(PathBuf::from("unused-test-cache"));
        let reserved = state.service.reserve().unwrap();
        assert_eq!(state.begin("first").err().unwrap().code, "device_busy");
        assert!(state.gate.lock().unwrap().active.is_none());
        drop(reserved);
        assert!(state.begin("second").is_ok());
    }

    #[test]
    fn pending_cancellations_are_bounded_without_evicting_an_existing_id() {
        let mut gate = DiskGate::default();
        for index in 0..EARLY_CANCELLATION_LIMIT {
            gate.cancel(&format!("pending-{index}")).unwrap();
        }
        assert_eq!(
            gate.cancel("overflow").unwrap_err().code,
            "disk_cancel_limit"
        );
        assert_eq!(gate.begin("pending-0").unwrap_err().code, "cancelled");
        assert!(gate.cancel("overflow").is_ok());
        gate.begin("active").unwrap();
        assert!(gate.cancel("active").unwrap());
    }

    #[test]
    fn malformed_ids_do_not_reserve_or_grow_the_gate() {
        let mut gate = DiskGate::default();
        for id in ["", "bad/id", "bad\nid"] {
            assert!(gate.begin(id).is_err());
            assert!(gate.cancel(id).is_err());
        }
        assert!(gate.begin(&"a".repeat(129)).is_err());
        assert!(gate.active.is_none());
        assert!(gate.cancelled.is_empty());
    }
}
