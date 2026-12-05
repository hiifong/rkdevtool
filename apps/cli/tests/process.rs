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
    let directory = tempfile::tempdir().unwrap();
    let executable = directory.path().join("rkdevtool-cli.exe");
    fs::copy(env!("CARGO_BIN_EXE_rkdevtool-cli"), &executable).unwrap();
    assert_canonical_alias_help(&executable);
}

fn assert_canonical_alias_help(binary: &Path) {
    let executable_name = binary.file_name().unwrap().to_string_lossy();
    for (alias, canonical) in [("uf", "upgrade"), ("ppt", "partition-list")] {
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
