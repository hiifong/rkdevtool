# RockUSB maintenance protocol

The remaining maintenance commands use the same Rust protocol engine as firmware
flashing. No subprocess or official tool installation is required. Desktop, CLI
and MCP use the native transport; Web uses the same protocol steps over WebUSB.

## Reference and evidence

The reference was the official Linux x86-64 `upgrade_tool` executable, analyzed
offline before its binary submodule was removed from the project. Its SHA-256
is `65781afe7c7633d8c72187e78c31822d79f7224a979b922369970dcbbe06a430`.
The following observations come from disassembly of that executable; addresses
are specific to this binary. No USB hardware was accessed during this analysis.
The executable is not included in the project or required for building it.

| Command | Official implementation                                                             | Rust behavior                                                                                                                                                                                                          |
| ------- | ----------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `SN ""` | `write_vendor_sn` at `0x41c6a2`; payload construction at `0x41c857`                 | One 512-byte WriteLBA at `0xfff00001`. LE u16 item ID 1 at offset 0, LE u16 string length 0 at offset 4, reserved bytes and serial area at offset 8 zeroed. No reset.                                                  |
| `RSM`   | `ReadNewEfuse` at `0x465258`, subcommand at `0x465363`, status branch at `0x465428` | Maskrom only, capability byte 0 bit `0x80`. CDB `24 02 00 00 00 00 00 00 00 00`, direction IN, zero data length. CSW status 0 means false; status 1 means true. Other operations retain normal failed-status handling. |
| `RCL`   | CLI at `0x421c7e`, communication at `0x466288`, initializer at `0x463870`           | CDB `28 00 00 00 00 00 00 00 80 00`, direction IN. CBW transfer length is deliberately zero; read one complete 65536-byte data buffer and then CSW.                                                                    |
| `SU3`   | CLI at `0x42239e`, communication at `0x4669b6`, matching at `0x46d37c`              | Capability byte 1 bit `0x10`. CDB opcode `bb`, followed by eight ASCII hex marker bytes and one zero byte. Direction OUT, zero data length. Reconnect by marker serial, VID, PID and mode.                             |

All three status-based commands use a 10-byte CDB and a 13-byte CSW. Signature,
tag, recognized status and zero residue are checked. Rejecting nonzero residue
is an additional Rust validation; it is not a claim about an official check.

The special serial-number address is a vendor item, not a physical flash LBA.
It intentionally bypasses firmware partition and capacity checks. No unverified
fallback to legacy IDBlock modification is implemented.

## Serial logs

The snapshot starts with `DEBU`, followed by a little-endian u32 total length,
including its eight-byte header. Only bytes `[8..length]` are exported, without
text decoding. Rust requires `8 <= length <= 65536` and a complete USB read.
Malformed replies never reach the file sink. Native destinations are created
with `create_new` after validation, so existing files and symlinks are preserved.
The browser awaits each file-stream write through its worker broker.

The existing capability definition uses byte 0 bit `0x20` for ReadComLog. The
official binary's capability display instead masks with `0x14`; this anomalous
display check is not copied into the protocol capability definition.

## USB3 reconnection

The reference formats its location ID as `%08X`, and the re-enumerated board
exposes that marker as its serial string. Rust uses a fresh eight-character hex
marker because physical topology can change between USB2 and USB3. Neither an
old port path nor the presence of only one connected board authorizes selection.

Native hosts wait within a 30-second reconnection budget for eight consecutive
observations of the matching enumeration instance. They retain the original
device lock, acquire any new topology identity lock before opening, and confirm
SuperSpeed or SuperSpeedPlus before reporting `usb3_ready: true`. The nusb
command exchange has its own 30-second bound. Windows' existing official-driver
synchronous I/O cannot be interrupted by task cancellation while a driver call
is outstanding; cancellation is checked at the next protocol boundary.

WebUSB does not expose the negotiated connection speed. Web results therefore
omit `usb3_ready`. Already-authorized devices may reconnect by the exact marker;
otherwise `reconnect_required` is true and the user must authorize the board
again with Connect. Sending SU3 alone is never reported as verified SuperSpeed.

These commands have protocol, boundary, task, worker and generated-WASM tests.
Real-board behavior across BootROM and Loader versions still requires hardware
validation; a passing simulated transport test does not establish that coverage.
