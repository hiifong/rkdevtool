# Firmware upgrade verification

Firmware parsing and flash planning are shared by native applications and WASM.
The automated tests use bounded virtual sources, fake USB devices, the actual
compiled WASM module, and real MCP protocol connections. They do not flash a
physical board.

| Behavior                                                                   | Verification                                                                                                                               |
| -------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| RKFW/RKAF members and offsets beyond 4 GiB                                 | Formats virtual-source tests and WASM 5 GiB Blob runtime test                                                                              |
| Matching `MiniLoaderAll.bin` / `download.bin` and Loader entry validation  | Formats, core and native tests                                                                                                             |
| RAM Loader download does not persist IDBlock or reset                      | Core/native/browser tests, including full-package Loader download                                                                          |
| Legacy/New IDBlock, FlashBoost and NAND boot encodings                     | Formats boot tests and core fake-device write tests                                                                                        |
| NAND copy windows and readback                                             | Formats/core tests                                                                                                                         |
| Native NAND upgrade from an existing Loader                                | Validate packaged RAM Loader before reset; reconnect the same physical target in Maskrom, download that Loader, then repeat full preflight |
| GPT primary/backup, grow partitions, optional parameter compatibility copy | Formats/core tests, including the RK3506 overlapping parameter-copy case                                                                   |
| Android sparse raw/fill/hole chunks                                        | Formats tests and complete preflight before any persistent write                                                                           |
| NAND/UBI erase boundaries                                                  | Core/native tests against actual partition ranges and physical erase paths                                                                 |
| Source content, exact storage and geometry bound to a plan                 | Core/native/WASM tests reject changes before writes                                                                                        |
| All batch images validated before the first persistent write               | Native and browser integration tests                                                                                                       |
| Loader-only leaves the board running; completed image batches reboot once  | Native and browser integration tests                                                                                                       |
| Partial transfers, verification failures and cancellation                  | Core/native/WASM fake-device tests; failure never triggers a final boot reset                                                              |
| Device ownership and stale selection events                                | OS lock, native reservation, Tauri registry and client tests                                                                               |
| Safe explicit extraction and metadata compatibility                        | Native file tests, including symlinks, aliases, output collisions and embedded RKAF retention                                              |
| MCP live progress, task recovery and scoped cancellation                   | SDK lifecycle tests plus executable stdio/HTTP SSE integration tests                                                                       |

On block storage, a packaged `idblock.img` at LBA `0x40` takes precedence over
the IDBlock generated from the Loader. Core fake-device tests verify its bytes
are written once, retain the generated fallback and overlap checks, and preserve
the separate physical boot-copy path on raw NAND.

Run the relevant suites from the workspace root:

```sh
cargo test --workspace
npm test
npm run build:wasm
npm run test:wasm
npm run check:contracts
npm run check:boundaries
```

Headless-only Rust checks can exclude `rkdevtool-tauri`; they require no GUI
system libraries. MCP HTTP tests open local ephemeral ports. The browser tests
run independently of actual USB authorization.

For a local real package, inspect it without opening USB:

```sh
cargo run -p rkdevtool-cli -- fi /path/to/update.img --json
```

RK3576, RV1106G3, RK3506, Android, and two packages larger than 4 GiB were
inspected read-only during this refactor. Successful USB writes and a successful
system boot are separate hardware validation outcomes.

For native NAND upgrades containing a Loader, readable flash geometry does not
establish support for physical NAND IDBlock commands. Upgrade initializes the
firmware's RAM Loader before persistent writes. Its initial transition into
Maskrom is distinct from the optional final boot reset; `--no-reboot` suppresses
the latter. Loader-only downloads remain RAM-only.
The service can reuse a RAM Loader it downloaded successfully when both its
payload hash and the current USB enumeration instance still match. This trusted
record is local to the service; capacity or a descriptor mode bit alone cannot
establish that match.
