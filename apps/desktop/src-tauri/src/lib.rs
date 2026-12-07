mod adb;
mod state;

use adb::{adb_cancel, adb_run, adb_save_screenshot, adb_terminal_input, AdbState};
use rkdevtool_adb::AdbService;
use std::path::PathBuf;

use rkdevtool_native::{
    LegacyAction, LegacyTool, NativeError, NativeService, OperationRequest, TaskEvent, TaskState,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use state::{DesktopState, DeviceSnapshot};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Serialize)]
struct ToolInfo {
    version: String,
    platform_dir: String,
    tool_path: String,
    legacy_available: bool,
}

#[derive(Clone, Serialize)]
struct ToolLogEvent {
    text: String,
    level: &'static str,
    update: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    progress_id: Option<String>,
}

fn platform_directory() -> &'static str {
    platform_directory_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn platform_directory_for(os: &str, arch: &str) -> &'static str {
    match (os, arch) {
        ("macos", "aarch64" | "x86_64") => "mac",
        ("windows", "x86_64") => "windows_x86-64",
        ("linux", "x86_64") => "linux_x86-64",
        ("linux", "aarch64") => "linux_arm64",
        // Missing optional tools must never fall back to another architecture.
        _ => "unsupported",
    }
}

fn legacy_tool(app: &AppHandle) -> LegacyTool {
    let relative = PathBuf::from("bin").join(platform_directory());
    let development = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(&relative);
    let root = if cfg!(debug_assertions) && development.is_dir() {
        development
    } else {
        app.path()
            .resource_dir()
            .map(|root| root.join(relative))
            .unwrap_or(development)
    };
    LegacyTool::new(root)
}

#[tauri::command]
async fn get_tool_info(app: AppHandle) -> ToolInfo {
    let tool = legacy_tool(&app).info().await;
    ToolInfo {
        version: format!("RKDevTool {} · Rust / RockUSB", env!("CARGO_PKG_VERSION")),
        platform_dir: platform_directory().into(),
        tool_path: tool.tool_path.to_string_lossy().into_owned(),
        legacy_available: tool.available,
    }
}

async fn refresh_devices(
    app: &AppHandle,
    state: &DesktopState,
) -> Result<DeviceSnapshot, NativeError> {
    // Serialize the scan with selection so a slow older scan cannot overwrite it.
    let mut registry = state.registry.lock().await;
    let devices = state.service.list_devices().await?;
    let changed = registry.refresh(devices, state.service.has_active_tasks());
    let snapshot = registry.snapshot();
    if changed {
        let _ = app.emit("devices-updated", &snapshot);
    }
    Ok(snapshot)
}

#[tauri::command]
async fn get_device_snapshot(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<DeviceSnapshot, NativeError> {
    refresh_devices(&app, &state).await
}

#[tauri::command]
async fn select_device(
    app: AppHandle,
    state: State<'_, DesktopState>,
    location_id: Option<String>,
) -> Result<DeviceSnapshot, NativeError> {
    let mut registry = state.registry.lock().await;
    let snapshot = registry.select(location_id, state.service.has_active_tasks())?;
    let _ = app.emit("devices-updated", &snapshot);
    Ok(snapshot)
}

async fn begin(app: &AppHandle, state: &DesktopState, device_id: &str) -> Result<u64, NativeError> {
    let mut registry = state.registry.lock().await;
    let token = registry.begin(device_id, state.service.has_active_tasks())?;
    let _ = app.emit("devices-updated", registry.snapshot());
    Ok(token)
}

async fn finish(app: &AppHandle, state: &DesktopState, token: u64) {
    let mut registry = state.registry.lock().await;
    registry.finish(token, state.service.has_active_tasks());
    let _ = app.emit("devices-updated", registry.snapshot());
}

#[tauri::command]
async fn native_run(
    app: AppHandle,
    state: State<'_, DesktopState>,
    request: OperationRequest,
) -> Result<Value, NativeError> {
    let token = begin(&app, &state, request.device_id()).await?;
    let state = state.inner().clone();
    // The operation and cleanup continue if the webview stops awaiting IPC.
    tauri::async_runtime::spawn(async move {
        let result = state.service.run(request).await;
        finish(&app, &state, token).await;
        result
    })
    .await
    .map_err(|error| NativeError::new("desktop_worker", error.to_string()))?
}

#[tauri::command]
async fn parse_firmware(
    state: State<'_, DesktopState>,
    path: String,
) -> Result<Value, NativeError> {
    let index = state
        .service
        .inspect_firmware(PathBuf::from(path).as_path())
        .await?;
    Ok(index["info"].clone())
}

#[tauri::command]
async fn extract_firmware(
    state: State<'_, DesktopState>,
    path: String,
    output_dir: String,
) -> Result<String, NativeError> {
    let result = state
        .service
        .extract_firmware(
            PathBuf::from(path).as_path(),
            PathBuf::from(output_dir).as_path(),
        )
        .await?;
    Ok(result["output"]
        .as_str()
        .unwrap_or("Firmware extracted")
        .to_string())
}

#[derive(Default, Deserialize)]
struct ActionParams {
    output_path: Option<PathBuf>,
}

#[tauri::command]
async fn run_legacy(
    app: AppHandle,
    state: State<'_, DesktopState>,
    device_id: String,
    action: String,
    params: Option<ActionParams>,
) -> Result<Value, NativeError> {
    let params = params.unwrap_or_default();
    let action = match action.as_str() {
        "clear-serial" => LegacyAction::ClearSerial,
        "detect-secure-mode" => LegacyAction::DetectSecureMode,
        "export-serial-log" => LegacyAction::ExportSerialLog {
            path: params
                .output_path
                .filter(|path| !path.as_os_str().is_empty())
                .ok_or_else(|| NativeError::invalid("Output path is required"))?,
        },
        "switch-usb3" => LegacyAction::SwitchUsb3,
        _ => {
            return Err(NativeError::new(
                "unsupported",
                "This action is not an upgrade_tool compatibility command",
            ))
        }
    };
    let tool = legacy_tool(&app);
    let token = begin(&app, &state, &device_id).await?;
    let state = state.inner().clone();
    tauri::async_runtime::spawn(async move {
        let output_app = app.clone();
        let result = state
            .service
            .run_legacy(&device_id, &tool, action, move |text| {
                let _ = output_app.emit(
                    "tool-log",
                    ToolLogEvent {
                        text,
                        level: "default",
                        update: false,
                        progress_id: None,
                    },
                );
            })
            .await;
        finish(&app, &state, token).await;
        result
    })
    .await
    .map_err(|error| NativeError::new("desktop_worker", error.to_string()))?
}

fn quantity(value: u64) -> String {
    for (scale, unit) in [(1u64 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")] {
        if value >= scale {
            return format!("{:.2} {unit}", value as f64 / scale as f64);
        }
    }
    format!("{value} B")
}

fn log_event(event: TaskEvent) -> Option<ToolLogEvent> {
    if event.kind == "finished" {
        let snapshot = event.snapshot?;
        return Some(match snapshot.state {
            TaskState::Completed => ToolLogEvent {
                text: "Operation succeeded".into(),
                level: "success",
                update: false,
                progress_id: None,
            },
            TaskState::Cancelled => ToolLogEvent {
                text: "Operation cancelled".into(),
                level: "info",
                update: false,
                progress_id: None,
            },
            _ => ToolLogEvent {
                text: snapshot
                    .error
                    .map(|error| error.message)
                    .unwrap_or_else(|| "Operation failed".into()),
                level: "error",
                update: false,
                progress_id: None,
            },
        });
    }
    let mut text = event.message.unwrap_or_default();
    let mut update = false;
    let mut progress_id = None;
    if let Some(progress) = event.progress {
        if let Some(partition) = &progress.partition {
            text.push_str(&format!(" [{partition}]"));
        }
        let loader_phase = matches!(
            progress.stage.as_str(),
            "download_loader" | "waiting_for_loader" | "loader_ready"
        );
        let stage = if progress.stage == "loader_ready" {
            "waiting_for_loader"
        } else {
            progress.stage.as_str()
        };
        if loader_phase {
            progress_id = Some(
                serde_json::to_string(&(&event.task_id, stage, &progress.partition))
                    .expect("progress key is serializable"),
            );
            update = true;
        }
        if let Some(total) = progress.total.filter(|total| {
            *total > 0
                && !matches!(
                    progress.stage.as_str(),
                    "idblock_retry" | "loader_transferred" | "waiting_for_loader"
                )
        }) {
            let percent = (progress.completed.saturating_mul(100) / total).min(100);
            progress_id = Some(
                serde_json::to_string(&(&event.task_id, stage, &progress.partition))
                    .expect("progress key is serializable"),
            );
            if progress.stage == "erase" {
                text.push_str(&format!(
                    ": {} / {} ({percent}%)",
                    progress.completed, total
                ));
            } else if matches!(
                progress.stage.as_str(),
                "download_loader"
                    | "hash_source"
                    | "check_source"
                    | "write_idblock"
                    | "write_gpt"
                    | "write_partition"
                    | "verify_partition"
                    | "completed"
                    | "export"
            ) {
                text.push_str(&format!(
                    ": {} / {} ({percent}%)",
                    quantity(progress.completed),
                    quantity(total)
                ));
            } else {
                // Preparation, Loader handshake, reboot and retry counters
                // describe steps; their totals do not represent byte counts.
                text.push_str(&format!(" ({percent}%)"));
            }
            update = true;
        }
    }
    if text.is_empty() {
        None
    } else {
        Some(ToolLogEvent {
            text,
            level: "default",
            update,
            progress_id,
        })
    }
}

fn start_events(app: AppHandle, state: DesktopState) {
    let mut events = state.service.subscribe();
    tauri::async_runtime::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if let Some(log) = log_event(event) {
                        let _ = app.emit("tool-log", log);
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    let _ = app.emit("tool-log", ToolLogEvent { text: "Progress stream skipped old updates; the operation is still tracked".into(), level: "info", update: false, progress_id: None });
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            #[cfg(desktop)]
            app.handle()
                .plugin(tauri_plugin_updater::Builder::new().build())?;
            let state = DesktopState::new(NativeService::new(app.path().app_cache_dir()?));
            app.manage(AdbState::new(AdbService::new(
                std::env::current_exe()?,
                app.path().app_data_dir()?.join("adb"),
            )));
            app.manage(state.clone());
            start_events(app.handle().clone(), state.clone());
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_millis(750));
                loop {
                    interval.tick().await;
                    let _ = refresh_devices(&handle, &state).await;
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_tool_info,
            get_device_snapshot,
            select_device,
            native_run,
            parse_firmware,
            extract_firmware,
            run_legacy,
            adb_run,
            adb_cancel,
            adb_save_screenshot,
            adb_terminal_input
        ])
        .build(tauri::generate_context!())
        .expect("Failed to build RKDevTool desktop application")
        .run(|app, event| {
            if matches!(
                event,
                tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
            ) {
                // Tauri exits the process directly, bypassing async drops. This
                // callback runs on the GUI thread while the Tokio workers remain
                // available to cancel and reap our own ADB subprocesses. Waiting
                // here also covers restarts, whose exit requests cannot be vetoed.
                if let Some(adb) = app.try_state::<AdbState>() {
                    tauri::async_runtime::block_on(adb.shutdown());
                }
            }
        });
}

#[cfg(test)]
mod platform_tests {
    use super::*;

    #[test]
    fn bundled_tool_directories_match_supported_host_architectures() {
        for (os, arch, expected) in [
            ("macos", "aarch64", "mac"),
            ("macos", "x86_64", "mac"),
            ("windows", "x86_64", "windows_x86-64"),
            ("linux", "x86_64", "linux_x86-64"),
            ("linux", "aarch64", "linux_arm64"),
        ] {
            assert_eq!(platform_directory_for(os, arch), expected);
        }
    }

    #[test]
    fn unsupported_hosts_do_not_select_an_x86_tool() {
        for (os, arch) in [
            ("linux", "arm"),
            ("linux", "riscv64"),
            ("windows", "aarch64"),
            ("freebsd", "x86_64"),
        ] {
            assert_eq!(platform_directory_for(os, arch), "unsupported");
        }
    }
}

#[cfg(test)]
mod log_tests {
    use super::*;
    use rkdevtool_native::TaskProgress;

    fn progress(task: &str, stage: &str, partition: Option<&str>, completed: u64) -> ToolLogEvent {
        progress_with_total(task, stage, partition, completed, 1024, "Writing partition")
    }

    fn progress_with_total(
        task: &str,
        stage: &str,
        partition: Option<&str>,
        completed: u64,
        total: u64,
        message: &str,
    ) -> ToolLogEvent {
        progress_with_optional_total(task, stage, partition, completed, Some(total), message)
    }

    fn progress_with_optional_total(
        task: &str,
        stage: &str,
        partition: Option<&str>,
        completed: u64,
        total: Option<u64>,
        message: &str,
    ) -> ToolLogEvent {
        log_event(TaskEvent {
            task_id: task.into(),
            sequence: 1,
            kind: "progress".into(),
            progress: Some(TaskProgress {
                stage: stage.into(),
                completed,
                total,
                partition: partition.map(str::to_string),
            }),
            message: Some(message.into()),
            snapshot: None,
        })
        .unwrap()
    }

    #[test]
    fn progress_keys_separate_operations_stages_and_partition_names() {
        let first = progress("a", "write_partition", Some("boot"), 0);
        assert!(first.text.contains("[boot]"));
        assert!(first.update);
        assert_eq!(
            first.progress_id,
            progress("a", "write_partition", Some("boot"), 1024).progress_id
        );
        assert_ne!(
            first.progress_id,
            progress("b", "write_partition", Some("boot"), 0).progress_id
        );
        assert_ne!(
            first.progress_id,
            progress("a", "verify_partition", Some("boot"), 0).progress_id
        );
        assert_ne!(
            first.progress_id,
            progress("a", "write_partition", Some("rootfs"), 0).progress_id
        );
        assert_ne!(
            first.progress_id,
            progress("a", "completed", None, 1024).progress_id
        );
    }

    #[test]
    fn loader_entries_keep_separate_byte_progress_and_wait_for_readiness() {
        let ddr = progress("a", "download_loader", Some("DDR"), 0);
        let ddr_done = progress("a", "download_loader", Some("DDR"), 1024);
        let usbplug = progress("a", "download_loader", Some("UsbPlug"), 0);
        assert_eq!(ddr.progress_id, ddr_done.progress_id);
        assert_ne!(ddr.progress_id, usbplug.progress_id);
        assert!(ddr.text.contains("0 B / 1.00 KiB (0%)"));
        assert!(ddr_done.text.contains("1.00 KiB / 1.00 KiB (100%)"));

        let transferred = progress("a", "loader_transferred", None, 1024);
        assert!(!transferred.update);
        assert!(transferred.progress_id.is_none());
        assert!(!transferred.text.contains('%'));

        let ready = progress("a", "loader_ready", None, 1024);
        for total in [None, Some(120)] {
            let waiting = progress_with_optional_total(
                "a",
                "waiting_for_loader",
                None,
                1,
                total,
                "Waiting for Loader",
            );
            assert!(waiting.update);
            assert_eq!(waiting.progress_id, ready.progress_id);
            assert_ne!(waiting.progress_id, ddr.progress_id);
            assert!(!waiting.text.contains('%'));
        }
        assert!(ready.text.ends_with("(100%)"));
        assert!(!ready.text.contains("KiB"));
        for stage in ["reboot", "idblock_retry"] {
            assert!(!progress("a", stage, None, 1024).text.contains("KiB"));
        }
    }

    #[test]
    fn non_progress_logs_do_not_claim_a_progress_identity() {
        let log = log_event(TaskEvent {
            task_id: "a".into(),
            sequence: 1,
            kind: "log".into(),
            progress: None,
            message: Some("Warning".into()),
            snapshot: None,
        })
        .unwrap();
        assert!(!log.update);
        assert!(log.progress_id.is_none());
        assert!(serde_json::to_value(log)
            .unwrap()
            .get("progress_id")
            .is_none());
    }

    #[test]
    fn preflight_step_completion_is_not_formatted_as_a_single_byte() {
        let log = progress_with_total(
            "a",
            "prepared",
            None,
            1,
            1,
            "All images and flash ranges passed preflight",
        );
        assert_eq!(
            log.text,
            "All images and flash ranges passed preflight (100%)"
        );
        assert!(log.update);
        assert!(log.progress_id.is_some());
    }

    #[test]
    fn source_hash_and_recheck_progress_use_bytes_and_keep_distinct_phase_rows() {
        let mut phases = std::collections::HashSet::new();
        for stage in ["hash_source", "check_source"] {
            let mut key = None;
            for (completed, bytes, percent) in
                [(0, "0 B", 0), (512, "512 B", 50), (1024, "1.00 KiB", 100)]
            {
                let log = progress_with_total(
                    "task",
                    stage,
                    Some("boot"),
                    completed,
                    1024,
                    "Reading source",
                );
                assert_eq!(
                    log.text,
                    format!("Reading source [boot]: {bytes} / 1.00 KiB ({percent}%)")
                );
                assert!(log.update);
                if let Some(key) = &key {
                    assert_eq!(log.progress_id.as_ref(), Some(key));
                } else {
                    key = log.progress_id.clone();
                }
            }
            assert!(phases.insert(key.unwrap()));
            assert!(phases.insert(
                progress("task", stage, Some("rootfs"), 0)
                    .progress_id
                    .unwrap()
            ));
        }
        assert!(phases.insert(
            progress("task", "prepared", None, 1024)
                .progress_id
                .unwrap()
        ));
        assert!(phases.insert(
            progress("task", "write_partition", Some("boot"), 0)
                .progress_id
                .unwrap()
        ));
    }

    #[test]
    fn idblock_retry_is_a_diagnostic_and_does_not_replace_other_failed_blocks() {
        let log = progress_with_total(
            "a",
            "idblock_retry",
            None,
            0,
            2,
            "IDBlock copy 1 at physical block 0: NAND erase rejected",
        );
        assert_eq!(
            log.text,
            "IDBlock copy 1 at physical block 0: NAND erase rejected"
        );
        assert!(!log.update);
        assert!(log.progress_id.is_none());
    }

    #[test]
    fn byte_and_erase_progress_have_explicit_units_without_injected_ellipses() {
        let write = progress_with_total(
            "a",
            "write_partition",
            Some("rootfs"),
            4 << 20,
            4 << 20,
            "Writing partition",
        );
        assert_eq!(
            write.text,
            "Writing partition [rootfs]: 4.00 MiB / 4.00 MiB (100%)"
        );
        let erase = progress_with_total(
            "a",
            "erase",
            Some("rootfs"),
            128,
            256,
            "Erasing NAND blocks",
        );
        assert_eq!(erase.text, "Erasing NAND blocks [rootfs]: 128 / 256 (50%)");
        assert_ne!(erase.progress_id, write.progress_id);
        assert!(!write.text.contains("..."));
        assert!(!erase.text.contains("..."));
        assert!(!erase.text.contains(" B"));
    }
}
