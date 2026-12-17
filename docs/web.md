# WebUSB / WASM application

Open the hosted application at [rkdevtool.f.style](https://rkdevtool.f.style).

For step-by-step device connection and flashing instructions, open **User guide**
in the web app sidebar or visit the [illustrated online guide](https://rkdevtool.f.style/guide/).
The guide includes Chinese and English instructions, current interface screenshots,
and troubleshooting. Its Markdown sources are available in
[中文](web-guide.zh-CN.md) and [English](web-guide.en.md).

The web application uses the shared Vue pages and the same `rkdevtool-core`
flash engine as the native applications. `rkdevtool-wasm` executes the vendor's
RockUSB protocol steps; the TypeScript bridge provides browser USB transfers.
The WASM module runs in a dedicated Worker, including firmware parsing, hashing,
sparse-image processing and operation execution, so these computations do not
block the page. File selection, USB authorization and connection ownership stay
on the main thread. The Worker invokes a fixed set of USB bridge methods rather
than receiving a device handle.
Firmware bytes remain in the browser and are not uploaded to an application
server.

## Build and run

```sh
git submodule update --init --recursive
npm ci
rustup target add wasm32-unknown-unknown
cargo install wasm-pack --locked
npm run dev:web
```

Open `http://localhost:1422`. `dev:web` builds WASM before starting Vite. For a
static deployment, run `npm run build:web` and serve `apps/web/dist` over HTTPS.
The same build produces `guide/index.html`; deploy the complete output directory
to include the tutorial and its bundled screenshots. The tutorial runs independently
of the device application and does not initialize WebUSB or a WASM Worker.
The generated JS and WASM assets under `apps/web/public/wasm` are build outputs.
`wasm-pack` selects a wasm-bindgen tool matching the Cargo lockfile.

## Automatic deployments

The `deploy web` workflow builds and verifies the browser application on every
source-branch push and tag push, then publishes its static files:

| Git event                 | Deployment branch |
| ------------------------- | ----------------- |
| Push to any source branch | `preview`         |
| Push any tag              | `release`         |

`preview` and `release` contain only deployment artifacts. The workflow replaces
their generated contents and history, and pushes to these two branches are
excluded from its trigger. Pull requests do not deploy. Runs share a concurrency
group per destination, so a newer push cancels an older run targeting the same
branch. A deployment also checks the previous branch commit before replacing it.

Builds use relative asset URLs (`--base ./`), including the dedicated Worker and
WASM module, so the same output can be hosted at a domain root or a project
subpath. Configure the static host to serve the corresponding branch over HTTPS.
Publishing a branch does not create or reconfigure a hosting service. If GitHub
Pages is used, choose its deployment source separately; pushes made with the
workflow's `GITHUB_TOKEN` do not trigger another GitHub Actions workflow.

The build job has read-only repository permission. Its checkout uses the
repository's `CHECKOUT_TOKEN` secret to fetch the source and all three private
submodules. The token needs read access to the parent repository and to
`hiifong/rkdevtool-rockfile`, `hiifong/rkdevtool-rockusb` and
`hiifong/rkdevtool-rockusb-mock`. Submodules are
fetched by `actions/checkout`, and its credentials are removed before build
commands run. Only the deployment job uses `contents: write` and the default
`GITHUB_TOKEN` to update the artifact branch; no additional deployment token
is required.

## Device and file access

Use a current Chrome or Edge browser with WebUSB, a secure context
(HTTPS/localhost), and Web Locks support. Click **Connect** to explicitly grant
access to a Rockchip board. USB permissions and Linux udev permissions still
apply. Close other programs that hold the USB interface.

On Windows, the browser needs a WebUSB-compatible driver, typically WinUSB. The
native GUI/CLI/MCP adapter uses the official Rockchip driver. Browser WebUSB
cannot access the native adapter's official-driver IOCTL interface; selecting a
driver for one path does not make both transports available simultaneously.

Form values are saved locally. A browser cannot restore a File capability from
a saved filename after a reload: fields show **choose again** until the file is
selected again. File/Blob reads use 64-bit offsets and bounded slices; packages
larger than 4 GiB do not require a corresponding WASM-memory allocation.
Files are structured-cloned to the Worker without reading the whole firmware
into an ArrayBuffer. USB payloads transfer owned buffers in bounded chunks.

Loader download and persistent firmware installation are separate operations.
Switching between Maskrom and Loader can change the USB identity. Automatic
reconnection requires an already authorized device with the same USB object or
one unique matching nonempty serial number. The common serial `rockchip` does
not identify an individual board and is excluded. Otherwise, click **Reconnect** and
select and authorize the same board again; the browser requires this explicit
selection to grant access. A missing target remains selected, and a different
connected board is never chosen as a fallback.

When selecting a device with a vendor bulk interface, Connect also performs a
bounded, read-only FlashInfo handshake. Some running Loaders retain a Maskrom
USB descriptor; a valid positive flash capacity confirms Loader command
availability without sending any RAM boot data. The displayed USB mode follows
the descriptor, matching desktop enumeration. A successful handshake does not
relabel Maskrom as Loader. Command readiness is tracked separately to prevent
repeating a RAM Loader transfer on an already working usbplug.

If all RAM Loader entries were sent but the new USB identity needs permission,
the application keeps that transfer checkpoint and asks you to select the same
board. When there is no trustworthy serial, a short enumeration grace period
precedes the **Connect Loader** prompt; the operation releases its busy state
so the browser's permission picker can be opened. This is a request for user
interaction, not a completed upgrade or a failed RAM transfer.
Reconnecting verifies readiness rather than repeating `UsbHead` or DDR
initialization. It does not resume persistent writes automatically: click
Execute or Upgrade again to run complete preflight against the selected Loader.
A failed or incomplete RAM transfer must not be resumed as though it completed;
restore the board to Maskrom before trying the transfer again.

Progress rows are scoped to an operation, phase and partition. Loader, IDBlock,
GPT, each partition write and verification, and reset retain separate rows;
repeated updates change only that phase's row. The final completion summary
does not replace the preceding phases.

USB permissions belong to the page's origin. `http://localhost:1422` and
`http://127.0.0.1:1422` have separate permissions; keep using the same address
while testing, or authorize the board again after changing it.

An origin-wide Web Lock coordinates RKDevTool tabs. The browser releases the USB
interface at the end of each operation. Persistent image writes start only after
all selected images have been prepared and checked. A Loader-only download does
not reset the board; successful batch image writes reset it once.

Prepared plans belong to the current session and are consumed once. They remain
valid while earlier images are being written, including batches longer than
15 minutes; each execution rechecks the source hash and target geometry. A
session holds at most 128 plans and releases them when it is closed.

## Available capabilities

| Capability                                                            | Browser behavior                                                          |
| --------------------------------------------------------------------- | ------------------------------------------------------------------------- |
| Firmware inspection and upgrade                                       | Shared Rust parser and validated flash engine                             |
| Loader and partition images                                           | WebUSB with complete batch preflight                                      |
| GPT/parameter partitions, device queries, storage, erase/reset        | Shared core and protocol operations                                       |
| Image export                                                          | Chunked File System Access writes when `showSaveFilePicker` is available  |
| Directory extraction                                                  | Disabled; use the desktop application or CLI                              |
| Serial clearing, secure-mode query, Loader log export and USB3 switch | Rust / WebUSB, subject to device capabilities and export-file permissions |
| Desktop app updater                                                   | Disabled                                                                  |

The web app never collects an entire exported image into one in-memory Blob.
File export closes the writable only after the read succeeds and aborts it on
failure. Each exported block is acknowledged after the output stream accepts
it, keeping backpressure across the Worker boundary. Progress and results share
an ordered channel; cancellation is sent independently of running operations.
If the Worker fails, outstanding operations fail and the USB connection is
closed. A later operation may start a new Worker, but failed writes are never
automatically replayed.

## Verification

```sh
npm test
npm run build:wasm
npm run test:wasm
npm run build --workspace @rkdevtool/web
```

With the Vite development server running, also check its actual generated
module route with `RKDEVTOOL_WEB_URL=http://localhost:1422 npm run test:web-assets`.
CI runs this HTTP check to protect public-asset loading in development as well
as the production build.

The WASM runtime tests load the actual generated module in Node and exercise
RockUSB protocol/status handling, verification, cancellation, plan binding and a
virtual 5 GiB Blob. Dedicated-thread integration tests also run the generated
WASM through the production Worker runtime and browser RPC broker, covering
File cloning, parsing, query, preflight, write and readback verification.
Browser-client and USB-bridge tests cover preflight ordering, identity, short
transfers, timeouts and resource cleanup. These tests use fake
devices; hardware compatibility and a successful boot require separate testing.
