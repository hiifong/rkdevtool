# RKDevTool workspace architecture

The workspace separates portable firmware algorithms, application use cases,
platform services, and user-facing adapters. The same validated flash engine is
used by CLI, desktop, browser WASM, and MCP.

All RockUSB operations, including serial clearing, Maskrom secure-mode queries,
Loader serial-log export and USB3 switching, run through Rust. There is no
official-tool subprocess fallback. USB3 uses a one-use serial marker for exact
reconnection; WebUSB can reopen an already authorized matching identity but
cannot report the negotiated link speed.
Protocol evidence, wire layouts and reconnect rules are documented in
[RockUSB maintenance protocol](rockusb-maintenance.md).

## Packages

| Package                  | Responsibility                                                                                                      |
| ------------------------ | ------------------------------------------------------------------------------------------------------------------- |
| `rkdevtool-rockfile`     | Rockchip boot file headers and Loader entries                                                                       |
| `rkdevtool-rockusb`      | RockUSB protocol primitives with optional native USB transports                                                     |
| `rkdevtool-rockusb-mock` | Simulated RockUSB device and transport for protocol tests                                                           |
| `rkdevtool-formats`      | Bounded random-access sources, RKFW/RKAF indexing, Loader/IDBlock/ECC, parameter/GPT and Android sparse formats     |
| `rkdevtool-core`         | Device sessions, complete preflight, source/target-bound flash plans, execution, cancellation and structured events |
| `rkdevtool-native`       | OS USB transports, official Windows driver, files, cache, device locks and task services                            |
| `rkdevtool-adb`          | Native direct-USB ADB, persistent authorization keys, bounded operation events and terminable worker services       |
| `rkdevtool-cli`          | Arguments, short aliases, terminal/JSON/JSONL output and exit codes                                                 |
| `rkdevtool-tauri`        | Desktop lifecycle, IPC, device snapshots and event forwarding                                                       |
| `rkdevtool-wasm`         | WebUSB, browser file sources/sinks, local futures and JavaScript bindings                                           |
| `rkdevtool-mcp`          | MCP tools, stdio and Streamable HTTP, progress, task access and execution policy                                    |

The Rust dependency direction is:

```text
CLI / Tauri / MCP -> native -> core -> formats
Web UI -> WASM -------------> core -> formats
CLI / Tauri -> adb -> adb_client (USB)
Web UI -> browser ADB adapter -> WebUSB
```

The three private Git submodules under `crates/` are workspace members. Their
directory, repository and Cargo package names match. `rkdevtool-formats` and
`rkdevtool-core` use `rkdevtool-rockfile`. Native and browser transports share
`rkdevtool-rockusb`, but only the native adapter enables its native backends.
`rkdevtool-rockusb-mock` is a development dependency of the protocol crate.
Run `git submodule update --init --recursive` before using Cargo. When changing
a submodule, push its commit before updating the parent repository's gitlink.

ADB is an independent capability. Native hosts use `adb_client` with direct USB
or an existing loopback ADB server, and isolate blocking operations in a child
of the current executable. Server selection binds the transport ID, serial and
USB path; unambiguous serials can match a still-present direct USB target. The
parent owns deadlines, cancellation, output staging and child cleanup. Browser
ADB uses the Tango WebUSB libraries; native ADB dependencies never enter the
portable firmware or WASM crates. The shared client contract and Vue ADB page
cover device selection, streamed shell output, remote file browsing, push/pull,
PNG screenshots and standard Android reboot targets. ADB selection never changes
the RockUSB target. Authorization keys persist per host; no ADB server is required
or automatically started. Web and server connections multiplex one terminal and
one ordinary operation with independent cancellation; direct USB retains exclusive
worker ownership. GUI screenshots are captured before local preview/editing and
saved only after a destination is chosen.

## Portable boundary

Production code in formats/core must not depend on Tauri, Clap, Tokio, `nusb`,
Windows APIs, `web-sys`, `std::fs`, native file paths or process execution.
`ByteSource` provides a `u64` length and asynchronous bounded `read_at`; hosts
provide a file or Blob implementation. Only bounded metadata/Loader regions are
materialized; partition data stays streamed. Source indexes use 64-bit offsets,
including RKAF/RKFW fields that wrap beyond 4 GiB.

`DeviceIo` and `ByteSink` are host ports. Native futures retain `Send` bounds;
WASM futures are local. No JavaScript object is given an unsafe `Send` impl.
The core does not create an executor, sleep a thread or open a USB device.

Host-attached disk flashing is a separate capability with independent target
selection. The portable disk planner produces checked source, inline metadata
and fill ranges for raw, sparse and Rockchip packages. Native adapters own
compressed-image staging, physical-disk discovery, mount protection, exclusive
handles and read-back verification. CLI and desktop share this service; the Web
client does not expose it because browsers cannot open host raw block devices.
Every physical-disk write requires OS authorization, and the GUI stays
unprivileged. On macOS, the ordinary user process first unmounts the whole target
with `diskutil` and rechecks its identity and capacity. It then invokes the system
`authopen` utility to obtain the selected raw disk's file descriptor using exactly
`O_RDWR | O_EXLOCK`, without creating or truncating a file. Source-image reading,
Rust disk writing and read-back verification remain in that ordinary process.
Linux and Windows use a short-lived privileged instance of the bundled executable,
authorized through `pkexec` / Polkit or UAC and connected over an authenticated
private task channel. No platform installs an additional background service.
System/internal media, source-bearing media and changed targets are rejected
before opening a writer.

Disk preparation scans the source once to record its full SHA-256 and bounded
1 MiB block digests. Writing checks each source block before using that same
buffer, and records digests of the actual target ranges. Read-back verification
hashes only the target disk, avoiding further whole-source scans. Linux/Windows
workers additionally rebuild and bind the prepared source digest across the
privilege boundary. macOS raw-disk synchronization uses
`DKIOCSYNCHRONIZECACHE`. Linux follows `fsync` with `BLKFLSBUF` to invalidate
the selected block device's page cache before read-back. A failed cache flush
or invalidation prevents successful completion.

## Flash lifecycle

```text
inspect input -> bind target -> explicitly start RAM Loader if needed
  -> read geometry/storage -> validate all image ranges and sparse chunks
  -> produce ValidatedFlashPlan -> verify unchanged input and target
  -> IDBlock/GPT/erase/image writes -> optional readback -> optional reboot
```

RAM Loader download is a device write, even though it does not persist a firmware
image. A read-only preflight returns `needs_loader` rather than starting it.
An opaque plan ID binds validated resources and options; it is not permission to
write. The caller's execution policy remains a separate decision.

Each session owns one connection and operations require its exclusive use.
Native hosts also coordinate separate processes through device-specific locks.
Cancellation is observed at defined block boundaries. A failed or disconnected
operation is reported with its actual stage; it is not silently replayed.

Native flash operations read indexed regions directly from the source package,
so upgrading does not create a second firmware-sized temporary copy. Explicit
extraction remains a separate file operation and preserves `BOOT`,
`embedded-update.img`, member images and `partition-metadata.txt` for RKFW input.
Existing output files are not overwritten. CLI and MCP RAM Loader downloads can
read a matching standalone Loader or its bounded region in a firmware package.

Preparing a flash plan hashes the complete input; execution rechecks that hash
before writing. Both passes stream actual byte progress as separate `hash_source`
and `check_source` stages. The preflight summary appears only after validation
finishes, and a failed or cancelled source check does not report completion.
Hashing uses bounded buffers and throttled progress events. Development builds
optimize SHA-256 so integrity checks remain practical for large firmware files.

## Frontend boundary

`packages/ui` contains shared Vue pages, forms, state, translations and components.
It calls an injected `AppClient` and `PlatformServices` from `packages/client`.
The desktop and web entry points provide these implementations. Shared UI code
must not import Tauri plugins or call WebUSB directly.

Device snapshots carry the selected ID and an ordered revision. The backend is
authoritative; temporary disappearance does not select a different board, and
older events cannot overwrite a newer selection. Local request state and device
busy state are distinct. A skipped request cannot be reported as a success.

Browser inputs are resource references backed by real File/Blob handles. A saved
filename does not restore file access after a browser reload. Unsupported host
capabilities are exposed explicitly instead of providing a misleading fallback.

The browser adapter runs the WASM engine in a dedicated Worker. The page owns
USB authorization, physical-device identity, the origin-wide lock and output
streams; it exposes only fixed USB methods and acknowledged sink writes over
RPC. File/Blob handles are cloned and USB chunks transfer owned buffers.
Progress and results share one ordered channel, while cancellation can interrupt
an operation waiting on I/O. Session disposal completes before the page releases
USB. A Worker crash fails pending work and never replays a write.

## Agent interface

MCP and CLI directly use the native application service. MCP stdout is reserved
for protocol messages; diagnostics use stderr. Progress is structured and mapped
to a monotonically increasing MCP progress stream. Long task state remains
queryable without submitting the write again. The repository skill describes
how agents select targets, prepare, execute and validate outcomes using MCP or
CLI, while the server enforces the actual execution policy.

## Verification

Portable tests exercise real algorithms with bounded fake sources and devices.
Host contract tests cover disconnects, short reads/writes, changed inputs,
storage mismatches, cancellation, task state and stream behavior. Frontend tests
cover authoritative selection and request state. Native and WASM dependency
graphs and builds are checked separately. Hardware compatibility is recorded
separately from automated tests; a USB write result does not prove system boot.

See [CLI](cli.md), [browser](web.md), [MCP](mcp.md), and [agent setup](agents.md)
for independently buildable entry points. The Cargo workspace uses one root
lockfile and `target/`; desktop resources are under `apps/desktop/src-tauri`.
Native IPC types generate `schemas/native.schema.json` and
`packages/client/src/generated.ts` through `npm run generate:contracts`.

## Code style

Run `npm run format` before committing and `npm run format:check` to verify the
same rules used in CI. Prettier formats Vue, TypeScript, JavaScript, JSON, YAML
and Markdown outside submodules; rustfmt formats all workspace crates, including
the three submodules. Generated contracts use the same Prettier configuration.
Build output and local scratch files are excluded.

UI translations use vue-i18n with one composer per application. Both host entry
points install the shared plugin; the selected language is persisted locally.
Diagnostic logs use a separate English composer so copied reports remain
consistent across UI languages.
