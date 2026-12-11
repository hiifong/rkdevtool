//! Host disk commands use a separate target namespace from RockUSB and ADB.
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use clap::builder::StyledStr;
use clap::Subcommand;
use rkdevtool_native::disk::{DiskEvent, DiskOperation, DiskService};
use rkdevtool_native::NativeError;
use serde_json::{json, Value};

use super::{Cli, Progress};

#[derive(Debug, Clone, Subcommand)]
pub(super) enum DiskCommand {
    /// List host-attached physical disks and their exact target IDs.
    #[command(visible_alias = "ls")]
    List,
    /// Decompress and validate an image against a disk without changing the disk.
    #[command(visible_alias = "i")]
    Inspect {
        path: PathBuf,
        #[arg(long, value_name = "ID")]
        disk: String,
    },
    /// Overwrite an external disk, flush and verify; requires --yes and --confirm ID.
    #[command(visible_alias = "w")]
    Write {
        path: PathBuf,
        #[arg(long, value_name = "ID")]
        disk: String,
        /// Repeat the exact disk ID to authorize overwriting its data.
        #[arg(long, value_name = "ID")]
        confirm: Option<String>,
    },
}

impl DiskCommand {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::List => "disk list",
            Self::Inspect { .. } => "disk inspect",
            Self::Write { .. } => "disk write",
        }
    }

    fn preflight(&self, cli: &Cli) -> Result<(), NativeError> {
        if cli.device.is_some() {
            return Err(NativeError::invalid(
                "--device selects RockUSB/ADB targets; disk commands use --disk ID",
            ));
        }
        // Require consent before inspecting input files, enumerating disks,
        // creating a cache, or invoking any operating-system authorization.
        if let Self::Write { disk, confirm, .. } = self {
            if !cli.dry_run && (!cli.yes || confirm.as_deref() != Some(disk)) {
                return Err(NativeError::new(
                    "confirmation_required",
                    "Disk overwrite requires --yes and --confirm matching the exact --disk ID (or --dry-run)",
                ));
            }
        }
        match self {
            Self::List => {}
            Self::Inspect { path, disk } | Self::Write { path, disk, .. } => {
                if disk.trim().is_empty() {
                    return Err(NativeError::invalid("Disk ID must not be empty"));
                }
                super::input_file(path)?;
            }
        }
        Ok(())
    }
}

pub(super) fn help_template() -> StyledStr {
    super::subcommand_help_template(DiskCommand::augment_subcommands(clap::Command::new("disk")))
}

fn reserve_operation(
    service: &DiskService,
    cancelled: &AtomicBool,
) -> Result<DiskOperation, NativeError> {
    // Register the native token before checking the CLI flag. An earlier signal
    // is remembered by the flag; a later signal reaches this reserved token.
    let operation = service.reserve()?;
    if cancelled.load(Ordering::Acquire) {
        return Err(NativeError::new("cancelled", "Disk operation cancelled"));
    }
    Ok(operation)
}

pub(super) async fn execute(cli: &Cli, command: &DiskCommand) -> Result<Value, NativeError> {
    command.preflight(cli)?;
    let cache = cli
        .cache_dir
        .clone()
        .or_else(|| dirs::cache_dir().map(|path| path.join("rkdevtool")))
        .ok_or_else(|| NativeError::invalid("Cannot resolve cache directory; use --cache-dir"))?
        .join("disk");
    let service = DiskService::new(cache);
    let worker_service = service.clone();
    let command = command.clone();
    let mode = cli.progress;
    let interactive = matches!(mode, Progress::Auto) && !cli.json && io::stderr().is_terminal();
    let dry_run = cli.dry_run;
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker_cancelled = cancelled.clone();
    let output_error = Arc::new(Mutex::new(None));
    let worker_output_error = output_error.clone();
    let mut worker = tokio::task::spawn_blocking(move || {
        let check_cancelled = || {
            if worker_cancelled.load(Ordering::Acquire) {
                Err(NativeError::new("cancelled", "Disk operation cancelled"))
            } else {
                Ok(())
            }
        };
        check_cancelled()?;
        let progress = move |event: DiskEvent| {
            if let Err(error) = write_event_to(&mut io::stderr().lock(), &event, mode, interactive)
            {
                if let Ok(mut stored) = worker_output_error.lock() {
                    if stored.is_none() {
                        *stored = Some(error.to_string());
                    }
                }
            }
        };
        match command {
            DiskCommand::List => serde_json::to_value(worker_service.list()?)
                .map_err(|error| NativeError::invalid(error.to_string())),
            DiskCommand::Inspect { path, disk } | DiskCommand::Write { path, disk, .. }
                if dry_run =>
            {
                let operation = reserve_operation(&worker_service, &worker_cancelled)?;
                let prepared =
                    worker_service.prepare_reserved(operation, &path, &disk, &progress)?;
                Ok(json!({"dry_run":true, "prepared":prepared}))
            }
            DiskCommand::Inspect { path, disk } => {
                let operation = reserve_operation(&worker_service, &worker_cancelled)?;
                let prepared =
                    worker_service.prepare_reserved(operation, &path, &disk, &progress)?;
                serde_json::to_value(prepared)
                    .map_err(|error| NativeError::invalid(error.to_string()))
            }
            DiskCommand::Write { path, disk, .. } => {
                let operation = reserve_operation(&worker_service, &worker_cancelled)?;
                let prepared =
                    worker_service.prepare_reserved(operation, &path, &disk, &progress)?;
                let operation = reserve_operation(&worker_service, &worker_cancelled)?;
                worker_service.flash_reserved(operation, &prepared.plan_id, &disk, &progress)?;
                Ok(json!({"completed":true, "prepared":prepared}))
            }
        }
    });
    let result = tokio::select! {
        result = &mut worker => result,
        signal = tokio::signal::ctrl_c() => {
            if signal.is_ok() {
                cancelled.store(true, Ordering::Release);
                service.cancel();
            }
            // Cancellation is cooperative. Keep the process alive until the
            // helper has stopped and released the target's exclusive handle.
            worker.await
        }
    }
    .map_err(|error| NativeError::new("disk_task", error.to_string()))?;
    if interactive {
        eprintln!();
    }
    if let Some(error) = output_error
        .lock()
        .map_err(|_| NativeError::new("output", "Disk output state unavailable"))?
        .take()
    {
        return Err(NativeError::new(
            "output",
            format!("Write disk progress failed: {error}"),
        ));
    }
    result
}

fn write_event_to(
    output: &mut impl Write,
    event: &DiskEvent,
    mode: Progress,
    interactive: bool,
) -> io::Result<()> {
    if matches!(mode, Progress::Off) {
        return Ok(());
    }
    if matches!(mode, Progress::Jsonl) {
        serde_json::to_writer(&mut *output, event).map_err(io::Error::other)?;
        return writeln!(output);
    }
    let percentage = event
        .total
        .filter(|total| *total > 0)
        .map(|total| {
            format!(
                " ({}%)",
                (u128::from(event.completed) * 100 / u128::from(total)).min(100)
            )
        })
        .unwrap_or_default();
    if interactive {
        write!(
            output,
            "\r\x1b[2K[{}] {}{}",
            event.stage, event.message, percentage
        )?;
        output.flush()
    } else {
        writeln!(output, "[{}] {}{}", event.stage, event.message, percentage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, Parser};

    #[test]
    fn cancellation_before_reservation_releases_the_operation_without_starting_io() {
        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("not-created");
        let service = DiskService::new(cache.clone());
        let cancelled = AtomicBool::new(true);
        let error = reserve_operation(&service, &cancelled).err().unwrap();
        assert_eq!(error.code, "cancelled");
        assert!(!cache.exists());
        // The cancelled handoff must release its registration rather than
        // leave a permanently busy service.
        assert!(service.reserve().is_ok());
    }

    #[test]
    fn cancellation_after_reservation_stops_prepare_and_flash_before_target_access() {
        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("not-created");
        let service = DiskService::new(cache.clone());
        let cancelled = AtomicBool::new(false);
        let progress = |_: DiskEvent| panic!("Cancelled operation must not begin progress");
        let operation = reserve_operation(&service, &cancelled).unwrap();
        // This is the former race window: the caller has passed its flag
        // check, but has not yet entered the native method.
        cancelled.store(true, Ordering::Release);
        service.cancel();
        let error = service
            .prepare_reserved(
                operation,
                &directory.path().join("missing.img"),
                "missing-disk",
                &progress,
            )
            .unwrap_err();
        assert_eq!(error.code, "cancelled");
        assert!(!cache.exists());

        cancelled.store(false, Ordering::Release);
        let operation = reserve_operation(&service, &cancelled).unwrap();
        cancelled.store(true, Ordering::Release);
        service.cancel();
        let error = service
            .flash_reserved(operation, "missing-plan", "missing-disk", &progress)
            .unwrap_err();
        // Cancellation wins before even looking up a plan or requesting
        // administrator rights, so no target handle can be acquired.
        assert_eq!(error.code, "cancelled");
        assert!(!cache.exists());
        assert!(service.reserve().is_ok());
    }

    #[test]
    fn overwrite_consent_and_disk_identity_are_required_before_input_access() {
        for args in [
            vec![
                "rkdevtool-cli",
                "disk",
                "write",
                "missing.img",
                "--disk",
                "disk-id",
            ],
            vec![
                "rkdevtool-cli",
                "disk",
                "w",
                "missing.img",
                "--disk",
                "disk-id",
                "--yes",
            ],
            vec![
                "rkdevtool-cli",
                "dk",
                "w",
                "missing.img",
                "--disk",
                "disk-id",
                "--yes",
                "--confirm",
                "other",
            ],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            let super::super::Command::Disk { command } = &cli.command else {
                panic!("disk command expected")
            };
            assert_eq!(
                command.preflight(&cli).unwrap_err().code,
                "confirmation_required"
            );
        }
    }

    #[test]
    fn disk_targets_are_explicit_and_dry_run_skips_consent() {
        assert!(Cli::try_parse_from(["rkdevtool-cli", "disk", "inspect", "image.img"]).is_err());
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("image.img");
        std::fs::write(&path, [0; 512]).unwrap();
        let cli = Cli::try_parse_from([
            "rkdevtool-cli",
            "disk",
            "write",
            path.to_str().unwrap(),
            "--disk",
            "disk-id",
            "--dry-run",
        ])
        .unwrap();
        let super::super::Command::Disk { command } = &cli.command else {
            panic!("disk command expected")
        };
        assert!(command.preflight(&cli).is_ok());
        let cli =
            Cli::try_parse_from(["rkdevtool-cli", "--device", "usb-id", "disk", "ls"]).unwrap();
        let super::super::Command::Disk { command } = &cli.command else {
            panic!("disk command expected")
        };
        assert_eq!(command.preflight(&cli).unwrap_err().code, "invalid_input");
    }

    #[test]
    fn nested_help_lists_unique_visible_aliases_beside_commands() {
        let mut command = Cli::command();
        let disk = command.find_subcommand_mut("disk").unwrap();
        let help = disk.render_help().to_string();
        for label in ["list (ls)", "inspect (i)", "write (w)"] {
            assert!(help.contains(label));
        }
    }

    #[test]
    fn disk_progress_jsonl_is_machine_safe_and_plain_has_no_ansi() {
        let event = DiskEvent {
            stage: "write".into(),
            completed: u64::MAX,
            total: Some(u64::MAX),
            message: "Writing image".into(),
        };
        let mut output = Vec::new();
        write_event_to(&mut output, &event, Progress::Jsonl, false).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap()["stage"],
            "write"
        );
        assert_eq!(output.iter().filter(|byte| **byte == b'\n').count(), 1);
        output.clear();
        write_event_to(&mut output, &event, Progress::Plain, false).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "[write] Writing image (100%)\n"
        );
    }
}
