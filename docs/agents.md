# Agent integration

The repository provides a portable flash engine, a headless CLI, a streaming MCP
server, and a versioned Agent Skill. Agents can use CLI or MCP without launching
the desktop application.

## Choose an interface

| Interface | Use                                                                                                   |
| --------- | ----------------------------------------------------------------------------------------------------- |
| MCP       | Structured tool discovery, read-only preparation, live progress, retained operations and cancellation |
| CLI       | Direct execution on the device host, shell workflows, JSON results and JSONL progress                 |
| Browser   | Interactive WebUSB with the browser's device and file selection gestures                              |

Prefer the configured MCP tools when available. Read [MCP setup and workflow](mcp.md)
for stdio or Streamable HTTP configuration, or [CLI usage](cli.md) for commands
and short aliases. Firmware paths refer to the host running that interface.

## Repository Skill

The self-contained [RKDevTool Skill](../skills/rkdevtool/SKILL.md) explains target
binding, ready plans, RAM Loader, progress, cancellation and interrupted-write
recovery. It includes MCP examples and a CLI fallback. Its
`agents/openai.yaml` supplies optional Codex UI metadata; normal implicit skill
selection remains enabled.

The repository does not install the Skill or modify personal agent settings.
Add `skills/rkdevtool` through your agent's skill manager, or copy that folder
into a new `rkdevtool` directory under its configured skill root. For Codex, the
default personal root is `~/.codex/skills` unless `CODEX_HOME` selects another
location. Keep the folder's `SKILL.md` and `agents/` together. Once installed, a
request can explicitly invoke `$rkdevtool`, for example:

> Use $rkdevtool to inspect /images/update.img and prepare an upgrade for the
> connected RK3576 board. Show the plan before executing it.

Installing a Skill does not configure an MCP connection or enable device writes.
Configure the executable separately as described in [MCP setup](mcp.md).

## Authorization and recovery

Bind user intent to the exact device ID, input and operation. Existing explicit
authorization for that scope can cover the required matching RAM Loader step;
an agent should not repeatedly ask for the same permission. A request to inspect
or prepare a firmware package alone authorizes no device write.

MCP defaults to read-only execution policy. Device mutations require the server
owner's `--allow-write` configuration and the tool call's `confirmed: true`.
The server can further restrict targets with repeatable `--device` arguments.
Plan IDs identify validated input; they are not access tokens or authorization.

The additional `detect_secure_mode`, `clear_serial`, `export_serial_log` and
`switch_usb3` tools also use the Rust backend. Secure-mode detection is a
read-only Maskrom query. Serial clearing and USB3 switching mutate device state;
serial log export creates a host file, so all three require the existing write
policy and confirmation. Follow their operation progress and terminal outcome
as for other device tasks. USB3 re-enumeration must retain the exact target; do
not substitute another connected board.

For a firmware upgrade, use discovery and inspection, prepare a plan, resolve
`needs_loader` or storage selection explicitly, prepare a ready plan, and execute
it with a stable idempotency key. Long operations should use background mode so
the agent receives a task ID promptly. Native device locks prevent independent
CLI, GUI and MCP processes from claiming the same target simultaneously.

If a request times out, query its existing task. If its first response was lost,
reuse only the same retained plan and idempotency key to recover that original
operation. Starting a new plan/key can cause another write. Process restarts or
expired recovery state require establishing the previous outcome from the board.
Cancelling a watch request does not cancel a device task; explicit cancellation
must be followed to its actual terminal state.

Report the actual result and relevant limits. RAM Loader download does not
persist boot data or issue a reset. A package upgrade installs IDBlock and
partitions and normally resets only after success. Transfer success alone is
insufficient evidence that the operating system booted.
