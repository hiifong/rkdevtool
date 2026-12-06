use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use rkdevtool_adb::{AdbCancellation, AdbEvent, AdbRequest, AdbService, AdbTerminalInput};

fn helper() -> &'static Path {
    static HELPER: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &HELPER
        .get_or_init(|| {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join(if cfg!(windows) {
                "fake-adb-worker.exe"
            } else {
                "fake-adb-worker"
            });
            let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/worker.rs");
            let result = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
                .arg("--edition=2021")
                .arg(source)
                .arg("-o")
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            (directory, path)
        })
        .1
}

fn service(directory: &Path) -> AdbService {
    AdbService::new(helper().to_owned(), directory.to_owned()).with_timeout(Duration::from_secs(5))
}
fn shell(command: &str) -> AdbRequest {
    AdbRequest::Shell {
        device_id: "fake-device".into(),
        command: command.into(),
    }
}
fn pull(directory: &Path, source: &str) -> AdbRequest {
    AdbRequest::Pull {
        device_id: "fake-device".into(),
        source: source.into(),
        destination: directory.join("download.bin"),
    }
}
fn stages(directory: &Path) -> usize {
    std::fs::read_dir(directory)
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".rkdevtool-adb-")
        })
        .count()
}

#[tokio::test]
async fn streams_events_and_preserves_unknown_shell_exit_status() {
    let dir = tempfile::tempdir().unwrap();
    let events = Arc::new(Mutex::new(Vec::<AdbEvent>::new()));
    let received = events.clone();
    let result = service(dir.path())
        .run(
            shell("ok"),
            move |event| received.lock().unwrap().push(event),
            AdbCancellation::new(),
        )
        .await
        .unwrap();
    assert_eq!(result["stdout"], "hello");
    assert!(result["exit_code"].is_null());
    assert_eq!(events.lock().unwrap()[0].text.as_deref(), Some("hello"));
    let error = service(dir.path())
        .run(shell("typed-error"), |_| {}, AdbCancellation::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, "unauthorized");
}

#[tokio::test]
async fn invalid_frames_and_hanging_helpers_are_stopped_before_returning() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path()).with_timeout(Duration::from_secs(2));
    for (command, expected) in [
        ("malformed", "protocol"),
        ("oversized", "protocol"),
        ("result-then-hang", "timeout"),
    ] {
        let error = service
            .run(shell(command), |_| {}, AdbCancellation::new())
            .await
            .unwrap_err();
        assert_eq!(error.code, expected, "{command}: {error}");
    }
    // The worker would write this after three seconds if it outlived its operation.
    tokio::time::sleep(Duration::from_millis(3100)).await;
    assert!(!dir.path().join("late-worker-write").exists());
}

#[tokio::test]
async fn output_is_committed_only_after_success_and_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path());
    for (source, code) in [("/fail", "transfer"), ("/mismatch", "protocol")] {
        assert_eq!(
            service
                .run(pull(dir.path(), source), |_| {}, AdbCancellation::new())
                .await
                .unwrap_err()
                .code,
            code
        );
        assert!(!dir.path().join("download.bin").exists());
        assert_eq!(stages(dir.path()), 0);
    }
    let result = service
        .run(pull(dir.path(), "/success"), |_| {}, AdbCancellation::new())
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("download.bin")).unwrap(),
        b"complete"
    );
    assert_eq!(
        result["path"],
        dir.path().join("download.bin").to_string_lossy().as_ref()
    );
    assert_eq!(stages(dir.path()), 0);
    assert_eq!(
        service
            .run(pull(dir.path(), "/success"), |_| {}, AdbCancellation::new())
            .await
            .unwrap_err()
            .code,
        "already_exists"
    );
    assert_eq!(
        std::fs::read(dir.path().join("download.bin")).unwrap(),
        b"complete"
    );
}

#[tokio::test]
async fn cancellation_kills_the_worker_and_removes_partial_staging_files() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path());
    let cancel = AdbCancellation::new();
    let trigger = cancel.clone();
    let error = service
        .run(
            pull(dir.path(), "/slow"),
            move |event| {
                if event.kind == "progress" {
                    trigger.cancel();
                }
            },
            cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, "cancelled");
    assert!(!dir.path().join("download.bin").exists());
    assert_eq!(stages(dir.path()), 0);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(!dir.path().join("late-worker-write").exists());
}

#[tokio::test]
async fn screenshots_validate_binary_png_before_publication() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("capture.png");
    let result = service(dir.path())
        .run(
            AdbRequest::Screenshot {
                device_id: "fake-device".into(),
                destination: destination.clone(),
            },
            |_| {},
            AdbCancellation::new(),
        )
        .await
        .unwrap();
    let png: Vec<u8> = include!("support/png.rs");
    assert_eq!(result["bytes"], png.len());
    assert_eq!(std::fs::read(destination).unwrap(), png);
}

#[tokio::test]
async fn pre_cancelled_request_does_not_start_a_helper_or_create_stage_files() {
    let dir = tempfile::tempdir().unwrap();
    let service = AdbService::new(dir.path().join("missing-helper"), dir.path().to_owned());
    let cancel = AdbCancellation::new();
    cancel.cancel();
    assert_eq!(
        service
            .run(pull(dir.path(), "/slow"), |_| {}, cancel)
            .await
            .unwrap_err()
            .code,
        "cancelled"
    );
    assert_eq!(stages(dir.path()), 0);
}

#[tokio::test]
async fn terminal_remains_bidirectional_until_close_and_preserves_binary_input() {
    let dir = tempfile::tempdir().unwrap();
    let (input, receiver) = tokio::sync::mpsc::channel(4);
    input
        .send(AdbTerminalInput::Resize {
            cols: 120,
            rows: 40,
        })
        .await
        .unwrap();
    input
        .send(AdbTerminalInput::Input {
            data: "AwD/".into(),
        })
        .await
        .unwrap();
    input.send(AdbTerminalInput::Close).await.unwrap();
    let events = Arc::new(Mutex::new(Vec::<AdbEvent>::new()));
    let captured = events.clone();
    let result = service(dir.path())
        .run_terminal(
            AdbRequest::Terminal {
                device_id: "fake-device".into(),
                cols: 80,
                rows: 24,
            },
            move |event| captured.lock().unwrap().push(event),
            AdbCancellation::new(),
            receiver,
        )
        .await
        .unwrap();
    assert_eq!(result["exit_code"], 0);
    assert_eq!(result["resizes"], 1);
    let events = events.lock().unwrap();
    assert_eq!(events[0].phase.as_deref(), Some("terminal_ready"));
    assert_eq!(events[1].kind, "terminal");
    assert_eq!(events[1].data.as_deref(), Some("AwD/"));
}

#[tokio::test]
async fn shutdown_cancels_and_reaps_all_helpers_across_service_clones() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path());
    let transfer_ready = Arc::new(tokio::sync::Notify::new());
    let terminal_ready = Arc::new(tokio::sync::Notify::new());
    let transfer_cancel = AdbCancellation::new();
    let terminal_cancel = AdbCancellation::new();
    let transfer = {
        let service = service.clone();
        let request = pull(dir.path(), "/slow");
        let ready = transfer_ready.clone();
        let cancel = transfer_cancel.clone();
        tokio::spawn(async move {
            service
                .run(
                    request,
                    move |event| {
                        if event.kind == "progress" {
                            ready.notify_one();
                        }
                    },
                    cancel,
                )
                .await
        })
    };
    let (_input, controls) = tokio::sync::mpsc::channel(4);
    let terminal = {
        let service = service.clone();
        let ready = terminal_ready.clone();
        let cancel = terminal_cancel.clone();
        tokio::spawn(async move {
            service
                .run_terminal(
                    AdbRequest::Terminal {
                        device_id: "fake-device".into(),
                        cols: 80,
                        rows: 24,
                    },
                    move |event| {
                        if event.phase.as_deref() == Some("terminal_ready") {
                            ready.notify_one();
                        }
                    },
                    cancel,
                    controls,
                )
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(2), async {
        transfer_ready.notified().await;
        terminal_ready.notified().await;
    })
    .await
    .unwrap();

    let other = service.clone();
    tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(service.shutdown(), other.shutdown());
    })
    .await
    .unwrap();
    assert!(transfer_cancel.is_cancelled());
    assert!(terminal_cancel.is_cancelled());
    assert_eq!(transfer.await.unwrap().unwrap_err().code, "cancelled");
    assert_eq!(terminal.await.unwrap().unwrap_err().code, "cancelled");
    assert_eq!(stages(dir.path()), 0);
    assert!(!dir.path().join("download.bin").exists());
    assert_eq!(
        service
            .run(shell("ok"), |_| {}, AdbCancellation::new())
            .await
            .unwrap_err()
            .code,
        "shutting_down"
    );
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(!dir.path().join("late-worker-write").exists());
}

#[tokio::test]
async fn an_idle_shutdown_is_permanent_and_prevents_starting_a_helper() {
    let dir = tempfile::tempdir().unwrap();
    let service = AdbService::new(dir.path().join("missing-helper"), dir.path().to_owned());
    service.shutdown().await;
    service.shutdown().await;
    assert_eq!(
        service
            .run(pull(dir.path(), "/slow"), |_| {}, AdbCancellation::new())
            .await
            .unwrap_err()
            .code,
        "shutting_down"
    );
    assert_eq!(stages(dir.path()), 0);
}
