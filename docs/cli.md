# Command-line interface

The CLI uses the same native service and portable flash engine as the desktop
application. Building it does not require Tauri or a system webview.

## Standalone downloads

Download `rkdevtool-cli_<version>_<target>.tar.gz` from
[Releases](https://github.com/hiifong/rkdevtool/releases). Each archive contains
`rkdevtool-cli` and `rkdevtool-mcp` (`.exe` on Windows).

| Platform            | Target                      |
| ------------------- | --------------------------- |
| macOS Apple Silicon | `aarch64-apple-darwin`      |
| macOS Intel         | `x86_64-apple-darwin`       |
| Windows x64         | `x86_64-pc-windows-msvc`    |
| Linux x64           | `x86_64-unknown-linux-gnu`  |
| Linux ARM64         | `aarch64-unknown-linux-gnu` |

For example, `rkdevtool-cli_0.17.0-beta4_aarch64-apple-darwin.tar.gz` is the
Apple Silicon archive for version `0.17.0-beta4`. The version is read from the
Rust CLI package during packaging.

The Linux ARM64 archive is `rkdevtool-cli_<version>_aarch64-unknown-linux-gnu.tar.gz`
and includes native ARM64 CLI and MCP executables. Linux binaries are built on
Ubuntu 22.04 for both architectures. CLI/MCP need no desktop or WebKit packages;
USB permissions still require the [udev rules](../README.md#development).

### macOS signing and Gatekeeper

macOS tag builds sign both standalone executables with Developer ID Application,
Hardened Runtime and a secure timestamp, then require Apple notarization before
packaging them. Both Apple Silicon and Intel archives follow this process; branch
artifacts are signed but are not notarized.

Standalone executables cannot have a notarization ticket stapled to them, so
Gatekeeper may need an internet connection to verify their tickets on first use.
See [Apple's notarization workflow](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow).

The original `v0.17.0-beta1` standalone macOS archives only have compiler-generated
ad-hoc signatures and can be blocked before the CLI starts. They need to be
replaced by signed and notarized builds. If you have the signed and notarized
desktop release installed, you can use its bundled CLI in the meantime:

```sh
/Applications/rkdevtool.app/Contents/MacOS/rkdevtool-cli --help
```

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
# On an ARM64 Linux host:
npm run bundle:desktop -- --target aarch64-unknown-linux-gnu
```

The wrapper compiles the CLI for the same Rust target and passes
`tauri.bundle.conf.json` to Tauri. The universal macOS target requires both
`aarch64-apple-darwin` and `x86_64-apple-darwin` Rust targets and combines them with
`lipo`. Ordinary desktop development and Cargo checks do not need a prebuilt CLI.
Linux ARM64 builds automatically select `tauri.linux-arm64.conf.json`, include
the ARM64 CLI, and produce `.deb` and `.AppImage` packages. All architectures use
the same Rust RockUSB implementation; official `upgrade_tool` binaries are not
required or bundled.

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

An SSFW package contains firmware for multiple storage devices. `upgrade` writes
only the unique member matching the selected storage; it never iterates across
media. If the members do not share the same RAM Loader, extract the package
and choose the intended firmware or start its matching Loader first. A Loader
CRC failure or a package checksum mismatch stops the operation. Check the
source file before retrying; `--verify` additionally reads back written data.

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

| Command             | Short alias | Purpose                          |
| ------------------- | ----------- | -------------------------------- |
| `list-devices`      | `ld`        | List connected devices           |
| `info`              | `i`         | Read device information          |
| `partition-list`    | `ppt`       | Read GPT/parameter partitions    |
| `chip-info`         | `rci`       | Read chip information            |
| `flash-id`          | `rid`       | Read flash ID                    |
| `flash-info`        | `rfi`       | Read flash geometry              |
| `capability`        | `rcb`       | Read protocol capabilities       |
| `secure-mode`       | `rsm`       | Detect secure mode in Maskrom    |
| `clear-serial`      | `cs`        | Clear the stored serial number   |
| `export-serial-log` | `rcl`       | Export the Loader's serial log   |
| `switch-usb3`       | `su3`       | Request USB3 re-enumeration      |
| `test-device`       | `td`        | Test readiness                   |
| `storage`           | `st`        | Read selected storage            |
| `switch-storage`    | `ss`        | Select storage                   |
| `download-boot`     | `db`        | Start RAM Loader                 |
| `write-image`       | `wl`        | Write one image                  |
| `upgrade`           | `uf`        | Upgrade RKFW/RKAF or SSFW member |
| `download-image`    | `di`        | Write configured image rows      |
| `erase-sectors`     | `el`        | Erase an explicit sector range   |
| `erase-flash`       | `ef`        | Erase whole storage              |
| `erase`             | `e`         | Erase a named partition          |
| `export-image`      | `rl`        | Export device data               |
| `reboot`            | `rd`        | Reset the board                  |
| `maskrom`           | `mr`        | Enter Maskrom                    |
| `firmware-info`     | `fi`        | Inspect a local package          |
| `extract-firmware`  | `xf`        | Extract a local package          |
| `disk`              | `dk`        | Inspect and write external disks |

Erase commands require `--yes`, except during `--dry-run`. Sector arguments use
512-byte sectors and accept decimal or an explicit `0x` hexadecimal prefix.
`write-image` requires exactly one of `--partition NAME` or `--address SECTOR`.
`clear-serial` requires `--yes`. Secure-mode detection requires Maskrom; serial
clearing and log export require a compatible Loader. USB3 switching needs ROM
or Loader support and a compatible USB3 cable and port. The native adapter
follows the exact generated marker and original VID/PID/mode, keeps the old
device lock, acquires the new identity's lock, and confirms SuperSpeed before
reporting success. Rediscover devices afterwards because the opaque ID can
change with USB topology.
The USB3 reconnect wait has a 30-second deadline. Native USB3 requests on macOS
and Linux also have a separate 30-second command deadline. The official Windows
driver uses synchronous I/O; cancellation is acknowledged after the current
driver call returns, then at the next operation boundary.

## Disk Flasher

The `disk` command uses host-attached external whole disks rather than a RockUSB or ADB
device. Targets include SD cards, eMMC modules connected through USB readers,
and external SSDs. The reader must expose the medium as a whole disk. It supports
complete raw disk images, Rockchip RKFW/RKAF `update.img`
packages with a compatible block-storage layout, Android sparse images, and
compressed images (`.img.xz`, `.img.gz`, `.img.bz2`, `.img.zst`, or a ZIP containing
one `.img`). The same implementation serves the desktop Disk Flasher page,
which appears before ADB tools. Browser editions cannot open host physical disks.

```sh
rkdevtool-cli disk list --json
rkdevtool-cli disk inspect armbian.img.xz --disk /dev/disk4 --json
rkdevtool-cli disk write armbian.img.xz --disk /dev/disk4 --dry-run --json
rkdevtool-cli disk write armbian.img.xz --disk /dev/disk4 --confirm /dev/disk4 --yes
rkdevtool-cli dk w update.img --disk /dev/sdb --confirm /dev/sdb --yes --progress=jsonl
```

Use the exact ID from `disk list`; IDs differ by operating system. `--disk` is
required and independent of `--device`, which is rejected for disk commands.
`disk write` requires both `--yes` and an exact `--confirm ID`, before preparing
or enumerating a target. A dry run prepares the image and validates capacity
without changing disk data; decompression can create a temporary cache file.

Nested aliases are `list (ls)`, `inspect (i)` and `write (w)`. Preparation lists
the target, format, byte counts and compatibility warnings. Writing requests
system authorization, unmounts the disk, writes aligned ranges, flushes them, and
reads them back for verification. System and internal disks are protected.
Ctrl-C requests cancellation at a chunk boundary; interrupted media may be
incomplete. Safely eject completed media before removing it.

Compressed input is staged in the application cache and cleaned when the
operation exits. Use `--cache-dir /path/on/a/larger/disk` when the default
location has insufficient space; neither source nor cache can reside on the
selected target. See [Disk flashing](disk.md) for format limits,
authorization and boot-media compatibility.

```sh
rkdevtool-cli --device DEVICE_ID wl boot.img --partition boot --verify
rkdevtool-cli --device DEVICE_ID wl image.bin --address 0x4000 --no-reboot
rkdevtool-cli --device DEVICE_ID e --partition userdata --yes
rkdevtool-cli fi update.img --json
rkdevtool-cli xf update.img ./unpacked
```

```sh
rkdevtool-cli --device DEVICE_ID rsm --json
rkdevtool-cli --device DEVICE_ID rcl ./serial-console.log --progress=jsonl
rkdevtool-cli --device DEVICE_ID cs --yes
rkdevtool-cli --device DEVICE_ID su3 --json
```

Secure-mode detection reads the status without programming eFuses. Serial
clearing changes the vendor serial item without erasing partitions or rebooting.
Serial-log export preserves the device's log bytes in a new local file; existing
files are not overwritten. Unsupported capabilities return an error without
falling back to an external program.

Download configuration mirrors the desktop form. Row addresses are hexadecimal,
matching the desktop address fields, and empty storage inherits the Loader row's
storage or the storage selected when the operation starts.
In named mode, a `parameter` row installs the table from `parameter.txt` before
other rows on that storage, regardless of row order. GPT inputs produce both
GPT copies; legacy inputs use the reserved parameter slots. Rows targeting
other media do not inherit that table. The same table installation is available
with `write-image parameter.txt --partition parameter`. Neither `--address` nor
`force_by_address` interprets the file as a partition table.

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
