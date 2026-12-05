# Command-line interface

The CLI uses the same native service and portable flash engine as the desktop
application. Building it does not require Tauri or a system webview.

## Standalone downloads

Download `rkdevtool-cli-<target>.tar.gz` from
[Releases](https://github.com/hiifong/rkdevtool/releases). Each archive contains
`rkdevtool-cli` and `rkdevtool-mcp` (`.exe` on Windows).

| Platform            | Target                     |
| ------------------- | -------------------------- |
| macOS Apple Silicon | `aarch64-apple-darwin`     |
| macOS Intel         | `x86_64-apple-darwin`      |
| Windows x64         | `x86_64-pc-windows-msvc`   |
| Linux x64           | `x86_64-unknown-linux-gnu` |

## Build from source

```sh
cargo run -p rkdevtool-cli -- --help
cargo run -p rkdevtool-cli -- ld --json
cargo build --release -p rkdevtool-cli
```

The executable is `target/release/rkdevtool-cli` (`.exe` on Windows). Help follows
Cargo's terminal color conventions and respects `NO_COLOR`. Aliases appear next
to command names, for example `upgrade (uf)`, before their descriptions.

## Desktop distribution

Desktop installers include the CLI as well as the graphical application:

- macOS: `rkdevtool.app/Contents/MacOS/rkdevtool-cli` (universal ARM64/x86-64).
- Linux: `/usr/bin/rkdevtool-cli` for the Debian package; AppImage includes it
  alongside the application in `usr/bin`.
- Windows: `rkdevtool-cli.exe` in the application installation directory.

The desktop installer does not change your shell's `PATH`. Run the executable by
its installed path, or use the standalone CLI archive from the same release.

Build a desktop installer with its matching CLI from the repository root:

```sh
npm run bundle:desktop
npm run bundle:desktop -- --target universal-apple-darwin
```

The wrapper compiles the CLI for the same Rust target and passes
`tauri.bundle.conf.json` to Tauri. The universal macOS target requires both
`aarch64-apple-darwin` and `x86_64-apple-darwin` Rust targets and combines them with
`lipo`. Ordinary desktop development and Cargo checks do not need a prebuilt CLI.

## Target selection and progress

Use the exact opaque ID returned by `list-devices`. With multiple boards, an
explicit `--device ID` is required. A missing selected board is an error; the CLI
does not fall back to another device.

```sh
rkdevtool-cli --device DEVICE_ID info --json
rkdevtool-cli --device DEVICE_ID db MiniLoaderAll.bin
rkdevtool-cli --device DEVICE_ID ppt
rkdevtool-cli --device DEVICE_ID uf update.img --dry-run --json
rkdevtool-cli --device DEVICE_ID uf update.img --verify --json --progress=jsonl
```

`download-boot` accepts a matching Loader file or an RKFW/RKAF firmware package;
for a package it reads the embedded Loader with a 32 MiB limit. It downloads
Loader into RAM and does not install a persistent
IDBlock or reset the board. Firmware upgrades install the firmware's persistent
boot data, write the partitions, and reboot on success unless `--no-reboot` is
specified. A failed or cancelled operation does not claim success or reboot.

`--dry-run` performs read-only preparation. If the board still needs RAM Loader,
the result reports `needs_loader`; it does not download it. Preparation against a
different storage similarly reports that an explicit storage selection is needed.

`--json` emits one final result on stdout, with `ok`, `command`, and either `data`
or `error` (`code`, `message`). Progress always goes to stderr. Choose
`--progress=jsonl` for structured events, `plain` for lines, or `off` to silence
progress. Interactive progress uses the terminal only in automatic mode. Errors
have a nonzero exit status. Ctrl-C requests cancellation and waits for the actual
operation outcome at a safe transfer boundary.

## Commands

| Command            | Short alias | Purpose                        |
| ------------------ | ----------- | ------------------------------ |
| `list-devices`     | `ld`        | List connected devices         |
| `info`             | `i`         | Read device information        |
| `partition-list`   | `ppt`       | Read GPT/parameter partitions  |
| `chip-info`        | `rci`       | Read chip information          |
| `flash-id`         | `rid`       | Read flash ID                  |
| `flash-info`       | `rfi`       | Read flash geometry            |
| `capability`       | `rcb`       | Read protocol capabilities     |
| `test-device`      | `td`        | Test readiness                 |
| `storage`          | `st`        | Read selected storage          |
| `switch-storage`   | `ss`        | Select storage                 |
| `download-boot`    | `db`        | Start RAM Loader               |
| `write-image`      | `wl`        | Write one image                |
| `upgrade`          | `uf`        | Upgrade an RKFW/RKAF package   |
| `download-image`   | `di`        | Write configured image rows    |
| `erase-sectors`    | `el`        | Erase an explicit sector range |
| `erase-flash`      | `ef`        | Erase whole storage            |
| `erase`            | `e`         | Erase a named partition        |
| `export-image`     | `rl`        | Export device data             |
| `reboot`           | `rd`        | Reset the board                |
| `maskrom`          | `mr`        | Enter Maskrom                  |
| `firmware-info`    | `fi`        | Inspect a local package        |
| `extract-firmware` | `xf`        | Extract a local package        |

Erase commands require `--yes`, except during `--dry-run`. Sector arguments use
512-byte sectors and accept decimal or an explicit `0x` hexadecimal prefix.
`write-image` requires exactly one of `--partition NAME` or `--address SECTOR`.

```sh
rkdevtool-cli --device DEVICE_ID wl boot.img --partition boot --verify
rkdevtool-cli --device DEVICE_ID wl image.bin --address 0x4000 --no-reboot
rkdevtool-cli --device DEVICE_ID e --partition userdata --yes
rkdevtool-cli fi update.img --json
rkdevtool-cli xf update.img ./unpacked
```

Download configuration mirrors the desktop form. Row addresses are hexadecimal,
matching the desktop address fields, and empty storage inherits the Loader row's
storage or the storage selected when the operation starts.

```json
{
  "force_by_address": false,
  "rows": [
    {
      "enabled": true,
      "storage": "EMMC",
      "address": "",
      "name": "Loader",
      "path": "/images/MiniLoaderAll.bin"
    },
    {
      "enabled": true,
      "storage": "",
      "address": "00004000",
      "name": "uboot",
      "path": "/images/uboot.img"
    }
  ]
}
```

```sh
rkdevtool-cli --device DEVICE_ID di --config images.json --verify
```

Storage names and indices preserve the desktop numbering: FLASH=1, EMMC=2,
SD=3, SD1=4, SPINOR=5, SPINAND=6, RAM=7, USB=8, SATA=9, PCIE=10. SPI names select
the MTD block interface; explicit raw access uses `RAW-SPI-NOR` / `RAW-SPI-NAND`.
Native device locks prevent independent CLI, desktop and MCP processes from
operating on the same target simultaneously.
