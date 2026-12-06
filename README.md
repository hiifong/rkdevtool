# RKDevTool

Cross-platform Rockchip USB tools with a shared Rust flashing engine, desktop GUI, CLI, WebUSB/WASM application, and streaming MCP server.

瑞芯微跨平台 USB 烧录工具。Rust 核心由桌面 GUI、CLI、WebUSB/WASM 网页和流式 MCP 服务共用，持续向纯 Rust 实现演进。

**[English](#english)** · **[中文](#中文)**

**[Web App / 网页版](https://rkdevtool.f.style)**

[Illustrated Web Guide / Web 图文教程](https://rkdevtool.f.style/guide/)

[Architecture / 架构](docs/architecture.md) · [CLI](docs/cli.md) · [WebUSB](docs/web.md) · [ADB](docs/adb.md) · [MCP](docs/mcp.md) · [Agent Skill](skills/rkdevtool/SKILL.md)

CLI/MCP archives are named `rkdevtool-cli_<version>_<target>.tar.gz`; desktop installers also include the CLI.

CLI/MCP 命令行发布包统一命名为 `rkdevtool-cli_<version>_<target>.tar.gz`，桌面安装包内含 CLI。

## Screenshots / 界面预览

Screenshots show the current WebUSB interface; the desktop app shares the same page layout.

截图来自当前 WebUSB 界面，桌面版共用同一页面布局。

### Download Image / 下载镜像

![Download Image](./docs/images/download-image.jpg)

### Upgrade Firmware / 升级固件

![Upgrade Firmware](./docs/images/upgrade-firmware.jpg)

### Advanced / 高级功能

![Advanced](./docs/images/advanced.jpg)

---

## English

A modern alternative to the official Windows-only RKDevTool, with real-time logs, device polling, and native builds for macOS, Windows, and Linux. Core flashing workflows are implemented directly in Rust through RockUSB.

The [web application](https://rkdevtool.f.style) currently supports macOS and Linux. Use a browser that supports WebUSB to flash without installing the desktop application. See [WebUSB requirements](docs/web.md) for browser and driver setup.

On Windows, the official Rockusb driver cannot be used by browser WebUSB. Trying the web application requires manually rebinding the device to a WebUSB-compatible driver such as WinUSB. **This is not recommended**: changing the binding affects access by official Rockchip tools and the native desktop/CLI/MCP versions, and their use requires restoring the official Rockusb driver. Windows users should use the desktop application or CLI with the official driver.

### Features

| Page                 | Description                                                                                                                                         |
| -------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Download Image**   | Flash Loader and partition images through RockUSB; supports partition-table and write-by-address modes                                              |
| **Upgrade Firmware** | Index and validate `update.img`, install its Loader IDBlock, then stream each partition through RockUSB                                             |
| **Advanced**         | Download Boot, extract firmware, read chip/Flash/Capability info, erase, reboot, switch storage, export images, and more                            |
| **ADB Tools**        | Interactive xterm.js terminal, remote files, upload/download, PNG screenshots and Android reboot targets on desktop and Web; command support in CLI |

- Auto-poll RockUSB devices; status bar shows Maskrom / Loader mode
- Live log panel with in-place progress updates (`Download Image... (xx%)`)
- Switch target device from the status bar when multiple devices are connected
- Light, dark and system themes shared by the desktop and web apps, with the preference saved locally
- After downloading a Loader, use **Partition table** to fill the download form from the device's GPT or Rockchip parameter. Existing image paths are preserved, and the form is saved locally.
- CLI and MCP run independently of the GUI and system webview. CLI offers colored help, short aliases, JSON results and JSONL progress.
- The browser application shares the Vue UI and Rust engine through WASM. Files stay in the browser and are read in bounded slices, including packages larger than 4 GiB.
- MCP supports stdio and Streamable HTTP/SSE, request progress, retained operations, cancellation and idempotent execution. See the [agent guide](docs/agents.md).

### Rust / RockUSB migration status

Most day-to-day operations now use the Rust RockUSB backend directly: device discovery, Loader/Boot download, Download Image, firmware unpacking and partition flashing, device partition table reads, Flash/Chip/Capability reads, device testing and reset, Maskrom entry, storage switching, erase, and image export.

Only a small compatibility surface still launches the official `upgrade_tool`:

- Clear serial number (`SN`)
- Detect secure mode (`RSM`)
- Export serial log (`RCL`)
- Switch USB3 (`SSD`)

Only these desktop compatibility commands require the bundled binary. Normal startup and flashing use Rust directly; a missing compatibility binary does not prevent native workflows. Browser, CLI and MCP flashing do not invoke it.

Linux ARM64 supports all Rust workflows. The repository currently has no ARM64
`upgrade_tool`, so the four compatibility-only commands above are unavailable
in ARM64 desktop packages; incompatible x86-64 tools are not bundled or used.

### Workspace and independent entry points

| Package             | Responsibility                                                                |
| ------------------- | ----------------------------------------------------------------------------- |
| `rkdevtool-formats` | RKFW/RKAF, parameter/GPT, sparse images and Loader/IDBlock encodings          |
| `rkdevtool-core`    | Portable device sessions, validated plans, execution, cancellation and events |
| `rkdevtool-native`  | Native USB/drivers, file IO, process locks and task services                  |
| `rkdevtool-adb`     | Direct USB ADB, persistent authorization and cancellable isolated workers     |
| `rkdevtool-cli`     | Terminal commands and automation output                                       |
| `rkdevtool-tauri`   | Desktop lifecycle and IPC adapter                                             |
| `rkdevtool-wasm`    | Browser Blob IO and WebUSB protocol adapter                                   |
| `rkdevtool-mcp`     | Agent tools over stdio and Streamable HTTP                                    |

`packages/ui` contains shared Vue pages; `packages/client` defines the injected
client/platform contracts. Formats and core compile for WASM without Tauri,
Tokio, native USB or filesystem APIs.

```bash
# CLI and MCP require only Rust and the protocol submodule.
git submodule update --init --recursive vendor/rockchiprs
cargo run -- --help
cargo run -p rkdevtool-cli -- fi /path/to/update.img --json
cargo run -p rkdevtool-mcp -- --transport stdio

# Browser development (Node and wasm-pack required).
npm ci
rustup target add wasm32-unknown-unknown
cargo install wasm-pack --locked
npm run dev:web
```

Device operations require an exact selected board. `--dry-run` never downloads
Loader or writes a device. MCP defaults to read-only; enable `--allow-write`
within the intended target scope to execute authorized operations.

### Download

Get installers from [Releases](https://github.com/hiifong/rkdevtool/releases):

| Platform             | Format                                 |
| -------------------- | -------------------------------------- |
| macOS                | `.dmg` (Universal, signed + notarized) |
| Windows              | `.exe` (NSIS installer)                |
| Linux x86-64 / ARM64 | `.AppImage` / `.deb`                   |

Linux ARM64 command-line downloads use `rkdevtool-cli_<version>_aarch64-unknown-linux-gnu.tar.gz`
and include both CLI and MCP. ARM64 desktop installers bundle the matching CLI.
Both Linux architectures are built natively on Ubuntu 22.04.

> CI Artifacts from `main` branch pushes are for development only. **macOS artifacts are not notarized** and cannot be opened by double-click. Use Release builds for distribution.

### Development

**Requirements**

- [Node.js](https://nodejs.org/) 22.19+ for the GUI/web frontend
- [Rust](https://rustup.rs/) 1.94+ (stable)
- Desktop only: [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)

**Windows Rockusb driver (native desktop / CLI / MCP)**

The native desktop, CLI and MCP versions on Windows require the official Rockchip
`Rockusb` driver for device discovery and flashing. Install it with Rockchip's DriverAssistant / official RKDevTool package,
then unplug and reconnect the board or re-enter Maskrom mode. In Device Manager,
the board should be bound to the Rockchip Rockusb driver rather than an unknown,
ADB, or generic WinUSB device. RKDevTool does not install or bundle this driver.

<a id="windows-webusb-en"></a>

**Try the WASM web application on Windows (not recommended)**

This is an experimental setup, outside the currently supported macOS/Linux web platforms. Keep the official Rockusb driver and use the desktop app or CLI unless you specifically need to try WebUSB. Changing browser permissions alone cannot make the official driver compatible with WebUSB.

1. Close RKDevTool desktop/CLI/MCP, official Rockchip tools and other browser tabs using the board. Connect the board in Maskrom mode with a USB data cable, and note its hardware ID in Device Manager. Rockchip's vendor ID is `VID_2207`; also check the product/interface ID to identify the exact board.
2. Download [Zadig from its official website](https://zadig.akeo.ie/) and run it with administrator privileges. Choose **Options → List All Devices**, then select the board's Rockusb device/interface and verify its USB ID. Only change the intended board interface; do not select a USB hub, keyboard, mouse or composite parent.
3. Select **WinUSB** as the target driver and click **Replace Driver** (or **Install Driver**, depending on the current binding). Reconnect the board after installation, and confirm its driver details show `WinUSB.sys`.
4. Open the [web application](https://rkdevtool.f.style) in a current Chrome or Edge browser. Click **Connect device**, select the board and authorize it. Browser authorization and driver installation are separate steps.
5. Switching between Maskrom and Loader can expose a different USB identity. If that identity still uses Rockusb, repeat the driver setup for that board identity, then click **Connect device / Connect Loader** and authorize the same board again. If RAM Loader transfer has completed, reconnect to confirm readiness instead of downloading it again.

**Restore the official driver:** close the web page, then use Device Manager's **Update driver → Browse my computer for drivers → Let me pick from a list of available drivers** to select the official Rockchip Rockusb driver. If it is unavailable, reinstall the board vendor's official DriverAssistant package and select its Rockusb driver. Reconnect the board and confirm `Rockusb.sys` before using official tools or the native desktop/CLI/MCP versions. Restore each USB identity whose binding you changed.

Driver references: [Zadig user guide](https://github.com/pbatard/libwdi/wiki/Zadig) · [Chrome WebUSB documentation](https://developer.chrome.com/docs/capabilities/usb).

Linux desktop extras (CLI/MCP do not require WebKit):

```bash
sudo apt-get install libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf
```

**USB permissions (flashing without sudo)**

On Linux, RKDevTool needs read/write access to Rockchip USB devices (vendor ID `2207`). Without udev rules you may see USB access errors and must run with `sudo`.

| Install method  | udev setup                                                                                     |
| --------------- | ---------------------------------------------------------------------------------------------- |
| **`.deb`**      | Automatic: rule is installed to `/lib/udev/rules.d/` and udev is reloaded during `apt install` |
| **AppImage**    | Run once: `sudo packaging/linux/install-udev.sh` (from the repo) or copy the rule manually     |
| **From source** | Manual:                                                                                        |

Manual / AppImage one-liner:

```bash
sudo packaging/linux/install-udev.sh
# or
sudo cp packaging/linux/99-rkdevtool-rockchip.rules /lib/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=usb
```

Unplug/replug the device (or re-enter Maskrom), then launch RKDevTool as a normal user. Do **not** run the GUI with `sudo` unless necessary.

**`upgrade_tool` compatibility binaries**

The application still bundles Rockchip SDK `upgrade_tool` files for the small set of compatibility commands listed above. Place them under:

```
apps/desktop/src-tauri/bin/
├── mac/                 # upgrade_tool, config.ini, revision.txt
├── linux_x86-64/
└── windows_x86-64/
```

Use **v2.44+** when possible. The bundled Mac tool (v2.13) has incomplete support for newer chips (e.g. RK3576); use a newer SDK binary when the remaining compatibility commands require it.

**Run locally**

```bash
git submodule update --init --recursive
npm ci
npm run tauri dev
```

**Build**

```bash
npm run bundle:desktop
```

Output: `target/release/bundle/` (or `target/<triple>/release/bundle/`).

Run `cargo test --workspace`, `npm test`, `npm run check:boundaries` and
`npm run check:contracts` for the shared contracts and behavior checks. Build the
WASM artifacts with `npm run build:wasm` before `npm run test:wasm`. Automated
tests use simulated USB devices; hardware flashing and successful system boot
remain separate validation steps.

### Release (maintainers)

Pushing a `v*` tag triggers GitHub Actions to build all platforms and publish a Release:

```bash
git tag v0.1.0
git push origin v0.1.0
```

macOS signing & notarization secrets:

| Secret                       | Description                                        |
| ---------------------------- | -------------------------------------------------- |
| `APPLE_CERTIFICATE`          | **Developer ID Application** cert (.p12, base64)   |
| `APPLE_CERTIFICATE_PASSWORD` | Password used when exporting .p12                  |
| `KEYCHAIN_PASSWORD`          | Temporary CI keychain password                     |
| `APPLE_ID`                   | Apple ID email                                     |
| `APPLE_PASSWORD`             | [App-specific password](https://appleid.apple.com) |
| `APPLE_TEAM_ID`              | Developer Team ID                                  |

### Tech stack

- **Frontend**: Vue 3 + TypeScript + Vite + vue-i18n
- **Backend**: Rust (Tauri 2 commands, `rockusb` protocol implementation, limited `upgrade_tool` compatibility subprocesses)

---

## 中文

相比官方仅支持 Windows 的工具，RKDevTool 提供 macOS / Linux 原生版本、实时日志输出与现代界面。核心烧录流程已直接通过 Rust/RockUSB 实现。

WASM [网页版](https://rkdevtool.f.style)当前仅支持 macOS 和 Linux，使用支持 WebUSB 的浏览器即可烧录，无需安装桌面应用。浏览器及驱动要求见 [WebUSB 文档](docs/web.md)。

Windows 上的浏览器 WebUSB 无法使用官方 Rockusb 驱动。如需尝试网页版，需要自行将设备改绑为 WinUSB 等兼容 WebUSB 的驱动。**不推荐这样做**：更改驱动绑定会影响官方瑞芯微工具及原生桌面版、CLI、MCP 对设备的访问，使用这些工具时需要恢复官方 Rockusb 驱动。Windows 用户建议保留官方驱动，使用桌面版或 CLI。

### 功能

| 页面         | 说明                                                                                                  |
| ------------ | ----------------------------------------------------------------------------------------------------- |
| **下载镜像** | 通过 RockUSB 按分区表烧录 Loader / 各分区镜像，支持按地址写入                                         |
| **升级固件** | 索引并校验 `update.img`，安装 Loader IDBlock 后通过 RockUSB 分块写入各分区                            |
| **高级功能** | 下载 Boot、解包固件、读取芯片/Flash/Capability 信息，以及擦除、重启、切换存储、导出镜像等操作         |
| **ADB 工具** | 桌面版和 Web 版提供 xterm.js 交互式终端、文件浏览与上传下载、PNG 截图和常用重启操作；CLI 提供对应命令 |

- 自动轮询 RockUSB 设备，状态栏显示当前连接模式（Maskrom / Loader）
- 实时日志面板，进度行原地刷新（`Download Image... (xx%)`）
- 多设备时可在状态栏切换目标设备
- 桌面版与网页版均支持浅色、深色和跟随系统主题，并自动保存主题偏好
- 下载 Loader 后，点击**设备分区表**可将设备 GPT 或 Rockchip parameter 中的分区填入下载表单，保留已有镜像路径，并自动保存表单配置。
- CLI 和 MCP 可独立运行，无需启动 GUI 或安装 WebView。CLI 提供彩色帮助、短别名、JSON 结果与 JSONL 进度。
- 网页通过 WASM 复用同一 Rust 核心与 Vue 页面；固件在浏览器内分块读取，不上传固件，也不把大于 4 GiB 的包整体放进 WASM 内存。
- MCP 支持 stdio、Streamable HTTP/SSE、实时进度、任务查询、取消及幂等恢复，配套 [Agent 使用指南](docs/agents.md) 与仓库内 Skill。

### Rust / RockUSB 迁移进度

目前绝大多数日常操作已由 Rust RockUSB 后端直接完成：设备发现、Loader / Boot 下载、下载镜像、固件解包与分区写入、设备分区表读取、Flash / 芯片 / Capability 信息读取、设备测试与重启、进入 Maskrom、切换存储、擦除和导出镜像。

当前仅有少量兼容功能仍会调用官方 `upgrade_tool`：

- 清空序列号（`SN`）
- 检测安全模式（`RSM`）
- 导出串口日志（`RCL`）
- 切换 USB3（`SSD`）

只有上述桌面兼容命令需要官方二进制。正常启动与烧录直接使用 Rust；缺少兼容工具不影响原生流程。CLI、MCP 和网页版的烧录均不调用它。

Linux ARM64 支持全部 Rust 实现的流程。仓库当前没有 ARM64 版 `upgrade_tool`，
因此 ARM64 桌面包暂不提供上述四个兼容操作，也不会打包或调用不兼容的 x86-64 工具。

### 工程结构与独立运行

工程分为格式解析、可移植烧录核心、原生平台服务、独立 ADB 服务和 CLI/Tauri/WASM/MCP 适配器共八个 Rust crate。共享 Vue 页面位于 `packages/ui`，平台能力与客户端契约位于 `packages/client`。核心不依赖 Tauri、Tokio、原生 USB 或文件系统，详见[架构文档](docs/architecture.md)。

```bash
# CLI/MCP 只需要 Rust 和协议子模块。
git submodule update --init --recursive vendor/rockchiprs
cargo run -- --help
cargo run -p rkdevtool-cli -- fi /path/to/update.img --json
cargo run -p rkdevtool-mcp -- --transport stdio

# 网页开发，需要 Node 和 wasm-pack。
npm ci
rustup target add wasm32-unknown-unknown
cargo install wasm-pack --locked
npm run dev:web
```

`--dry-run` 只预检，不下载 Loader 或写入设备。MCP 默认只读，执行已授权操作时需在对应设备范围内启用 `--allow-write`。网页版需要 HTTPS/localhost 和支持 WebUSB 的浏览器，驱动要求及浏览器限制见 [WebUSB 文档](docs/web.md)。

### 下载

在 [Releases](https://github.com/hiifong/rkdevtool/releases) 获取安装包：

| 平台                 | 格式                               |
| -------------------- | ---------------------------------- |
| macOS                | `.dmg`（Universal，已签名 + 公证） |
| Windows              | `.exe`（NSIS 安装包）              |
| Linux x86-64 / ARM64 | `.AppImage` / `.deb`               |

Linux ARM64 命令行包为 `rkdevtool-cli_<version>_aarch64-unknown-linux-gnu.tar.gz`，
内含原生 ARM64 CLI 和 MCP；桌面安装包也内置同架构 CLI。
Linux 的两种架构均在 Ubuntu 22.04 上原生构建。

> push `main` 分支的 CI Artifacts 仅供开发测试，**macOS 未公证，无法直接双击打开**。请从 Release 下载正式版。

### 开发

**环境要求**

- GUI/网页前端需要 [Node.js](https://nodejs.org/) 22.19+
- [Rust](https://rustup.rs/) 1.94+（stable）
- 仅桌面端需要 [Tauri 前置条件](https://v2.tauri.app/start/prerequisites/)

**Windows Rockusb 驱动（原生桌面版 / CLI / MCP）**

Windows 下的原生桌面版、CLI 和 MCP 必须安装瑞芯微官方 `Rockusb` 驱动，设备发现和烧录功能才能正常工作。
请使用瑞芯微 DriverAssistant 软件包安装驱动，然后重新插拔设备，
或重新进入 Maskrom 模式。在设备管理器中，应确认设备已绑定 Rockchip Rockusb 驱动，
而不是未知设备、ADB 驱动或通用 WinUSB 驱动。RKDevTool 不会自动安装或内置该驱动。

<a id="windows-webusb-zh"></a>

**在 Windows 上尝试 WASM 网页版（不推荐）**

以下属于实验性使用方式，不在当前 macOS/Linux 网页版支持范围内。除非确实需要体验 WebUSB，建议保留官方 Rockusb 驱动，使用桌面版或 CLI。仅重新授权浏览器，无法让官方驱动兼容 WebUSB。

1. 关闭占用开发板的 RKDevTool 桌面版、CLI、MCP、官方瑞芯微工具和其他网页。使用 USB 数据线将开发板连接为 Maskrom 模式，并在设备管理器中记录硬件 ID。瑞芯微厂商 ID 为 `VID_2207`，还需核对产品及接口 ID，确认是目标开发板。
2. 从 [Zadig 官网](https://zadig.akeo.ie/)下载工具，以管理员权限运行。选择 **Options → List All Devices**，选中目标开发板的 Rockusb 设备或接口，核对 USB ID。只修改目标开发板接口，不要选择 USB Hub、键盘、鼠标或复合设备父节点。
3. 将目标驱动选为 **WinUSB**，点击 **Replace Driver**（未安装驱动时可能显示 **Install Driver**）。安装完成后重新连接开发板，在驱动程序详细信息中确认显示 `WinUSB.sys`。
4. 使用当前版本的 Chrome 或 Edge 打开[网页版](https://rkdevtool.f.style)，点击**连接设备**，选择并授权目标开发板。安装驱动和浏览器授权是两个独立步骤。
5. Maskrom 与 Loader 切换可能产生不同的 USB 身份。如果新身份仍绑定 Rockusb，需要对该开发板身份重复上述驱动配置，再点击**连接设备 / 连接 Loader**重新授权同一块板子。若 RAM Loader 已发送完成，应重新连接以确认就绪，不要重复下载 Loader。

**恢复官方驱动：**关闭网页，在设备管理器中选择目标设备，依次点击**更新驱动程序 → 浏览我的电脑以查找驱动程序 → 让我从计算机上的可用驱动程序列表中选取**，选择官方 Rockchip Rockusb 驱动。如果列表中没有，重新安装开发板厂商提供的官方 DriverAssistant 驱动包，再选择 Rockusb 驱动。重新连接开发板，确认驱动为 `Rockusb.sys` 后，再使用官方工具或原生桌面版、CLI、MCP。每个改绑过的 USB 身份都需要分别恢复。

驱动操作参考：[Zadig 使用指南](https://github.com/pbatard/libwdi/wiki/Zadig) · [Chrome WebUSB 文档](https://developer.chrome.com/docs/capabilities/usb)。

Linux 桌面端额外依赖（CLI/MCP 不需要 WebKit）：

```bash
sudo apt-get install libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf
```

**USB 权限（免 sudo 刷机）**

Linux 下 RKDevTool 需要访问瑞芯微 USB 设备（厂商 ID `2207`）。未配置 udev 时可能出现 USB 访问错误，只能使用 `sudo` 刷机。

| 安装方式     | udev 配置                                            |
| ------------ | ---------------------------------------------------- |
| **`.deb`**   | 自动：安装时写入 `/lib/udev/rules.d/` 并 reload udev |
| **AppImage** | 需执行一次：`sudo packaging/linux/install-udev.sh`   |
| **源码运行** | 手动配置（见下）                                     |

手动 / AppImage 一次性命令：

```bash
sudo packaging/linux/install-udev.sh
# 或
sudo cp packaging/linux/99-rkdevtool-rockchip.rules /lib/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=usb
```

重新插拔设备或重新进入 Maskrom 后，以普通用户启动 RKDevTool 即可。除非必要，**不要用 `sudo` 运行图形界面**。

**`upgrade_tool` 兼容二进制**

应用仍会为上述少量兼容命令打包瑞芯微 SDK 中的 `upgrade_tool`，请将其放入对应目录：

```
apps/desktop/src-tauri/bin/
├── mac/                 # upgrade_tool, config.ini, revision.txt
├── linux_x86-64/
└── windows_x86-64/
```

建议使用 **v2.44+** 版本。Mac 自带旧版（v2.13）对部分新芯片（如 RK3576）支持不完整；需要使用剩余兼容功能时，可从 Linux/Windows SDK 包中获取较新版本替换。

**本地运行**

```bash
git submodule update --init --recursive
npm ci
npm run tauri dev
```

**构建**

```bash
npm run bundle:desktop
```

产物位于 `target/release/bundle/`，指定目标平台时位于 `target/<triple>/release/bundle/`。

验证命令为 `cargo test --workspace`、`npm test`、`npm run check:boundaries` 和 `npm run check:contracts`；先执行 `npm run build:wasm`，再通过 `npm run test:wasm` 验证实际 WASM 产物。自动测试使用模拟 USB，真实设备烧录及开机结果需要单独验证。

### 发布（维护者）

GitHub Actions 在 push `v*` tag 时自动构建三平台安装包并发布 Release：

```bash
git tag v0.1.0
git push origin v0.1.0
```

macOS 签名与公证需在仓库 Secrets 中配置：

| Secret                       | 说明                                             |
| ---------------------------- | ------------------------------------------------ |
| `APPLE_CERTIFICATE`          | **Developer ID Application** 证书（.p12 base64） |
| `APPLE_CERTIFICATE_PASSWORD` | 导出 .p12 时的密码                               |
| `KEYCHAIN_PASSWORD`          | CI 临时钥匙串密码                                |
| `APPLE_ID`                   | Apple ID 邮箱                                    |
| `APPLE_PASSWORD`             | [应用专用密码](https://appleid.apple.com)        |
| `APPLE_TEAM_ID`              | Developer Team ID                                |

### 技术栈

- **前端**：Vue 3 + TypeScript + Vite + vue-i18n
- **后端**：Rust（Tauri 2 命令、`rockusb` 协议实现，以及少量 `upgrade_tool` 兼容子进程）

---
