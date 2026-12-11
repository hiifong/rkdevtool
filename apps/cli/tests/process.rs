use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use rkdevtool_formats::rkaf::{RkafHeader, UPDATE_HEADER_SIZE};
use serde_json::Value;

fn run(arguments: &[&str]) -> Output {
    run_binary(Path::new(env!("CARGO_BIN_EXE_rkdevtool-cli")), arguments)
}

fn run_binary(binary: &Path, arguments: &[&str]) -> Output {
    Command::new(binary)
        .args(arguments)
        .env("NO_COLOR", "1")
        .output()
        .expect("CLI process runs")
}

fn json(output: &Output) -> Value {
    assert_eq!(
        output.stdout.iter().filter(|byte| **byte == b'\n').count(),
        1,
        "exactly one JSON result: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    serde_json::from_slice(&output.stdout).expect("stdout is JSON")
}

fn firmware(path: &Path) {
    let mut header = RkafHeader::default();
    header.num_parts = 1;
    header.version = 0x010203;
    header.model[..6].copy_from_slice(b"RKTEST");
    let member = &mut header.parts[0];
    member.name[..4].copy_from_slice(b"boot");
    member.full_path[..8].copy_from_slice(b"boot.img");
    member.part_offset = UPDATE_HEADER_SIZE as u32;
    member.part_byte_count = 512;
    member.padded_size = 1;
    member.flash_offset = 0x4000;
    let mut data = vec![0; 4096];
    header.length = data.len() as u32;
    data[..UPDATE_HEADER_SIZE].copy_from_slice(&header.encode().unwrap());
    data[UPDATE_HEADER_SIZE..UPDATE_HEADER_SIZE + 512].fill(0x5a);
    data.extend_from_slice(&[0; 4]);
    fs::write(path, data).unwrap();
}

#[test]
fn json_argument_failure_is_structured_and_uses_exit_two() {
    let output = run(&["--json", "wl", "image.img"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stderr.is_empty());
    let value = json(&output);
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "invalid_arguments");
    assert!(value["command"].is_null());
    assert!(value["error"]["message"]
        .as_str()
        .unwrap()
        .contains("--partition"));
}

#[test]
fn human_argument_failure_keeps_stdout_clean() {
    let output = run(&["wl", "image.img"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Usage:"));
}

#[test]
fn erase_consent_is_checked_before_usb_access() {
    let output = run(&["ef", "--json", "--progress=jsonl"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    let value = json(&output);
    assert_eq!(value["command"], "erase-flash");
    assert_eq!(value["error"]["code"], "confirmation_required");
}

#[test]
fn disk_overwrite_requires_consent_and_exact_confirmation_before_target_access() {
    for arguments in [
        vec![
            "disk",
            "write",
            "missing.img",
            "--disk",
            "test-disk",
            "--json",
        ],
        vec![
            "dk",
            "w",
            "missing.img",
            "--disk",
            "test-disk",
            "--yes",
            "--confirm",
            "other-disk",
            "--json",
        ],
    ] {
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stderr.is_empty());
        let value = json(&output);
        assert_eq!(value["command"], "disk write");
        assert_eq!(value["error"]["code"], "confirmation_required");
    }
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing.img");
    let output = run(&[
        "disk",
        "write",
        missing.to_str().unwrap(),
        "--disk",
        "test-disk",
        "--yes",
        "--confirm",
        "test-disk",
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    assert_eq!(json(&output)["error"]["code"], "invalid_input");
}

#[test]
fn disk_help_preserves_nested_canonical_names_and_target_namespace() {
    let output = run(&["dk", "i", "--help"]);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert!(String::from_utf8(output.stdout)
        .unwrap()
        .contains("disk inspect"));
    let output = run(&["disk", "--help"]);
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    for label in ["list (ls)", "inspect (i)", "write (w)"] {
        assert!(help.contains(label));
    }
    let output = run(&["--device", "usb-board", "disk", "list", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    assert_eq!(json(&output)["error"]["code"], "invalid_input");
}

#[test]
fn missing_input_is_an_operation_failure_with_json_output() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing.img");
    let output = run(&["fi", missing.to_str().unwrap(), "--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    assert_eq!(json(&output)["error"]["code"], "invalid_input");
}

#[test]
fn inspect_and_extract_dry_run_do_not_create_outputs() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("update.img");
    let destination = directory.path().join("extracted");
    firmware(&input);
    let info = run(&["fi", input.to_str().unwrap(), "--json", "--progress=jsonl"]);
    assert!(info.status.success());
    assert!(info.stderr.is_empty());
    let info = json(&info);
    assert_eq!(info["command"], "firmware-info");
    assert_eq!(info["data"]["info"]["firmware_version"], "1.2.3");
    assert_eq!(info["data"]["entries"][0]["name"], "boot");
    let preview = run(&[
        "xf",
        input.to_str().unwrap(),
        destination.to_str().unwrap(),
        "--dry-run",
        "--json",
    ]);
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stdout)
    );
    assert!(preview.stderr.is_empty());
    assert_eq!(json(&preview)["data"]["dry_run"], true);
    assert!(!destination.exists());
    let extracted = run(&[
        "xf",
        input.to_str().unwrap(),
        destination.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        extracted.status.success(),
        "{}",
        String::from_utf8_lossy(&extracted.stdout)
    );
    assert_eq!(json(&extracted)["ok"], true);
    assert_eq!(
        fs::read(destination.join("boot.img")).unwrap(),
        vec![0x5a; 512]
    );
    assert!(destination.join("partition-metadata.txt").is_file());
    let repeat = run(&[
        "xf",
        input.to_str().unwrap(),
        destination.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(repeat.status.code(), Some(1));
    assert_eq!(json(&repeat)["ok"], false);
    assert_eq!(
        fs::read(destination.join("boot.img")).unwrap(),
        vec![0x5a; 512]
    );
}

#[test]
fn help_has_visible_aliases_and_version_uses_workspace_version() {
    let help = run(&["--help"]);
    assert!(help.status.success());
    assert!(help.stderr.is_empty());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.lines().any(|line| {
        line.trim_start().starts_with("upgrade (uf)")
            && line.find("(uf)") < line.find("Upgrade a complete")
    }));
    assert!(help.lines().any(|line| {
        line.trim_start().starts_with("partition-list (ppt)")
            && line.find("(ppt)") < line.find("Read the current")
    }));
    assert!(help.contains("list-devices (ld, devices)"));
    assert!(!help.contains("[alias"));
    assert!(!help.contains('\u{1b}'));
    let version = run(&["--version"]);
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8(version.stdout).unwrap().trim(),
        concat!("rkdevtool-cli ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn alias_help_keeps_canonical_command_usage() {
    assert_canonical_alias_help(Path::new(env!("CARGO_BIN_EXE_rkdevtool-cli")));
    let output = run(&["help"]);
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout)
        .unwrap()
        .contains("upgrade (uf)"));
}

#[test]
fn alias_help_preserves_canonical_commands_with_an_exe_suffix() {
    let source = Path::new(env!("CARGO_BIN_EXE_rkdevtool-cli"));
    let directory = tempfile::tempdir_in(source.parent().unwrap()).unwrap();
    let executable = directory.path().join("rkdevtool-cli.exe");
    // A hard link avoids opening the executable for writing while other tests
    // spawn processes, which can cause ETXTBSY on Linux after a concurrent fork.
    fs::hard_link(source, &executable).unwrap();
    assert_canonical_alias_help(&executable);
}

fn assert_canonical_alias_help(binary: &Path) {
    let executable_name = binary.file_name().unwrap().to_string_lossy();
    for (alias, canonical) in [
        ("uf", "upgrade"),
        ("ppt", "partition-list"),
        ("rsm", "secure-mode"),
        ("cs", "clear-serial"),
        ("rcl", "export-serial-log"),
        ("su3", "switch-usb3"),
    ] {
        let output = run_binary(binary, &[alias, "--help"]);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(
            help.contains(&format!("Usage: {executable_name} {canonical}")),
            "Alias {alias} did not show the canonical command {canonical}:\n{help}"
        );
        assert!(!help.contains('\u{1b}'));
    }
}

#[test]
fn clearing_serial_requires_consent_before_usb_access() {
    let output = run(&["cs", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    let response = json(&output);
    assert_eq!(response["command"], "clear-serial");
    assert_eq!(response["error"]["code"], "confirmation_required");
}

#[test]
fn adb_help_shows_nested_aliases_beside_commands() {
    let output = run(&["ad", "--help"]);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let help = String::from_utf8(output.stdout).unwrap();
    for label in [
        "devices (ld)",
        "info (i)",
        "shell (sh)",
        "ls (l)",
        "push (up)",
        "pull (dl)",
        "screenshot (sc)",
        "reboot (rd)",
    ] {
        assert!(help.contains(label), "Missing {label}: {help}");
    }
    assert!(!help.contains("[alias"));
    assert!(!help.contains('\u{1b}'));
    let output = run(&["ad", "sc", "--help"]);
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("adb screenshot"));
}

#[test]
fn adb_dry_run_validates_without_usb_or_output_files() {
    let directory = tempfile::tempdir().unwrap();
    let destination = directory.path().join("screen.png");
    let output = run(&[
        "--json",
        "--dry-run",
        "--progress=jsonl",
        "ad",
        "sc",
        destination.to_str().unwrap(),
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(output.stderr.is_empty());
    let value = json(&output);
    assert_eq!(value["command"], "adb screenshot");
    assert_eq!(value["data"]["dry_run"], true);
    assert_eq!(value["data"]["request"]["operation"], "screenshot");
    assert!(value["data"]["request"]["device_id"].is_null());
    assert!(!destination.exists());
    let output = run(&[
        "--json",
        "--dry-run",
        "--device",
        "usb:1:2",
        "adb",
        "sh",
        "echo hello; exit 7",
    ]);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let value = json(&output);
    assert_eq!(value["data"]["request"]["device_id"], "usb:1:2");
    assert_eq!(value["data"]["request"]["command"], "echo hello; exit 7");
}

#[test]
fn adb_rejects_directory_upload_and_existing_outputs_before_usb() {
    let directory = tempfile::tempdir().unwrap();
    let existing = directory.path().join("existing.png");
    fs::write(&existing, b"preserve").unwrap();
    let invalid = [
        vec![
            "adb",
            "push",
            directory.path().to_str().unwrap(),
            "/data/local/tmp/upload",
            "--json",
        ],
        vec![
            "adb",
            "pull",
            "/data/local/tmp/input",
            existing.to_str().unwrap(),
            "--json",
        ],
        vec!["adb", "screenshot", existing.to_str().unwrap(), "--json"],
        vec!["adb", "ls", "relative/path", "--json"],
        vec!["adb", "ls", "/data/local/tmp/bad\npath", "--json"],
        vec!["--json", "adb", "shell", "  "],
    ];
    for arguments in invalid {
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stderr.is_empty());
        assert_eq!(json(&output)["error"]["code"], "invalid_input");
    }
    assert_eq!(fs::read(existing).unwrap(), b"preserve");
}

#[test]
fn adb_supports_empty_file_upload_and_standard_reboot_targets_in_dry_run() {
    let directory = tempfile::tempdir().unwrap();
    let empty = directory.path().join("empty");
    fs::write(&empty, b"").unwrap();
    let output = run(&[
        "adb",
        "up",
        empty.to_str().unwrap(),
        "/data/local/tmp/empty",
        "--json",
        "--dry-run",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(json(&output)["data"]["request"]["operation"], "push");
    for target in ["system", "recovery", "bootloader"] {
        let output = run(&["adb", "rd", target, "--json", "--dry-run"]);
        assert!(output.status.success());
        assert_eq!(json(&output)["data"]["request"]["target"], target);
    }
    let output = run(&["adb", "rd", "maskrom", "--json"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(json(&output)["error"]["code"], "invalid_arguments");
}
