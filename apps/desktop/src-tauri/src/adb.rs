use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::Arc,
};

use rkdevtool_adb::{
    AdbCancellation, AdbError, AdbEvent, AdbRequest, AdbService, AdbTerminalInput,
};
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, State};
use tokio::sync::{mpsc, Mutex};

#[derive(Default)]
struct Control {
    active: BTreeMap<String, ActiveOperation>,
    input: Option<(String, mpsc::Sender<AdbTerminalInput>)>,
    // Cancellation can reach IPC before the corresponding start handler.
    cancelled: VecDeque<String>,
    shutting_down: bool,
}

struct ActiveOperation {
    cancellation: AdbCancellation,
    device_id: Option<String>,
    terminal: bool,
    exclusive: bool,
}

#[derive(Clone)]
pub struct AdbState {
    service: Arc<AdbService>,
    control: Arc<Mutex<Control>>,
}

impl AdbState {
    pub fn new(service: AdbService) -> Self {
        Self {
            service: Arc::new(service),
            control: Arc::new(Mutex::new(Control::default())),
        }
    }

    /// Close the IPC gate first so a racing request cannot start another helper
    /// after the service has drained its current operations.
    pub async fn shutdown(&self) {
        {
            let mut control = self.control.lock().await;
            control.shutting_down = true;
            control.input = None;
            for operation in control.active.values() {
                operation.cancellation.cancel();
            }
        }
        self.service.shutdown().await;
    }

    async fn acquire(&self, id: &str, request: &AdbRequest) -> Result<AdbCancellation, AdbError> {
        if id.is_empty()
            || id.len() > 128
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(AdbError::new(
                "invalid_input",
                "Invalid ADB operation identifier",
            ));
        }
        let mut control = self.control.lock().await;
        if control.shutting_down {
            return Err(AdbError::new(
                "shutting_down",
                "The ADB service is shutting down",
            ));
        }
        let terminal = matches!(request, AdbRequest::Terminal { .. });
        let exclusive = matches!(request, AdbRequest::Reboot { .. } | AdbRequest::ListDevices);
        let device_id = request.device_id();
        if control.active.contains_key(id)
            || control.active.values().any(|other| {
                exclusive
                    || other.exclusive
                    || terminal == other.terminal
                    || !device_id.is_some_and(|device| {
                        device.starts_with("adb-server:")
                            && other.device_id.as_deref() == Some(device)
                    })
            })
        {
            return Err(AdbError::new(
                "adb_busy",
                "The selected ADB transport cannot run these operations together",
            ));
        }
        let cancellation = AdbCancellation::new();
        if let Some(index) = control
            .cancelled
            .iter()
            .position(|cancelled| cancelled == id)
        {
            control.cancelled.remove(index);
            cancellation.cancel();
        }
        control.active.insert(
            id.into(),
            ActiveOperation {
                cancellation: cancellation.clone(),
                device_id: device_id.map(str::to_owned),
                terminal,
                exclusive,
            },
        );
        Ok(cancellation)
    }
}

#[derive(Clone, Serialize)]
struct EventEnvelope {
    operation_id: String,
    event: AdbEvent,
}

#[tauri::command]
pub async fn adb_run(
    app: AppHandle,
    state: State<'_, AdbState>,
    request: AdbRequest,
    operation_id: String,
) -> Result<Value, AdbError> {
    let cancellation = state.acquire(&operation_id, &request).await?;
    let terminal_input = if matches!(request, AdbRequest::Terminal { .. }) {
        let (sender, receiver) = mpsc::channel(16);
        state.control.lock().await.input = Some((operation_id.clone(), sender));
        Some(receiver)
    } else {
        None
    };
    let state = state.inner().clone();
    // Keep the child owned and reaped even if the webview stops awaiting IPC.
    tauri::async_runtime::spawn(async move {
        let event_id = operation_id.clone();
        let on_event = move |event| {
            let _ = app.emit(
                "adb-event",
                EventEnvelope {
                    operation_id: event_id.clone(),
                    event,
                },
            );
        };
        let result = if let Some(input) = terminal_input {
            state
                .service
                .run_terminal(request, on_event, cancellation, input)
                .await
        } else {
            state.service.run(request, on_event, cancellation).await
        };
        let mut control = state.control.lock().await;
        control.active.remove(&operation_id);
        if control
            .input
            .as_ref()
            .is_some_and(|(id, _)| id == &operation_id)
        {
            control.input = None;
        }
        result
    })
    .await
    .map_err(|error| AdbError::new("adb_worker", error.to_string()))?
}

#[tauri::command]
pub async fn adb_terminal_input(
    state: State<'_, AdbState>,
    operation_id: String,
    input: AdbTerminalInput,
) -> Result<(), AdbError> {
    input.validate()?;
    if let AdbTerminalInput::Input { data } = &input {
        if data.len() > 64 * 1024 {
            return Err(AdbError::new(
                "invalid_input",
                "Terminal input frame is too large",
            ));
        }
    }
    let sender = {
        let control = state.control.lock().await;
        control
            .input
            .as_ref()
            .filter(|(id, _)| id == &operation_id)
            .map(|(_, sender)| sender.clone())
    }
    .ok_or_else(|| {
        AdbError::new(
            "adb_terminal_closed",
            "The exact terminal session is no longer active",
        )
    })?;
    sender
        .send(input)
        .await
        .map_err(|_| AdbError::new("adb_terminal_closed", "The terminal worker is closed"))
}

#[tauri::command]
pub async fn adb_cancel(state: State<'_, AdbState>, operation_id: String) -> Result<(), AdbError> {
    if operation_id.is_empty() || operation_id.len() > 128 {
        return Err(AdbError::new(
            "invalid_input",
            "Invalid ADB operation identifier",
        ));
    }
    let mut control = state.control.lock().await;
    if let Some(operation) = control.active.get(&operation_id) {
        operation.cancellation.cancel();
        return Ok(());
    }
    if !control.cancelled.contains(&operation_id) {
        if control.cancelled.len() == 32 {
            control.cancelled.pop_front();
        }
        control.cancelled.push_back(operation_id);
    }
    Ok(())
}

#[tauri::command]
pub async fn adb_save_screenshot(data_url: String, destination: PathBuf) -> Result<(), AdbError> {
    tauri::async_runtime::spawn_blocking(move || {
        rkdevtool_adb::save_screenshot(&data_url, &destination)
    })
    .await
    .map_err(|error| AdbError::new("screenshot", error.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> AdbState {
        AdbState::new(AdbService::new(
            "missing-helper".into(),
            "unused-key-dir".into(),
        ))
    }

    #[tokio::test]
    async fn an_operation_owns_the_slot_until_its_worker_has_finished() {
        let state = fixture();
        let request = AdbRequest::ListDevices;
        let token = state.acquire("first", &request).await.unwrap();
        token.cancel();
        assert!(token.is_cancelled());
        assert_eq!(
            state.acquire("second", &request).await.err().unwrap().code,
            "adb_busy"
        );
        state.control.lock().await.active.clear();
        assert!(state.acquire("second", &request).await.is_ok());
    }

    #[tokio::test]
    async fn cancellation_before_dispatch_does_not_start_usb_work() {
        let state = fixture();
        state
            .control
            .lock()
            .await
            .cancelled
            .push_back("first".into());
        assert!(state
            .acquire("first", &AdbRequest::ListDevices)
            .await
            .unwrap()
            .is_cancelled());
        assert!(state.control.lock().await.cancelled.is_empty());
    }

    #[tokio::test]
    async fn only_one_terminal_and_one_task_for_the_same_server_transport_can_overlap() {
        let state = fixture();
        let id = "adb-server:1:73657269616c:3132";
        let terminal = AdbRequest::Terminal {
            device_id: id.into(),
            cols: 80,
            rows: 24,
        };
        let task = AdbRequest::List {
            device_id: id.into(),
            path: "/".into(),
        };
        let terminal_cancel = state.acquire("terminal", &terminal).await.unwrap();
        let task_cancel = state.acquire("task", &task).await.unwrap();
        task_cancel.cancel();
        assert!(!terminal_cancel.is_cancelled());
        assert!(state.acquire("second-task", &task).await.is_err());
        assert!(state.acquire("second-terminal", &terminal).await.is_err());
        state.control.lock().await.active.remove("task");
        let reboot = AdbRequest::Reboot {
            device_id: id.into(),
            target: rkdevtool_adb::AdbRebootTarget::System,
        };
        assert!(state.acquire("reboot", &reboot).await.is_err());
        let different = AdbRequest::Info {
            device_id: "adb-server:2:other:usb".into(),
        };
        assert!(state.acquire("different", &different).await.is_err());
    }

    #[tokio::test]
    async fn direct_usb_does_not_allow_separate_workers_to_claim_the_same_interface() {
        let state = fixture();
        let terminal = AdbRequest::Terminal {
            device_id: "adb-usb:exact".into(),
            cols: 80,
            rows: 24,
        };
        state.acquire("terminal", &terminal).await.unwrap();
        let task = AdbRequest::Info {
            device_id: "adb-usb:exact".into(),
        };
        assert!(state.acquire("task", &task).await.is_err());
    }

    #[tokio::test]
    async fn shutdown_cancels_active_commands_closes_input_and_rejects_new_requests() {
        let state = fixture();
        let id = "adb-server:1:73657269616c:3132";
        let terminal = AdbRequest::Terminal {
            device_id: id.into(),
            cols: 80,
            rows: 24,
        };
        let terminal_cancel = state.acquire("terminal", &terminal).await.unwrap();
        let task = AdbRequest::Info {
            device_id: id.into(),
        };
        let task_cancel = state.acquire("task", &task).await.unwrap();
        let (sender, _receiver) = mpsc::channel(4);
        state.control.lock().await.input = Some(("terminal".into(), sender));
        state.shutdown().await;
        assert!(terminal_cancel.is_cancelled());
        assert!(task_cancel.is_cancelled());
        assert!(state.control.lock().await.input.is_none());
        assert_eq!(
            state.acquire("late", &task).await.err().unwrap().code,
            "shutting_down"
        );
        assert_eq!(
            state
                .service
                .run(AdbRequest::ListDevices, |_| {}, AdbCancellation::new())
                .await
                .unwrap_err()
                .code,
            "shutting_down"
        );
    }
}
