//! ADB argument handling and terminal presentation, separate from RockUSB.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use clap::builder::StyledStr;
use clap::{Subcommand, ValueEnum};
use rkdevtool_adb::{
    AdbCancellation, AdbDevice, AdbError, AdbEvent, AdbRebootTarget, AdbRequest, AdbService,
};
use rkdevtool_native::NativeError;
use serde_json::{json, Value};

use super::{Cli, Progress};

#[derive(Debug, Subcommand)]
pub(super) enum AdbCommand {
    /// List ADB USB devices and their exact IDs.
    #[command(visible_alias = "ld")]
    Devices,
    /// Read Android system properties.
    #[command(visible_alias = "i")]
    Info,
    /// Run an Android shell command; quote it to preserve shell syntax.
    #[command(
        visible_alias = "sh",
        after_help = "Place global options before the shell command; all following words are sent to Android."
    )]
    Shell {
        #[arg(required = true, num_args = 1.., trailing_var_arg = true)]
        command: Vec<String>,
    },
    /// List a remote directory.
    #[command(visible_alias = "l")]
    Ls {
        #[arg(default_value = "/")]
        path: String,
    },
    /// Upload one local file to an absolute device path.
    #[command(visible_alias = "up")]
    Push {
        source: PathBuf,
        destination: String,
    },
    /// Download one device file to a new local path.
    #[command(visible_alias = "dl")]
    Pull {
        source: String,
        destination: PathBuf,
    },
    /// Save a PNG screenshot to a new local path.
    #[command(visible_alias = "sc")]
    Screenshot { destination: PathBuf },
    /// Reboot Android into the system, recovery or standard bootloader.
    #[command(visible_alias = "rd")]
    Reboot {
        #[arg(value_enum, default_value = "system")]
        target: RebootTarget,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(super) enum RebootTarget {
    System,
    Recovery,
    Bootloader,
}

impl AdbCommand {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Devices => "adb devices",
            Self::Info => "adb info",
            Self::Shell { .. } => "adb shell",
            Self::Ls { .. } => "adb ls",
            Self::Push { .. } => "adb push",
            Self::Pull { .. } => "adb pull",
            Self::Screenshot { .. } => "adb screenshot",
            Self::Reboot { .. } => "adb reboot",
        }
    }

    fn preflight(&self, device_id: Option<&str>) -> Result<AdbRequest, NativeError> {
        if device_id.is_some_and(|id| id.trim().is_empty()) {
            return Err(NativeError::invalid("Device ID must not be empty"));
        }
        let request = self.request(device_id.unwrap_or("single-connected-device").to_owned());
        request.validate().map_err(native_error)?;
        match self {
            Self::Devices | Self::Info | Self::Reboot { .. } | Self::Ls { .. } => {}
            Self::Shell { command } => {
                if command.join(" ").trim().is_empty() {
                    return Err(NativeError::invalid("Shell command must be nonempty"));
                }
            }
            Self::Push { source, .. } => {
                fs::File::open(source)?;
            }
            Self::Pull { destination, .. } | Self::Screenshot { destination } => {
                new_output_path(destination)?;
            }
        }
        Ok(request)
    }

    fn request(&self, device_id: String) -> AdbRequest {
        match self {
            Self::Devices => AdbRequest::ListDevices,
            Self::Info => AdbRequest::Info { device_id },
            Self::Shell { command } => AdbRequest::Shell {
                device_id,
                command: command.join(" "),
            },
            Self::Ls { path } => AdbRequest::List {
                device_id,
                path: path.clone(),
            },
            Self::Push {
                source,
                destination,
            } => AdbRequest::Push {
                device_id,
                source: source.clone(),
                destination: destination.clone(),
            },
            Self::Pull {
                source,
                destination,
            } => AdbRequest::Pull {
                device_id,
                source: source.clone(),
                destination: destination.clone(),
            },
            Self::Screenshot { destination } => AdbRequest::Screenshot {
                device_id,
                destination: destination.clone(),
            },
            Self::Reboot { target } => AdbRequest::Reboot {
                device_id,
                target: match target {
                    RebootTarget::System => AdbRebootTarget::System,
                    RebootTarget::Recovery => AdbRebootTarget::Recovery,
                    RebootTarget::Bootloader => AdbRebootTarget::Bootloader,
                },
            },
        }
    }
}

pub(super) fn help_template() -> StyledStr {
    super::subcommand_help_template(AdbCommand::augment_subcommands(clap::Command::new("adb")))
}

fn new_output_path(path: &Path) -> Result<(), NativeError> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            return Err(NativeError::invalid(format!(
                "Output already exists: {}",
                path.display()
            )))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(NativeError::invalid(format!(
                "Cannot inspect output {}: {error}",
                path.display()
            )))
        }
    }
    if path.file_name().is_none() {
        return Err(NativeError::invalid("Output must name a new file"));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        return Err(NativeError::invalid(
            "Output parent directory does not exist",
        ));
    }
    Ok(())
}

fn select_device(requested: Option<&str>, devices: &[AdbDevice]) -> Result<String, NativeError> {
    if let Some(id) = requested {
        return devices
            .iter()
            .find(|device| device.id == id)
            .map(|device| device.id.clone())
            .ok_or_else(|| {
                NativeError::new(
                    "device_not_found",
                    format!("ADB device {id} is not connected"),
                )
            });
    }
    match devices {
        [] => Err(NativeError::new(
            "device_not_found",
            "No ADB USB device connected",
        )),
        [device] => Ok(device.id.clone()),
        _ => Err(NativeError::new(
            "device_ambiguous",
            "Multiple ADB devices connected; use --device ID",
        )),
    }
}

fn native_error(error: AdbError) -> NativeError {
    NativeError::new(error.code, error.message)
}

pub(super) async fn execute(cli: &Cli, command: &AdbCommand) -> Result<Value, NativeError> {
    let validated_request = command.preflight(cli.device.as_deref())?;
    if cli.dry_run {
        let mut request = serde_json::to_value(validated_request)
            .map_err(|error| NativeError::invalid(error.to_string()))?;
        if request.get("device_id").is_some() {
            request["device_id"] = json!(cli.device);
        }
        let selection = if matches!(command, AdbCommand::Devices) {
            "none"
        } else if cli.device.is_some() {
            "exact"
        } else {
            "single_connected_device"
        };
        return Ok(json!({"dry_run": true, "request": request, "device_selection": selection}));
    }
    let executable = std::env::current_exe()?;
    let key_dir = dirs::config_dir()
        .ok_or_else(|| NativeError::invalid("Cannot resolve ADB key directory"))?
        .join("rkdevtool")
        .join("adb");
    let service = AdbService::new(executable, key_dir);
    if matches!(command, AdbCommand::Devices) {
        return run(&service, AdbRequest::ListDevices, cli, false).await;
    }
    let id = if let Some(id) = &cli.device {
        id.clone()
    } else {
        let value = run(&service, AdbRequest::ListDevices, cli, false).await?;
        let devices: Vec<AdbDevice> = serde_json::from_value(value)
            .map_err(|error| NativeError::new("adb_protocol", error.to_string()))?;
        select_device(None, &devices)?
    };
    run(
        &service,
        command.request(id),
        cli,
        matches!(command, AdbCommand::Shell { .. }),
    )
    .await
}

async fn run(
    service: &AdbService,
    request: AdbRequest,
    cli: &Cli,
    shell: bool,
) -> Result<Value, NativeError> {
    let cancel = AdbCancellation::new();
    let output_error = Arc::new(Mutex::new(None));
    let event_output_error = Arc::clone(&output_error);
    let mode = cli.progress;
    let json = cli.json;
    let operation = service.run(
        request,
        move |event| {
            let result = write_event(&event, mode, shell && !json);
            if let Err(error) = result {
                if let Ok(mut stored) = event_output_error.lock() {
                    if stored.is_none() {
                        *stored = Some(error.to_string());
                    }
                }
            }
        },
        cancel.clone(),
    );
    tokio::pin!(operation);
    let interrupt = tokio::signal::ctrl_c();
    tokio::pin!(interrupt);
    let result = tokio::select! {
        result = &mut operation => result,
        signal = &mut interrupt => {
            if signal.is_ok() { cancel.cancel(); }
            // Keep the runtime alive until the worker has been killed and reaped.
            operation.await
        },
    }
    .map_err(native_error)?;
    if let Some(error) = output_error
        .lock()
        .map_err(|_| NativeError::new("output", "ADB output state unavailable"))?
        .take()
    {
        return Err(NativeError::new(
            "output",
            format!("Write ADB output failed: {error}"),
        ));
    }
    Ok(result)
}

fn write_event(event: &AdbEvent, mode: Progress, human_shell: bool) -> io::Result<()> {
    write_event_to(
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
        event,
        mode,
        human_shell,
    )
}

fn write_event_to(
    stdout: &mut impl Write,
    stderr: &mut impl Write,
    event: &AdbEvent,
    mode: Progress,
    human_shell: bool,
) -> io::Result<()> {
    if human_shell {
        match event.kind.as_str() {
            "stdout" => {
                stdout.write_all(event.text.as_deref().unwrap_or_default().as_bytes())?;
                stdout.flush()?;
            }
            "stderr" if !matches!(mode, Progress::Jsonl) => {
                stderr.write_all(event.text.as_deref().unwrap_or_default().as_bytes())?;
                stderr.flush()?;
            }
            _ => {}
        }
    }
    let output = stderr;
    match mode {
        Progress::Off => {}
        Progress::Jsonl => {
            serde_json::to_writer(&mut *output, event)?;
            writeln!(output)?;
        }
        Progress::Auto | Progress::Plain => {
            if event.kind == "progress" {
                let phase = event.phase.as_deref().unwrap_or("ADB");
                if let Some(completed) = event.completed {
                    let quantity = if matches!(phase, "push" | "pull" | "screenshot") {
                        let completed = super::byte_size(completed);
                        event
                            .total
                            .map(|total| format!("{completed}/{}", super::byte_size(total)))
                            .unwrap_or(completed)
                    } else {
                        event
                            .total
                            .map(|total| format!("{completed}/{total}"))
                            .unwrap_or_else(|| completed.to_string())
                    };
                    writeln!(output, "{phase}: {quantity}")?;
                } else if let Some(text) = &event.text {
                    writeln!(output, "{phase}: {text}")?;
                }
            } else if !(human_shell && matches!(event.kind.as_str(), "stdout" | "stderr")) {
                if let Some(text) = &event.text {
                    if matches!(event.kind.as_str(), "stdout" | "stderr") {
                        write!(output, "{text}")?;
                    } else {
                        writeln!(output, "{text}")?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// An unknown remote status stays null in the result; process success only
/// reports that the ADB transport completed in that case.
pub(super) fn shell_exit_code(value: &Value) -> ExitCode {
    match value.get("exit_code").and_then(Value::as_i64) {
        Some(0) | None => ExitCode::SUCCESS,
        Some(code) if (1..=255).contains(&code) => ExitCode::from(code as u8),
        Some(_) => ExitCode::FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_paths_and_new_outputs_are_validated_without_usb() {
        let valid = AdbCommand::Ls {
            path: "/data/local/tmp/test".into(),
        };
        assert!(valid.preflight(None).is_ok());
        for path in [
            "relative/file",
            "/data/local/tmp/test\0",
            "/data/local/tmp/test\n",
        ] {
            assert!(AdbCommand::Ls { path: path.into() }
                .preflight(None)
                .is_err());
        }
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("screen.png");
        assert!(new_output_path(&output).is_ok());
        assert!(!output.exists());
        fs::write(&output, b"preserve").unwrap();
        assert!(new_output_path(&output).is_err());
        assert!(new_output_path(directory.path()).is_err());
        assert!(new_output_path(&directory.path().join("missing").join("file")).is_err());
    }

    #[test]
    fn cli_preflight_uses_the_shared_request_limits_before_device_selection() {
        let shell = AdbCommand::Shell {
            command: vec!["x".repeat(65_537)],
        };
        assert_eq!(shell.preflight(None).unwrap_err().code, "invalid_input");
        let directory = AdbCommand::Ls {
            path: format!("/{}", "x".repeat(4096)),
        };
        assert_eq!(directory.preflight(None).unwrap_err().code, "invalid_input");
        assert!(AdbCommand::Info.preflight(Some("device\n")).is_err());
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("source");
        fs::write(&file, b"").unwrap();
        let upload = AdbCommand::Push {
            source: file,
            destination: "/sdcard/".into(),
        };
        assert_eq!(upload.preflight(None).unwrap_err().code, "invalid_input");
    }

    #[test]
    fn adb_selection_never_guesses_between_boards() {
        let board = |id: &str| AdbDevice {
            id: id.into(),
            serial: id.into(),
            label: id.into(),
            state: "available".into(),
            transport: "usb".into(),
        };
        assert!(select_device(None, &[]).is_err());
        assert_eq!(select_device(None, &[board("a")]).unwrap(), "a");
        assert!(select_device(None, &[board("a"), board("b")]).is_err());
        assert!(select_device(Some("missing"), &[board("a")]).is_err());
        assert_eq!(
            select_device(Some("b"), &[board("a"), board("b")]).unwrap(),
            "b"
        );
    }

    #[test]
    fn every_adb_command_has_a_unique_visible_short_alias() {
        let command = AdbCommand::augment_subcommands(clap::Command::new("adb"));
        let mut names = std::collections::HashSet::new();
        for subcommand in command.get_subcommands() {
            assert!(names.insert(subcommand.get_name().to_owned()));
            let aliases: Vec<_> = subcommand.get_visible_aliases().collect();
            assert!(!aliases.is_empty());
            assert!(aliases.iter().all(|alias| alias.len() <= 3));
            for alias in aliases {
                assert!(names.insert(alias.to_owned()));
            }
        }
    }

    #[test]
    fn known_shell_failures_propagate_and_unknown_status_is_preserved() {
        assert_eq!(shell_exit_code(&json!({"exit_code": 0})), ExitCode::SUCCESS);
        assert_eq!(shell_exit_code(&json!({"exit_code": 7})), ExitCode::from(7));
        let unknown = json!({"exit_code": null});
        assert_eq!(shell_exit_code(&unknown), ExitCode::SUCCESS);
        assert!(unknown["exit_code"].is_null());
    }

    #[test]
    fn shell_streams_remain_separate_and_json_does_not_leak_stdout() {
        let event = AdbEvent {
            kind: "stdout".into(),
            text: Some("hello\n".into()),
            data: None,
            phase: None,
            completed: None,
            total: None,
        };
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        write_event_to(&mut stdout, &mut stderr, &event, Progress::Off, true).unwrap();
        assert_eq!(stdout, b"hello\n");
        assert!(stderr.is_empty());
        stdout.clear();
        write_event_to(&mut stdout, &mut stderr, &event, Progress::Jsonl, false).unwrap();
        assert!(stdout.is_empty());
        let value: Value = serde_json::from_slice(&stderr).unwrap();
        assert_eq!(value["kind"], "stdout");
        assert_eq!(value["text"], "hello\n");
        assert_eq!(stderr.iter().filter(|byte| **byte == b'\n').count(), 1);
    }

    #[test]
    fn transfer_progress_uses_byte_units_without_stdout_output() {
        let event = AdbEvent {
            kind: "progress".into(),
            text: None,
            data: None,
            phase: Some("push".into()),
            completed: Some(1024),
            total: Some(2048),
        };
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        write_event_to(&mut stdout, &mut stderr, &event, Progress::Plain, false).unwrap();
        assert!(stdout.is_empty());
        assert_eq!(stderr, b"push: 1.00 KiB/2.00 KiB\n");
    }
}
