# ADR 0001: Portable flash engine and host adapters

Status: accepted for the workspace refactor.

## Context

Version 0.16.0 combines Tauri commands, native USB handles, files, busy state,
protocol operations and firmware encodings. CLI, browser WASM and MCP require
the same firmware behavior under different IO and execution environments.

## Decision

- Separate formats, the flash engine, native host services and four application
  adapters (CLI, Tauri, WASM and MCP).
- Keep device IO, source/sink IO and time behind explicit ports.
- Use asynchronous random reads with 64-bit offsets rather than paths or whole
  firmware buffers at the portable boundary.
- Require complete validated plans before persistent writes and bind those plans
  to both source content and device storage geometry.
- Keep native `Send` and browser-local futures distinct at the port boundary.
- Reuse the vendor RockUSB operation steps in both transports.
- Share UI through an injected typed client, with host capabilities explicit.
- Keep agent instructions versioned with the protocol and executables.

## Consequences

Portable crates can be tested without hardware or a GUI and can compile for
`wasm32-unknown-unknown`. Hosts must implement a small set of IO contracts and
preserve error categories and task events. The browser requires WebUSB support,
user authorization and explicit target confirmation when identity cannot be
re-established; it does not gain native Windows driver or process capabilities.
The original IDBlock, FlashBoost, NAND/UBI, GPT, sparse and large-container behavior
is protected by regression tests while code moves between layers.
