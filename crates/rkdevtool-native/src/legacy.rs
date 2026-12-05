//! Isolated compatibility adapter for the remaining official-tool commands.
//! Native RockUSB operations never discover or execute this optional binary.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::oneshot;

use crate::{DeviceDescriptor, NativeError, Result};

const OUTPUT_LIMIT: usize = 128 * 1024;
const LINE_LIMIT: usize = 16 * 1024;
const LOG_QUEUE: usize = 128;
const MAX_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum LegacyAction {
    ClearSerial,
    DetectSecureMode,
    ExportSerialLog { path: PathBuf },
    SwitchUsb3,
}

impl LegacyAction {
    pub fn name(&self) -> &'static str {
        match self {
            Self::ClearSerial => "clear_serial",
            Self::DetectSecureMode => "detect_secure_mode",
            Self::ExportSerialLog { .. } => "export_serial_log",
            Self::SwitchUsb3 => "switch_usb3",
        }
    }
    fn args(&self) -> Vec<OsString> {
        match self {
            Self::ClearSerial => vec!["SN".into(), "".into()],
            Self::DetectSecureMode => vec!["RSM".into()],
            Self::ExportSerialLog { path } => vec!["RCL".into(), path.as_os_str().into()],
            Self::SwitchUsb3 => vec!["SSD".into()],
        }
    }
}

#[derive(Debug, Clone)]
pub struct LegacyTool {
    root: PathBuf,
    timeout: Duration,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LegacyToolInfo {
    pub available: bool,
    pub version: String,
    pub tool_path: PathBuf,
}

impl LegacyTool {
    /// `root` is the platform binary directory, supplied by the host application.
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            timeout: Duration::from_secs(120),
        }
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn executable_path(&self) -> PathBuf {
        self.root.join(if cfg!(windows) {
            "upgrade_tool.exe"
        } else {
            "upgrade_tool"
        })
    }
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout.min(MAX_TIMEOUT);
        self
    }
    /// Read optional bundled metadata. This never starts the binary or touches USB.
    pub async fn info(&self) -> LegacyToolInfo {
        let path = self.executable_path();
        let available = tokio::fs::metadata(&path)
            .await
            .is_ok_and(|metadata| metadata.is_file());
        let revision = match tokio::fs::File::open(self.root.join("revision.txt")).await {
            Ok(file) => {
                let mut bytes = Vec::new();
                let _ = file.take(4096).read_to_end(&mut bytes).await;
                String::from_utf8_lossy(&bytes)
                    .lines()
                    .next()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .unwrap_or("unknown")
                    .to_string()
            }
            Err(_) => "unknown".into(),
        };
        LegacyToolInfo {
            available,
            version: revision,
            tool_path: path,
        }
    }
    pub(crate) async fn validate(&self, action: &LegacyAction) -> Result<()> {
        if !tokio::fs::metadata(self.executable_path())
            .await
            .is_ok_and(|metadata| metadata.is_file())
        {
            return Err(NativeError::new(
                "legacy_tool_unavailable",
                format!(
                    "Optional upgrade_tool is not installed at {}",
                    self.executable_path().display()
                ),
            ));
        }
        if let LegacyAction::ExportSerialLog { path } = action {
            if path.as_os_str().is_empty() {
                return Err(NativeError::invalid("A serial log output path is required"));
            }
            if tokio::fs::symlink_metadata(path).await.is_ok() {
                return Err(NativeError::invalid("Serial log output already exists"));
            }
            let parent = path
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            if !tokio::fs::metadata(parent)
                .await
                .is_ok_and(|metadata| metadata.is_dir())
            {
                return Err(NativeError::invalid(
                    "Serial log output directory does not exist",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum SelectorPlatform {
    Mac,
    Linux,
    Windows,
    Other,
}
impl SelectorPlatform {
    pub(crate) fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Mac
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Other
        }
    }
}

fn numeric_selector(id: &str, platform: SelectorPlatform) -> Option<String> {
    match platform {
        SelectorPlatform::Mac => id.parse::<u32>().ok().map(|value| value.to_string()),
        SelectorPlatform::Linux => {
            let parts: Vec<_> = id.split(':').collect();
            if parts.len() != 3 || parts[0] != "usb" {
                return None;
            }
            let bus = parts[1].parse::<u8>().ok()?;
            // The official tool's old numeric LocationID uses the root port.
            // Preserve full topology in native IDs and refuse collisions below.
            let port = parts[2]
                .strip_prefix("address-")
                .unwrap_or(parts[2])
                .split('.')
                .next()?
                .parse::<u8>()
                .ok()?;
            Some(((u32::from(bus) << 8) | u32::from(port)).to_string())
        }
        _ => None,
    }
}

pub(crate) fn select_target(
    id: &str,
    devices: &[DeviceDescriptor],
    platform: SelectorPlatform,
) -> Result<Option<String>> {
    if id.is_empty() {
        return Err(NativeError::invalid("A device ID is required"));
    }
    if devices.iter().filter(|device| device.id == id).count() != 1 {
        return Err(NativeError::new(
            "device_disconnected",
            "Selected device is missing or its identity is ambiguous",
        ));
    }
    if let Some(selector) = numeric_selector(id, platform) {
        if devices
            .iter()
            .filter(|device| numeric_selector(&device.id, platform).as_ref() == Some(&selector))
            .count()
            != 1
        {
            return Err(NativeError::new("ambiguous_device", "The official tool cannot distinguish these devices' numeric LocationIDs; disconnect the other board before this compatibility command"));
        }
        return Ok(Some(selector));
    }
    if devices.len() != 1 {
        return Err(NativeError::new("ambiguous_device", "The official tool has no reliable selector for this target; connect only the selected board for this compatibility command"));
    }
    Ok(None)
}

#[derive(Default)]
struct Captured {
    tail: Vec<u8>,
    bytes: u64,
    had_error: bool,
}
impl Captured {
    fn push(&mut self, bytes: &[u8]) {
        self.bytes = self.bytes.saturating_add(bytes.len() as u64);
        if self.tail.len() + bytes.len() > OUTPUT_LIMIT {
            let remove = self
                .tail
                .len()
                .min(self.tail.len() + bytes.len() - OUTPUT_LIMIT);
            self.tail.drain(..remove);
        }
        self.tail
            .extend_from_slice(&bytes[bytes.len().saturating_sub(OUTPUT_LIMIT)..]);
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.tail).into_owned()
    }
}

fn has_error(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    text.contains("fail")
        || text.contains("error")
        || text.contains("失败")
        || text.contains("invalid argument")
}

async fn read_stream(
    mut reader: impl AsyncRead + Unpin,
    log: mpsc::SyncSender<String>,
) -> std::io::Result<Captured> {
    let mut result = Captured::default();
    let mut bytes = [0; 8192];
    let mut line = Vec::new();
    loop {
        let count = reader.read(&mut bytes).await?;
        if count == 0 {
            break;
        }
        result.push(&bytes[..count]);
        for byte in &bytes[..count] {
            if *byte == b'\r' || *byte == b'\n' {
                if !line.is_empty() {
                    result.had_error |= has_error(&line);
                    let _ = log.try_send(String::from_utf8_lossy(&line).into_owned());
                    line.clear();
                }
            } else {
                line.push(*byte);
                if line.len() == LINE_LIMIT {
                    result.had_error |= has_error(&line);
                    let _ = log.try_send(String::from_utf8_lossy(&line).into_owned());
                    line.clear();
                }
            }
        }
    }
    if !line.is_empty() {
        result.had_error |= has_error(&line);
        let _ = log.try_send(String::from_utf8_lossy(&line).into_owned());
    }
    Ok(result)
}

pub(crate) async fn run(
    tool: LegacyTool,
    action: LegacyAction,
    selector: Option<String>,
    callback: Arc<dyn Fn(String) + Send + Sync>,
    mut cancelled: oneshot::Receiver<()>,
) -> Result<Value> {
    tool.validate(&action).await?;
    let root = tokio::fs::canonicalize(&tool.root).await?;
    let executable = root.join(tool.executable_path().file_name().expect("tool name"));
    let mut args: Vec<OsString> = Vec::new();
    if let Some(selector) = selector {
        args.extend(["-s".into(), selector.into()]);
    }
    // Resolve caller-relative destinations before selecting the binary cwd.
    let action = match action {
        LegacyAction::ExportSerialLog { path } if path.is_relative() => {
            LegacyAction::ExportSerialLog {
                path: std::env::current_dir()?.join(path),
            }
        }
        other => other,
    };
    args.extend(action.args());
    let mut command = Command::new(executable);
    command
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    match cancelled.try_recv() {
        Ok(()) | Err(oneshot::error::TryRecvError::Closed) => {
            return Err(NativeError::new(
                "cancelled",
                "Compatibility command cancelled",
            ));
        }
        Err(oneshot::error::TryRecvError::Empty) => {}
    }
    let mut child = command.spawn().map_err(|error| {
        NativeError::new(
            "legacy_tool_failed",
            format!("Start optional upgrade_tool: {error}"),
        )
    })?;
    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    let (sender, receiver) = mpsc::sync_channel(LOG_QUEUE);
    // Isolate slow host callbacks from process pipes. The bounded queue drops
    // excess notifications; the bounded stdout/stderr tails remain in the result.
    tokio::task::spawn_blocking(move || {
        for line in receiver {
            callback(line);
        }
    });
    let execution = async {
        tokio::try_join!(
            child.wait(),
            read_stream(stdout, sender.clone()),
            read_stream(stderr, sender)
        )
    };
    let outcome = tokio::select! {
        biased;
        _ = &mut cancelled => Err(NativeError::new("cancelled", "Compatibility command cancelled")),
        result = tokio::time::timeout(tool.timeout, execution) => match result {
            Ok(result) => result.map_err(|error| NativeError::new("legacy_tool_failed", error.to_string())),
            Err(_) => Err(NativeError::new("legacy_tool_timeout", format!("upgrade_tool exceeded {} seconds", tool.timeout.as_secs()))),
        },
    };
    let (status, stdout, stderr) = match outcome {
        Ok(output) => output,
        Err(error) => {
            let _ = child.kill().await;
            return Err(error);
        }
    };
    let stdout_text = stdout.text();
    let stderr_text = stderr.text();
    if !status.success() || stdout.had_error || stderr.had_error {
        return Err(NativeError::new(
            "legacy_tool_failed",
            format!(
                "upgrade_tool exited with {status}: {}{}",
                stdout_text, stderr_text
            ),
        ));
    }
    Ok(
        json!({"action":action.name(),"exit_code":status.code(),"output":format!("{stdout_text}{stderr_text}"),"stdout":stdout_text,"stderr":stderr_text,"output_truncated":stdout.bytes > OUTPUT_LIMIT as u64 || stderr.bytes > OUTPUT_LIMIT as u64}),
    )
}

/// Dropping an awaiting host request asks the owned worker to kill and reap the
/// child while retaining the device reservation and process lock until it exits.
pub(crate) struct CancelOnDrop(pub Option<oneshot::Sender<()>>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn devices(ids: &[&str]) -> Vec<DeviceDescriptor> {
        ids.iter()
            .map(|id| DeviceDescriptor {
                id: (*id).into(),
                mode: "Loader".into(),
                label: (*id).into(),
            })
            .collect()
    }
    #[test]
    fn selectors_bind_the_exact_target_and_refuse_ambiguous_legacy_locations() {
        assert_eq!(
            select_target("1234", &devices(&["1234", "5678"]), SelectorPlatform::Mac).unwrap(),
            Some("1234".into())
        );
        assert_eq!(
            select_target(
                "usb:1:2.3",
                &devices(&["usb:1:2.3", "usb:1:4.3"]),
                SelectorPlatform::Linux
            )
            .unwrap(),
            Some("258".into())
        );
        assert_eq!(
            select_target(
                "usb:1:2.3",
                &devices(&["usb:1:2.3", "usb:1:2.4"]),
                SelectorPlatform::Linux
            )
            .unwrap_err()
            .code,
            "ambiguous_device"
        );
        assert!(select_target(
            "selected",
            &devices(&["selected", "other"]),
            SelectorPlatform::Windows
        )
        .is_err());
        assert_eq!(
            select_target(
                "selected",
                &devices(&["selected"]),
                SelectorPlatform::Windows
            )
            .unwrap(),
            None
        );
        assert!(select_target("missing", &devices(&["selected"]), SelectorPlatform::Mac).is_err());
    }
    #[test]
    fn clear_serial_keeps_the_empty_serial_as_a_separate_argument() {
        assert_eq!(
            LegacyAction::ClearSerial.args(),
            [OsString::from("SN"), OsString::new()]
        );
        assert_eq!(
            LegacyAction::ExportSerialLog {
                path: PathBuf::from("a file; $(echo no).log")
            }
            .args(),
            [
                OsString::from("RCL"),
                OsString::from("a file; $(echo no).log")
            ]
        );
    }
    #[tokio::test]
    async fn revision_lookup_does_not_require_or_execute_the_optional_tool() {
        let root = tempfile::tempdir().unwrap();
        tokio::fs::write(
            root.path().join("revision.txt"),
            b"v2.46 revision(test)\nignored",
        )
        .await
        .unwrap();
        let tool = LegacyTool::new(root.path().into());
        let info = tool.info().await;
        assert!(!info.available);
        assert_eq!(info.version, "v2.46 revision(test)");
        assert_eq!(
            tool.validate(&LegacyAction::DetectSecureMode)
                .await
                .unwrap_err()
                .code,
            "legacy_tool_unavailable"
        );
    }
    #[tokio::test]
    async fn streams_bound_unterminated_lines_and_capture_tails_without_blocking() {
        let payload = vec![b'a'; OUTPUT_LIMIT * 3];
        let (sender, _slow_receiver) = mpsc::sync_channel(1);
        let output = read_stream(payload.as_slice(), sender).await.unwrap();
        assert_eq!(output.bytes, payload.len() as u64);
        assert_eq!(output.tail.len(), OUTPUT_LIMIT);
    }

    #[cfg(unix)]
    async fn fake_tool(script: &str) -> (tempfile::TempDir, LegacyTool) {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let tool = LegacyTool::new(root.path().into());
        tokio::fs::write(tool.executable_path(), script)
            .await
            .unwrap();
        tokio::fs::set_permissions(
            tool.executable_path(),
            std::fs::Permissions::from_mode(0o755),
        )
        .await
        .unwrap();
        (root, tool)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn subprocess_preserves_empty_arguments_and_streams_before_it_exits() {
        let (root, tool) = fake_tool("#!/bin/sh\nprintf 'arg=<%s>\\n' \"$@\"\nprintf 'ready\\n'\nprintf 'diagnostic\\n' >&2\nwhile [ ! -f continue ]; do sleep 0.01; done\nprintf 'finished\\n'\n").await;
        let marker = root.path().join("continue");
        let lines = Arc::new(std::sync::Mutex::new(Vec::new()));
        let received = lines.clone();
        let callback = Arc::new(move |line: String| {
            if line == "ready" {
                std::fs::write(&marker, b"continue").unwrap();
            }
            received.lock().unwrap().push(line);
        });
        let (_cancel, cancelled) = oneshot::channel();
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            run(tool, LegacyAction::ClearSerial, None, callback, cancelled),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(result["stdout"]
            .as_str()
            .unwrap()
            .contains("arg=<SN>\narg=<>\n"));
        assert!(result["stdout"].as_str().unwrap().contains("finished"));
        assert!(result["stderr"].as_str().unwrap().contains("diagnostic"));
        assert!(lines.lock().unwrap().iter().any(|line| line == "ready"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn zero_exit_code_with_tool_failure_output_is_an_error() {
        let (_root, tool) =
            fake_tool("#!/bin/sh\nprintf 'Read Secure Mode Fail\\n'\nexit 0\n").await;
        let (_cancel, cancelled) = oneshot::channel();
        let error = run(
            tool,
            LegacyAction::DetectSecureMode,
            None,
            Arc::new(|_| {}),
            cancelled,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "legacy_tool_failed", "{error:?}");
        assert!(error.message.contains("Fail"), "{error:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_and_cancellation_stop_the_owned_child() {
        let (_root, tool) = fake_tool("#!/bin/sh\nexec sleep 10\n").await;
        let (_cancel, cancelled) = oneshot::channel();
        let error = tokio::time::timeout(
            Duration::from_secs(2),
            run(
                tool.clone().with_timeout(Duration::from_millis(30)),
                LegacyAction::DetectSecureMode,
                None,
                Arc::new(|_| {}),
                cancelled,
            ),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert_eq!(error.code, "legacy_tool_timeout");
        let (cancel, cancelled) = oneshot::channel();
        let operation = tokio::spawn(run(
            tool,
            LegacyAction::DetectSecureMode,
            None,
            Arc::new(|_| {}),
            cancelled,
        ));
        cancel.send(()).unwrap();
        let error = tokio::time::timeout(Duration::from_secs(2), operation)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.code, "cancelled");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_before_launch_cannot_execute_the_command() {
        let (root, tool) = fake_tool("#!/bin/sh\n: > started\n").await;
        let (cancel, cancelled) = oneshot::channel();
        cancel.send(()).unwrap();
        let error = run(
            tool,
            LegacyAction::ClearSerial,
            None,
            Arc::new(|_| {}),
            cancelled,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "cancelled");
        assert!(!root.path().join("started").exists());
    }
}
