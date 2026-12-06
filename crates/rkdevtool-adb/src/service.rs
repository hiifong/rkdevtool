use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::Duration,
};

use serde_json::Value;
use tempfile::NamedTempFile;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{mpsc, Notify},
};

use crate::{
    types::{WorkerMessage, WorkerRequest},
    AdbError, AdbEvent, AdbRequest, AdbTerminalInput, Result,
};

pub(crate) const MAX_FRAME_BYTES: usize = 24 * 1024 * 1024;
pub(crate) const MAX_REQUEST_BYTES: usize = 128 * 1024;
const MAX_STDERR_BYTES: usize = 32 * 1024;

/// Cancellation stops and reaps the subprocess, including blocking USB operations.
#[derive(Debug, Clone, Default)]
pub struct AdbCancellation(Arc<CancellationState>);

#[derive(Debug, Default)]
struct CancellationState {
    cancelled: AtomicBool,
    notify: Notify,
}

impl AdbCancellation {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
        self.0.notify.notify_waiters();
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }
    async fn cancelled(&self) {
        loop {
            let notified = self.0.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

/// Runs direct-USB ADB commands in a short-lived helper owned by the current operation.
#[derive(Debug, Clone)]
pub struct AdbService {
    executable: PathBuf,
    key_dir: PathBuf,
    timeout: Option<Duration>,
    lifecycle: Arc<ServiceLifecycle>,
}

#[derive(Debug, Default)]
struct ServiceLifecycle {
    state: Mutex<LifecycleState>,
    idle: Notify,
}

#[derive(Debug, Default)]
struct LifecycleState {
    shutting_down: bool,
    next_id: u64,
    active: BTreeMap<u64, AdbCancellation>,
}

impl ServiceLifecycle {
    fn state(&self) -> MutexGuard<'_, LifecycleState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn register(self: &Arc<Self>, cancellation: AdbCancellation) -> Result<ActiveRun> {
        let mut state = self.state();
        if state.shutting_down {
            return Err(AdbError::new(
                "shutting_down",
                "The ADB service is shutting down",
            ));
        }
        let id = state.next_id.checked_add(1).ok_or_else(|| {
            AdbError::new("operation_limit", "ADB operation identifiers are exhausted")
        })?;
        state.next_id = id;
        state.active.insert(id, cancellation);
        Ok(ActiveRun {
            lifecycle: self.clone(),
            id,
        })
    }
}

/// Removed only after run_inner has finished killing/reaping its own helper and
/// disposing staged output. Shutdown observes every clone of the same service.
struct ActiveRun {
    lifecycle: Arc<ServiceLifecycle>,
    id: u64,
}

impl Drop for ActiveRun {
    fn drop(&mut self) {
        let idle = {
            let mut state = self.lifecycle.state();
            state.active.remove(&self.id);
            state.active.is_empty()
        };
        if idle {
            self.lifecycle.idle.notify_waiters();
        }
    }
}

impl AdbService {
    /// The helper need not exist until an operation is started.
    pub fn new(executable: PathBuf, key_dir: PathBuf) -> Self {
        Self {
            executable,
            key_dir,
            timeout: None,
            lifecycle: Arc::new(ServiceLifecycle::default()),
        }
    }

    /// Permanently reject new operations, then cancel and reap every active
    /// helper before returning. Hosts must await this before exiting directly.
    pub async fn shutdown(&self) {
        {
            let mut state = self.lifecycle.state();
            state.shutting_down = true;
            for cancellation in state.active.values() {
                cancellation.cancel();
            }
        }
        loop {
            let idle = self.lifecycle.idle.notified();
            tokio::pin!(idle);
            idle.as_mut().enable();
            if self.lifecycle.state().active.is_empty() {
                return;
            }
            idle.await;
        }
    }

    /// Overrides the operation deadline; cancellation still terminates the helper immediately.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub async fn run(
        &self,
        request: AdbRequest,
        on_event: impl Fn(AdbEvent) + Send + Sync + 'static,
        cancel: AdbCancellation,
    ) -> Result<Value> {
        if matches!(request, AdbRequest::Terminal { .. }) {
            return Err(AdbError::invalid(
                "Interactive terminals require run_terminal and an input channel",
            ));
        }
        self.run_inner(request, on_event, cancel, None).await
    }

    /// Opens a live PTY while forwarding bounded stdin/resize controls to its isolated worker.
    pub async fn run_terminal(
        &self,
        request: AdbRequest,
        on_event: impl Fn(AdbEvent) + Send + Sync + 'static,
        cancel: AdbCancellation,
        input: mpsc::Receiver<AdbTerminalInput>,
    ) -> Result<Value> {
        if !matches!(request, AdbRequest::Terminal { .. }) {
            return Err(AdbError::invalid(
                "run_terminal requires a Terminal request",
            ));
        }
        self.run_inner(request, on_event, cancel, Some(input)).await
    }

    async fn run_inner(
        &self,
        mut request: AdbRequest,
        on_event: impl Fn(AdbEvent) + Send + Sync + 'static,
        cancel: AdbCancellation,
        controls: Option<mpsc::Receiver<AdbTerminalInput>>,
    ) -> Result<Value> {
        let _active_run = self.lifecycle.register(cancel.clone())?;
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        crate::worker::validate_request(&request)?;
        let timeout = self.timeout.unwrap_or_else(|| default_timeout(&request));
        let output = StagedOutput::new(&request)?;
        if let Some(output) = &output {
            request.set_output(output.stage.path().to_owned());
        }
        let envelope = serde_json::to_vec(&WorkerRequest {
            key_dir: self.key_dir.clone(),
            request,
        })?;
        if envelope.len() > MAX_REQUEST_BYTES {
            return Err(AdbError::invalid("ADB request is too large"));
        }

        let mut command = Command::new(&self.executable);
        command
            .arg("--internal-adb-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x08000000); // Do not open a console for the desktop helper.
        let mut child = command.spawn().map_err(|error| {
            AdbError::new(
                "worker_start",
                format!(
                    "Cannot start ADB helper {}: {error}",
                    self.executable.display()
                ),
            )
        })?;
        let (input, stdout, stderr) =
            match (child.stdin.take(), child.stdout.take(), child.stderr.take()) {
                (Some(input), Some(stdout), Some(stderr)) => (input, stdout, stderr),
                _ => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    return Err(AdbError::new(
                        "protocol",
                        "ADB helper was started without all required pipes",
                    ));
                }
            };
        let mut stderr_task = tokio::spawn(drain_stderr(stderr));
        let mut input_task = tokio::spawn(write_input(input, envelope, controls));
        let _abort_stderr = AbortOnDrop(stderr_task.abort_handle());
        let _abort_input = AbortOnDrop(input_task.abort_handle());
        let mut execution = Box::pin(async {
            let terminal = read_messages(stdout, &on_event).await?;
            let status = child.wait().await?;
            match terminal {
                WorkerMessage::Result { value } if status.success() => Ok(value),
                WorkerMessage::Error { error } => Err(error),
                WorkerMessage::Result { .. } => Err(AdbError::new(
                    "worker_failed",
                    format!("ADB helper exited with {status}"),
                )),
                WorkerMessage::Event { .. } => Err(AdbError::new(
                    "protocol",
                    "ADB helper did not return a result",
                )),
            }
        });
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        let mut input_finished = false;
        let result = loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break Err(cancelled()),
                _ = &mut deadline => break Err(AdbError::new("timeout", "ADB operation timed out; the USB worker was stopped")),
                result = &mut input_task, if !input_finished => {
                    input_finished = true;
                    match result {
                        Ok(Ok(())) => {},
                        Ok(Err(error)) => break Err(error),
                        Err(error) => break Err(AdbError::new("protocol", format!("ADB input task failed: {error}"))),
                    }
                },
                result = &mut execution => break result,
            }
        };
        // Drop the future borrowing child before killing/reaping its process.
        drop(execution);
        input_task.abort();
        if !input_finished {
            let _ = input_task.await;
        }
        // Reap on every error, including framing errors and a helper hanging after its result.
        if result.is_err() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        let stderr = match tokio::time::timeout(Duration::from_secs(1), &mut stderr_task).await {
            Ok(Ok(bytes)) => String::from_utf8_lossy(&bytes).trim().to_owned(),
            _ => {
                stderr_task.abort();
                String::new()
            }
        };
        let mut value = result.map_err(|mut error| {
            if error.code == "protocol" && !stderr.is_empty() {
                error.message.push_str(&format!(": {stderr}"));
            }
            error
        })?;
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        if let Some(output) = output {
            output.persist(&mut value)?;
        }
        Ok(value)
    }
}

struct AbortOnDrop(tokio::task::AbortHandle);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn cancelled() -> AdbError {
    AdbError::new(
        "cancelled",
        "ADB operation cancelled; the USB worker was stopped",
    )
}

fn default_timeout(request: &AdbRequest) -> Duration {
    Duration::from_secs(match request {
        AdbRequest::Push { .. } | AdbRequest::Pull { .. } => 600,
        AdbRequest::Shell { .. } => 120,
        AdbRequest::Terminal { .. } => 24 * 60 * 60,
        AdbRequest::Screenshot { .. } | AdbRequest::CaptureScreenshot { .. } => 60,
        AdbRequest::ListDevices
        | AdbRequest::Info { .. }
        | AdbRequest::List { .. }
        | AdbRequest::Reboot { .. } => 30,
    })
}

async fn read_messages(
    stdout: impl AsyncRead + Unpin,
    on_event: &impl Fn(AdbEvent),
) -> Result<WorkerMessage> {
    let mut reader = BufReader::new(stdout);
    let mut terminal = None;
    loop {
        let mut line = Vec::new();
        let read = (&mut reader)
            .take(MAX_FRAME_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)
            .await?;
        if read == 0 {
            break;
        }
        if line.len() > MAX_FRAME_BYTES {
            return Err(AdbError::new(
                "protocol",
                "ADB helper frame exceeds the size limit",
            ));
        }
        if terminal.is_some() {
            return Err(AdbError::new(
                "protocol",
                "ADB helper sent data after its terminal result",
            ));
        }
        let message: WorkerMessage = serde_json::from_slice(&line)?;
        match message {
            WorkerMessage::Event { event } => {
                if !matches!(
                    event.kind.as_str(),
                    "stdout" | "stderr" | "log" | "progress" | "terminal"
                ) {
                    return Err(AdbError::new(
                        "protocol",
                        "ADB helper sent an unknown event",
                    ));
                }
                on_event(event);
            }
            result => terminal = Some(result),
        }
    }
    terminal.ok_or_else(|| AdbError::new("protocol", "ADB helper closed without a result"))
}

async fn write_input(
    mut input: tokio::process::ChildStdin,
    envelope: Vec<u8>,
    controls: Option<mpsc::Receiver<AdbTerminalInput>>,
) -> Result<()> {
    input.write_all(&envelope).await?;
    if let Some(mut controls) = controls {
        input.write_all(b"\n").await?;
        while let Some(control) = controls.recv().await {
            control.validate()?;
            let mut bytes = serde_json::to_vec(&control)?;
            bytes.push(b'\n');
            input.write_all(&bytes).await?;
            if matches!(control, AdbTerminalInput::Close) {
                break;
            }
        }
    }
    input.shutdown().await?;
    Ok(())
}

async fn drain_stderr(mut stream: impl AsyncRead + Unpin) -> Vec<u8> {
    let mut captured = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let remaining = MAX_STDERR_BYTES.saturating_sub(captured.len());
                captured.extend_from_slice(&buffer[..count.min(remaining)]);
            }
        }
    }
    captured
}

struct StagedOutput {
    stage: NamedTempFile,
    destination: PathBuf,
    screenshot: bool,
}

impl StagedOutput {
    fn new(request: &AdbRequest) -> Result<Option<Self>> {
        let Some(destination) = request.output() else {
            return Ok(None);
        };
        match std::fs::symlink_metadata(destination) {
            Ok(_) => {
                return Err(AdbError::new(
                    "already_exists",
                    format!("Output already exists: {}", destination.display()),
                ))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let stage = tempfile::Builder::new()
            .prefix(".rkdevtool-adb-")
            .tempfile_in(parent)?;
        Ok(Some(Self {
            stage,
            destination: destination.to_owned(),
            screenshot: matches!(request, AdbRequest::Screenshot { .. }),
        }))
    }

    fn persist(mut self, value: &mut Value) -> Result<()> {
        let bytes = self.stage.as_file().metadata()?.len();
        if value.get("bytes").and_then(Value::as_u64) != Some(bytes) {
            return Err(AdbError::new(
                "protocol",
                "ADB helper returned an incorrect output size",
            ));
        }
        if self.screenshot {
            crate::worker::validate_png(self.stage.as_file_mut())?;
        }
        self.stage
            .persist_noclobber(&self.destination)
            .map_err(|error| AdbError::from(error.error))?;
        value["path"] = Value::String(self.destination.to_string_lossy().into_owned());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_is_sticky_and_wakes_all_waiters() {
        let cancellation = AdbCancellation::new();
        let first = cancellation.clone();
        let second = cancellation.clone();
        let task = tokio::spawn(async move {
            tokio::join!(first.cancelled(), second.cancelled());
        });
        cancellation.cancel();
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        cancellation.cancelled().await;
    }

    #[tokio::test]
    async fn frames_require_exactly_one_terminal_result() {
        let good = b"{\"type\":\"event\",\"event\":{\"kind\":\"stdout\",\"text\":\"hello\"}}\n{\"type\":\"result\",\"value\":{}}\n";
        assert!(read_messages(&good[..], &|_| {}).await.is_ok());
        for bad in [
            b"".as_slice(),
            b"{}\n".as_slice(),
            b"{\"type\":\"result\",\"value\":{}}\n{\"type\":\"result\",\"value\":{}}\n".as_slice(),
        ] {
            assert_eq!(
                read_messages(bad, &|_| {}).await.unwrap_err().code,
                "protocol"
            );
        }
        let oversized = vec![b'x'; MAX_FRAME_BYTES + 1];
        assert!(read_messages(&oversized[..], &|_| {})
            .await
            .unwrap_err()
            .message
            .contains("size limit"));
    }
}
