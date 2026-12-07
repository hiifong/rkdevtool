# MCP server

`rkdevtool-mcp` exposes the native application service through the official Rust
MCP SDK. It runs without Tauri, a webview, or a running desktop application.
Both stdio and Streamable HTTP support progress while a tool request is active.

Prebuilt `rkdevtool-mcp` executables are included with the CLI in
`rkdevtool-cli_<version>_<target>.tar.gz` on the
[Releases page](https://github.com/hiifong/rkdevtool/releases).

## Build and configure

```sh
cargo build --release -p rkdevtool-mcp
cargo run -p rkdevtool-mcp -- --help
```

The executable is `target/release/rkdevtool-mcp` (`.exe` on Windows). Its default
transport is stdio and its default policy allows read-only device operations.
All file paths refer to the machine running this executable.

A Codex stdio configuration can use:

```toml
[mcp_servers.rkdevtool]
command = "/absolute/path/to/rkdevtool/target/release/rkdevtool-mcp"
args = []
```

For a server permitted to write a particular board, configure its arguments as
`["--allow-write", "--device", "EXACT_DEVICE_ID"]`. Device IDs come from
`list_devices` or `rkdevtool-cli ld --json`. Repeat `--device` to allow more than
one target. Omitting the option permits any connected target, but calls still
require an explicit device ID. `--allow-write` enables server policy; each
mutating tool call also requires `confirmed: true` within the user's authorized
scope. Read-only preparation and a plan ID do not grant that authorization.

Stdio stdout contains only JSON-RPC messages. Diagnostics use stderr; clients
should spawn the executable directly rather than parse terminal progress text.

For Streamable HTTP:

```sh
rkdevtool-mcp --transport streamable-http --listen 127.0.0.1:8765
```

The endpoint is `http://127.0.0.1:8765/mcp`. As an alternative to the stdio config:

```toml
[mcp_servers.rkdevtool]
url = "http://127.0.0.1:8765/mcp"
```

The executable and HTTP library reject non-loopback listeners. Host validation
is enabled, and browser requests with an Origin header are rejected unless that
origin was explicitly added with `--allowed-origin`. Native MCP clients normally
omit Origin. The server supplies session IDs using the standard Streamable HTTP
handshake; use an MCP client rather than treating the endpoint as a REST API.

## Tools

Tool schemas are returned by `tools/list`; they are authoritative for argument
types. Unknown fields and invalid mode values are rejected.

| Tools                                | Behavior                                                       |
| ------------------------------------ | -------------------------------------------------------------- |
| `list_devices`                       | List allowed connected targets and their opaque IDs            |
| `get_device_info`, `read_partitions` | Query an exact board and its current storage                   |
| `detect_secure_mode`                 | Query secure mode in Maskrom                                   |
| `clear_serial`                       | Clear the stored serial number                                 |
| `export_serial_log`                  | Stream the Loader's serial log to a new server-local file      |
| `switch_usb3`                        | Request USB3 and reconnect to the marked target                |
| `inspect_firmware`                   | Inspect a server-local RKFW/RKAF package or Loader             |
| `prepare_flash`                      | Validate a package or image without changing the device        |
| `download_loader`                    | Start RAM Loader from a Loader binary or full firmware package |
| `switch_storage`                     | Explicitly select a storage medium                             |
| `flash_image`                        | Execute a ready, prepared plan                                 |
| `erase_device`                       | Erase a named partition, explicit range, or whole storage      |
| `export_image`                       | Stream sectors to a new server-local file                      |
| `reboot_device`, `enter_maskrom`     | Explicitly reset the board                                     |
| `get_operation`, `watch_operation`   | Query or observe existing work                                 |
| `cancel_operation`                   | Request cancellation and inspect its eventual state            |

`download_loader`, storage changes, flashing, erase, export, serial clearing,
USB3 switching, reset and custom
cancellation tools require the write policy and confirmation. Export changes a
host file even though it does not change device data. OS device locks coordinate
CLI, desktop and MCP processes, so two products cannot operate on the same board
at once. Standard task cancellation cancels an already authorized task.

These tools use Rust RockUSB directly and share the existing background-task,
progress and cancellation interfaces. `detect_secure_mode` is read-only; serial
clearing and log export need a compatible Loader. `export_serial_log` still
requires write policy and confirmation because it creates a host file. It
preserves raw log bytes and refuses to overwrite an existing file:

```json
{
  "device_id": "board-id",
  "path": "/logs/serial-console.log",
  "confirmed": true,
  "background": true
}
```

`clear_serial` and `switch_usb3` accept `device_id`, `confirmed`, and optional
`background`. Serial clearing does not erase partitions or reset the board.
Native USB3 switching waits for a unique marker with matching VID/PID and mode,
keeps both USB identities locked, and confirms SuperSpeed. It can change the
public device ID; use discovery again before another operation. Secure-mode
detection does not program eFuses. Unsupported capabilities return an error
without an external-tool fallback.

The native USB3 reconnect wait is bounded to 30 seconds; macOS/Linux also bound
the preceding command to 30 seconds. On Windows, the official driver's
synchronous I/O cannot be interrupted by the task cancellation token. A request
to cancel is applied at the next boundary after that driver call returns.

## Firmware upgrade workflow

First identify the requested board with `list_devices`, inspect the package, and
call `prepare_flash`. These are tool arguments, not complete JSON-RPC envelopes:

```json
{ "device_id": "board-id", "path": "/images/update.img", "mode": "firmware", "verify": true }
```

The result contains `plan.plan_id`, `plan.needs_loader` and `plan.summary`.
`summary.ready: true` means full preflight succeeded. Inspect the plan's ranges
and warnings before executing it.

A pending Maskrom plan has `summary.ready: false` and reason `needs_loader`.
Within the authorized upgrade scope, call `download_loader` with the same
firmware package:

```json
{ "device_id": "board-id", "path": "/images/update.img", "confirmed": true, "background": true }
```

The native adapter reads only the embedded Loader region, limited to 32 MiB.
This step does not extract the package to disk, persist IDBlock, or issue a
reset. Loader may replace its USB interface; the native adapter reconnects only
to the selected physical target. Check its completion, then prepare again.

NAND preflight can instead report `loader_refresh_required`: the current
Loader can report geometry but has not been verified as the package's RAM
flashing environment. Within the authorized upgrade scope, use `enter_maskrom`
for the same device, wait for completion, then `download_loader` with the package
and prepare again in the same MCP server session. The server remembers a
successful matching RAM download only for that USB enumeration instance. A
different instance or Loader payload requires fresh initialization; it never
turns a pending plan into permission to flash.

If preflight reports `storage_selection_required`, call `switch_storage` with
the intended medium and prepare again. `storage`, `partition` and `address`
options on `prepare_flash` require `mode: "image"`; a whole-package upgrade uses
the already selected storage. Plans remain valid for 15 minutes and are bound
to input content, device identity, exact storage and geometry.

Execute a ready plan:

```json
{
  "plan_id": "plan-id",
  "confirmed": true,
  "idempotency_key": "upgrade-board-id-1",
  "background": true
}
```

This is `flash_image`, which handles either a firmware or single-image plan.
The key identifies one intended execution. Repeating the same retained plan/key
returns its existing operation; changing the key is not a recovery procedure.
The server rejects incomplete or expired plans. Firmware upgrades reboot after
successful writes unless the plan selected `no_reboot: true`.

For a single image, use `mode: "image"` and exactly one of `partition` or
`address`, for example:

```json
{
  "device_id": "board-id",
  "path": "/images/boot.img",
  "mode": "image",
  "partition": "boot",
  "no_reboot": true,
  "verify": true
}
```

Addresses and counts are numeric 512-byte sectors. Partition names come from
the device or firmware; they are not limited to `rootfs`, `oem` or `userdata`.

## Progress and long tasks

Default tool execution waits for its actual outcome. Set a progress token using
the client's MCP API, which serializes it as tool-call metadata:

```json
{
  "name": "flash_image",
  "arguments": { "plan_id": "plan-id", "confirmed": true, "idempotency_key": "upgrade-board-id-1" },
  "_meta": { "progressToken": "upgrade-progress-1" }
}
```

The server emits standard `notifications/progress` before the final response.
Device-operation progress is a monotonically increasing event counter; the
message identifies the current stage and quantities. It is not a global byte
percentage. Native snapshots retain per-stage `completed`, `total`, and optional
partition values. A slow progress consumer cannot stall USB transfers.

For long writes, prefer `background: true` to obtain a task ID promptly:

- If client and server negotiated the current MCP Tasks extension, the call
  returns a standard task handle. Use the client's standard task API, including
  `tasks/get` and `tasks/cancel`. This implementation follows the SDK's Tasks
  extension rather than the earlier experimental `task` request parameter.
- Otherwise the tool returns a normal structured result with
  `operation.task_id`. The `get_operation` and `watch_operation` tools provide
  RKDevTool's fallback interface; they are not standard MCP task methods.

A background response ends the original request's progress stream. To continue
streaming through the fallback, call `watch_operation` with a new progress token:

```json
{ "task_id": "task-id", "timeout_ms": 30000 }
```

The default wait is 30 seconds and the maximum is 300 seconds. A wait timeout
returns the current snapshot while the underlying task continues. Cancelling a
watch request stops that observation only. Normal active execution requests
propagate MCP cancellation to the native operation. Explicit cancellation is
cooperative at transfer boundaries; query the final state after its acknowledgement.

States are `queued`, `running`, `completed`, `failed`, and `cancelled`. Operation
errors use `isError` and structured error information; invalid tool arguments
use JSON-RPC invalid-parameter errors. Inspect errors inside a standard task's
completed tool result as well as its task status.

After a dropped response, query the known task instead of submitting the write
again. If no task ID was received, an exact same-plan/same-key call can recover
the retained original operation. Tasks and keys are process-local, terminal MCP
results remain cached for at least 15 minutes, and native history may last longer.
Restarting the server loses in-memory plans and task recovery state. Establish
the board's actual state before attempting another write after such a restart.

A successful transfer reports device IO completion. Confirming that the board
boots requires separate device or serial evidence.
