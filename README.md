<p align="center">
  <img src="packages/ui/src/assets/logo.svg" alt="RKDevTool mascot 小启灵" width="120" />
</p>

<h1 align="center">RKDevTool</h1>

<p align="center">Cross-platform Rockchip USB tools · 跨平台瑞芯微 USB 工具</p>

Firmware processing and every RockUSB operation run on a shared, pure Rust core, with four entry points: desktop GUI, CLI, WASM/WebUSB app, and streaming MCP server. Desktop and web interfaces share Vue pages.

固件处理与所有 RockUSB 功能均由共享的纯 Rust 核心实现，提供桌面 GUI、CLI、WASM/WebUSB 网页版和流式 MCP 服务四种入口；桌面与网页界面共用 Vue 页面。

Desktop and CLI also provide Disk Flasher for host-attached external disks, such as SD cards, eMMC modules connected through USB readers, and external SSDs. It accepts Rockchip `update.img`, whole-disk `.img` files such as Armbian, and compressed images. This host-disk feature is unavailable in the browser; WebUSB board flashing remains supported.

桌面版与 CLI 还可将 Rockchip `update.img`、Armbian 等整盘 `.img` 及压缩镜像烧录到连接本机的外置磁盘，包括 SD 卡、通过 USB 读卡器接入的 eMMC 模块和外置 SSD 等存储设备。此本机磁盘功能暂不支持网页版，网页版的 WebUSB 开发板烧录不受影响。

**[Official Website & Web App / 官网与网页版](https://rkdevtool.f.style)** · **[Download / 下载](https://github.com/hiifong/rkdevtool/releases)** · **[Illustrated Guide / 图文教程](https://rkdevtool.f.style/guide/)** · **[CLI](docs/cli.md)** · **[MCP](docs/mcp.md)**

[English](#english) · [中文](#中文) · [WebUSB](docs/web.md) · [Disk Flasher / 磁盘烧录](docs/disk.md) · [ADB](docs/adb.md) · [Architecture / 架构](docs/architecture.md) · [Agent setup / 智能体接入](docs/agents.md)

## Screenshots / 界面预览

Current desktop interface with example files and devices. Web shares the Download, Upgrade, Advanced and ADB pages; Disk Flasher is available only in desktop and CLI.

当前桌面界面，文件和设备使用示例数据。网页版共用下载镜像、升级固件、高级功能与 ADB 页面；磁盘烧录仅支持桌面版与 CLI。

| Download Image / 下载镜像                                    | Upgrade Firmware / 升级固件                                      |
| ------------------------------------------------------------ | ---------------------------------------------------------------- |
| ![Download Image / 下载镜像](docs/images/download-image.jpg) | ![Upgrade Firmware / 升级固件](docs/images/upgrade-firmware.jpg) |
| **Advanced / 高级功能**                                      | **Disk Flasher / 磁盘烧录**                                      |
| ![Advanced / 高级功能](docs/images/advanced.jpg)             | ![Disk Flasher / 磁盘烧录](docs/images/disk-flasher.jpg)         |
| **ADB Tools / ADB 工具**                                     | **Dark theme / 深色主题**                                        |
| ![ADB Tools / ADB 工具](docs/images/adb.jpg)                 | ![Dark theme / 深色主题](docs/images/dark-theme.jpg)             |

## English

### Get started

- **Desktop:** download an installer from [Releases](https://github.com/hiifong/rkdevtool/releases). It includes the GUI and matching CLI.
- **Web:** open [rkdevtool.f.style](https://rkdevtool.f.style) on macOS or Linux in a current Chrome or Edge browser. Follow the [illustrated guide](https://rkdevtool.f.style/guide/) to connect a board and choose a flashing workflow.
- **Automation:** use the standalone [CLI](docs/cli.md), [MCP server](docs/mcp.md), or repository [agent skill](skills/rkdevtool/SKILL.md); none requires the desktop app or a system webview.

| Platform / runtime | Desktop download                         | Standalone CLI + MCP / Web                                                                                    |
| ------------------ | ---------------------------------------- | ------------------------------------------------------------------------------------------------------------- |
| macOS              | Universal `.dmg` — Apple Silicon + Intel | ARM64 / x86-64                                                                                                |
| Windows            | x64 `.exe` — NSIS installer              | x86-64                                                                                                        |
| Linux              | x86-64 / ARM64 `.AppImage` and `.deb`    | x86-64 / ARM64                                                                                                |
| Browser / WASM     | No installation                          | [Web app](https://rkdevtool.f.style): recommended on macOS/Linux; Windows needs WinUSB and is not recommended |

Standalone archives are named `rkdevtool-cli_<version>_<target>.tar.gz` and contain both executables (`.exe` on Windows). Desktop installation does not add the bundled CLI to `PATH`; see [installed paths](docs/cli.md#desktop-distribution) and [target names](docs/cli.md#standalone-downloads). macOS release builds are signed and notarized. Linux builds use Ubuntu 22.04 on both architectures.

### What you can do

| Page             | Capabilities                                                                                                                            |
| ---------------- | --------------------------------------------------------------------------------------------------------------------------------------- |
| Download Image   | Download Loader and flash partition images by partition table or address; populate the form from the device's GPT / Rockchip parameter  |
| Upgrade Firmware | Inspect and validate `update.img`, install its Loader IDBlock, and stream each partition through RockUSB                                |
| Advanced         | Download Boot, extract firmware, read chip / Flash / Capability information, erase, export, reboot and switch storage                   |
| Disk Flasher     | Desktop and CLI only: write Rockchip packages or raw/compressed disk images to a selected external disk, then read back and verify      |
| ADB Tools        | Interactive terminal, remote files, upload/download, PNG screenshot preview and Android reboot targets; CLI commands are also available |

Desktop and Web share device selection, live logs, progress, saved forms, and light / dark / system themes. Web firmware files stay in the browser and are read in bounded slices, including packages larger than 4 GiB. Directory extraction requires desktop or CLI; browser exports need a save-file picker. See [WebUSB capabilities](docs/web.md#available-capabilities) and [ADB requirements](docs/adb.md).

**Disk Flasher** appears before ADB Tools in the desktop sidebar and uses a separate host-disk selection. It supports `.img.xz`, `.img.gz`, `.img.bz2`, `.img.zst`, and ZIP archives containing one `.img`. Choose an image and a target disk, then confirm overwriting the displayed target. The application prepares the image, requests system authorization when needed, writes it, and reads back the disk for verification. Rockchip packages are converted into an IDBlock/GPT/partition layout; they are not copied as a raw package. NAND-only firmware is rejected. See the [Disk Flasher guide](docs/disk.md) before overwriting a disk.

RockUSB discovery, Loader/Boot transfer, firmware and image flashing, extraction, partition/device queries, erase/export, reset, Maskrom entry and storage switching are implemented in Rust. Serial clearing, secure-mode detection, Loader serial-log export and USB3 switching use the same backend. Availability depends on the board's ROM/Loader; secure-mode queries require Maskrom, and WebUSB cannot confirm negotiated USB speed.

### Platforms and USB access

**WebUSB:** macOS and Linux are currently supported. Use HTTPS or localhost, a browser with WebUSB and Web Locks, and explicit device authorization. A Maskrom → Loader transition may need a second authorization for the same board; see [connection and reconnection](docs/web.md#device-and-file-access).

**Windows native desktop / CLI / MCP:** install the official Rockchip **Rockusb** driver with DriverAssistant or the board vendor's official driver package. Reconnect the board or re-enter Maskrom, and confirm the Rockusb binding in Device Manager. RKDevTool does not bundle or install this driver.

**Windows WebUSB is currently not recommended.** The official Rockusb driver does not support browser WebUSB. Trying the web app requires manually rebinding the device to WinUSB, which affects official Rockchip tools and native RKDevTool access. Keep the official driver and use desktop or CLI for the normal Windows workflow.

<details>
<summary>Windows WebUSB experiment: install WinUSB and restore Rockusb</summary>

<a id="windows-webusb-en"></a>

This experimental setup is outside the currently supported macOS/Linux web platforms. Browser permission alone cannot make the official driver compatible with WebUSB.

1. Close RKDevTool desktop/CLI/MCP, official Rockchip tools and other browser tabs using the board. Connect the board in Maskrom with a USB data cable. Note its hardware ID in Device Manager: Rockchip's vendor ID is `VID_2207`; also verify the product/interface ID to identify the exact board.
2. Download [Zadig from its official website](https://zadig.akeo.ie/) and run it as administrator. Choose **Options → List All Devices**, select the board's Rockusb device/interface, and verify its USB ID. Change only the intended board interface; do not select a USB hub, keyboard, mouse or composite parent.
3. Select **WinUSB** and click **Replace Driver** (or **Install Driver**). Reconnect the board and confirm that driver details show `WinUSB.sys`.
4. Open the [web app](https://rkdevtool.f.style) in current Chrome or Edge. Click **Connect device**, select the board and authorize it. Driver installation and browser authorization are separate steps.
5. Maskrom and Loader can expose different USB identities. If the new identity still uses Rockusb, repeat setup for that board identity, then click **Connect device / Connect Loader** and authorize the same board. If RAM Loader transfer has completed, reconnect to confirm readiness instead of downloading it again.

**Restore the official driver:** close the web page. In Device Manager, use **Update driver → Browse my computer for drivers → Let me pick from a list of available drivers** and select the official Rockchip Rockusb driver. If unavailable, reinstall the board vendor's official DriverAssistant package and select Rockusb. Reconnect and confirm `Rockusb.sys` before using official tools or native desktop/CLI/MCP. Restore every USB identity whose binding you changed.

References: [Zadig user guide](https://github.com/pbatard/libwdi/wiki/Zadig) · [Chrome WebUSB documentation](https://developer.chrome.com/docs/capabilities/usb).

</details>

<a id="development"></a>

**Linux USB permissions:** `.deb` installation installs the Rockchip udev rule and reloads udev automatically. For AppImage, standalone CLI/MCP, WebUSB or source builds, run this once from the repository, then reconnect the board:

```sh
sudo packaging/linux/install-udev.sh
```

Alternatively, copy `packaging/linux/99-rkdevtool-rockchip.rules` to `/lib/udev/rules.d/`, then run `sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=usb`. The rule grants access to Rockchip USB devices (`2207`). Launch the GUI as your normal user.

ADB uses a separate interface and target selection. Enable USB debugging and approve the host on the running device; on Windows its **ADB interface** needs a working WinUSB binding. Do not rebind the RockUSB interface for ADB. A standard Android Bootloader reboot does not guarantee Loader or Maskrom. [ADB guide →](docs/adb.md)

### CLI and agents

```sh
rkdevtool-cli --help
rkdevtool-cli ld --json
rkdevtool-cli fi /path/to/update.img --json
rkdevtool-cli --device DEVICE_ID uf /path/to/update.img --dry-run --json
rkdevtool-mcp --transport stdio
```

Use the exact device ID returned by discovery. `--dry-run` prepares without downloading Loader or writing a device. CLI supports short aliases, JSON results and JSONL progress. MCP provides stdio and Streamable HTTP/SSE, progress, retained tasks, cancellation and idempotent execution. Its default policy is read-only; authorized writes require `--allow-write` and explicit target scope. See [CLI examples](docs/cli.md), [MCP configuration](docs/mcp.md) and [agent setup](docs/agents.md).

### Build from source

Requirements: [Rust](https://rustup.rs/) **1.94+**, [Node.js](https://nodejs.org/) **22.19+** for GUI/web, and [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for desktop only. CLI/MCP do not require Node or WebKit to build.

Source builds require read access to three private Git submodules under `crates/`: `rkdevtool-rockfile`, `rkdevtool-rockusb` and `rkdevtool-rockusb-mock`. Initialize them before running Cargo.

```sh
git submodule update --init --recursive
npm ci
npm run tauri dev

# Desktop installer, including its matching CLI.
npm run bundle:desktop

# Independent Rust entry points.
cargo run -p rkdevtool-cli -- --help
cargo run -p rkdevtool-mcp -- --transport stdio

# Web development; opens at http://localhost:1422.
rustup target add wasm32-unknown-unknown
cargo install wasm-pack --locked
npm run dev:web
```

Linux desktop builds additionally need `libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf`. Desktop bundles are written to `target/release/bundle/` or `target/<triple>/release/bundle/`. `npm run build:web` produces `apps/web/dist`.

The Rust workspace separates the RockUSB protocol and transports, firmware formats, portable core, native services, ADB and CLI/Tauri/WASM/MCP adapters. RKDevTool does not launch or bundle official `upgrade_tool` binaries. The shared frontend uses Vue 3 + TypeScript + Vite + vue-i18n. [Architecture and package map →](docs/architecture.md)

Run `cargo test --workspace`, `npm test`, `npm run check:boundaries` and `npm run check:contracts`. For WASM, run `npm run build:wasm` before `npm run test:wasm`. Automated USB tests use simulated devices; hardware flashing and system boot require separate validation.

## 中文

### 开始使用

- **桌面版：**从 [Releases](https://github.com/hiifong/rkdevtool/releases) 下载系统对应的安装包，内含图形界面和同架构 CLI。
- **网页版：**在 macOS 或 Linux 上使用当前版本的 Chrome / Edge 打开 [rkdevtool.f.style](https://rkdevtool.f.style)，按[图文教程](https://rkdevtool.f.style/guide/)连接开发板并选择烧录方式。
- **自动化：**使用独立 [CLI](docs/cli.md)、[MCP 服务](docs/mcp.md)或仓库内的 [Agent Skill](skills/rkdevtool/SKILL.md)，无需启动桌面应用或安装系统 WebView。

| 平台 / 运行方式 | 桌面安装包                                    | 独立 CLI + MCP / 网页                                                                    |
| --------------- | --------------------------------------------- | ---------------------------------------------------------------------------------------- |
| macOS           | Universal `.dmg`，兼容 Apple Silicon 与 Intel | ARM64 / x86-64                                                                           |
| Windows         | x64 `.exe`，NSIS 安装包                       | x86-64                                                                                   |
| Linux           | x86-64 / ARM64 `.AppImage` 与 `.deb`          | x86-64 / ARM64                                                                           |
| 浏览器 / WASM   | 无需安装                                      | [网页版](https://rkdevtool.f.style)：推荐 macOS/Linux；Windows 需改绑 WinUSB，当前不推荐 |

独立包统一命名为 `rkdevtool-cli_<version>_<target>.tar.gz`，同时包含 CLI 与 MCP（Windows 为 `.exe`）。桌面安装不会将内置 CLI 加入 `PATH`，[安装路径](docs/cli.md#desktop-distribution)与[目标名称](docs/cli.md#standalone-downloads)见 CLI 文档。macOS 正式发布构建经过签名与公证；Linux 两种架构均在 Ubuntu 22.04 上构建。

### 可以做什么

| 页面     | 功能                                                                                    |
| -------- | --------------------------------------------------------------------------------------- |
| 下载镜像 | 下载 Loader，按分区表或地址烧录镜像；从设备 GPT / Rockchip parameter 填入分区表单       |
| 升级固件 | 索引并校验 `update.img`，安装 Loader IDBlock，再通过 RockUSB 分块写入各分区             |
| 高级功能 | 下载 Boot、解包固件、读取芯片 / Flash / Capability 信息，以及擦除、导出、重启和切换存储 |
| 磁盘烧录 | 仅桌面版与 CLI：将 Rockchip 固件包、原始或压缩整盘镜像写入选定的外置磁盘，并回读校验    |
| ADB 工具 | 交互式终端、远程文件浏览与上传下载、PNG 截图预览和 Android 重启操作；CLI 也提供对应命令 |

桌面和网页共用设备选择、实时日志与进度、表单保存，以及浅色 / 深色 / 跟随系统主题。网页中的固件留在浏览器本地，按需分块读取，支持大于 4 GiB 的包。目录解包需要桌面版或 CLI，网页导出需要浏览器提供保存文件选择器。详见 [WebUSB 能力](docs/web.md#available-capabilities)和 [ADB 要求](docs/adb.md)。

**磁盘烧录**位于桌面侧栏的 ADB 工具之前，单独选择本机磁盘，支持 `.img.xz`、`.img.gz`、`.img.bz2`、`.img.zst`，以及仅包含一个 `.img` 的 ZIP。选择镜像与目标磁盘，核对目标并确认覆盖后，应用会自动准备镜像、按需请求系统授权、写入并回读校验。Rockchip 固件包会转换为 IDBlock、GPT 和分区布局，不会将整个包直接写入盘头；仅适用于 NAND 的固件会被拒绝。覆盖前请阅读 [磁盘烧录说明](docs/disk.md)。

设备发现、Loader / Boot 下载、固件与镜像烧录、解包、分区与设备信息读取、擦除与导出、重启、进入 Maskrom 和切换存储均由 Rust 实现。清空序列号、检测安全模式、导出 Loader 串口日志、请求切换 USB3 同样共用该后端。具体能力取决于开发板 ROM / Loader；检测安全模式需要 Maskrom，WebUSB 无法确认实际协商的 USB 速率。

### 平台与 USB 访问

**WebUSB：**当前支持 macOS 和 Linux，需要 HTTPS / localhost、支持 WebUSB 与 Web Locks 的浏览器，以及明确的设备授权。Maskrom → Loader 切换后可能需要再次授权同一块板子，见[连接与重连说明](docs/web.md#device-and-file-access)。

**Windows 原生桌面版 / CLI / MCP：**需要使用 DriverAssistant 或开发板厂商官方驱动包安装瑞芯微 **Rockusb** 驱动。重新插拔或进入 Maskrom 后，在设备管理器中确认 Rockusb 绑定。RKDevTool 不会内置或自动安装此驱动。

**当前不推荐在 Windows 使用 WebUSB。**默认官方 Rockusb 驱动不支持浏览器 WebUSB。尝试网页版需要自行改绑 WinUSB，会影响官方瑞芯微工具和原生 RKDevTool 访问设备。Windows 常规使用建议保留官方驱动，选择桌面版或 CLI。

<details>
<summary>Windows WebUSB 实验步骤：改绑 WinUSB 与恢复 Rockusb</summary>

<a id="windows-webusb-zh"></a>

此方式属于实验性使用，不在当前 macOS / Linux 网页版支持范围内。仅重新授权浏览器，无法让官方驱动兼容 WebUSB。

1. 关闭占用开发板的 RKDevTool 桌面版、CLI、MCP、官方瑞芯微工具和其他网页。使用 USB 数据线连接处于 Maskrom 的开发板，在设备管理器中记录硬件 ID。瑞芯微厂商 ID 为 `VID_2207`，还需核对产品和接口 ID，确认是目标板。
2. 从 [Zadig 官网](https://zadig.akeo.ie/)下载工具，以管理员权限运行。选择 **Options → List All Devices**，选中目标板的 Rockusb 设备或接口并核对 USB ID。只修改目标板接口，不要选择 USB Hub、键盘、鼠标或复合设备父节点。
3. 选择 **WinUSB**，点击 **Replace Driver**（未安装驱动时可能为 **Install Driver**）。重新连接开发板，在驱动程序详细信息中确认 `WinUSB.sys`。
4. 使用当前版本 Chrome / Edge 打开[网页版](https://rkdevtool.f.style)，点击**连接设备**，选择并授权目标板。驱动安装与浏览器授权是两个独立步骤。
5. Maskrom 与 Loader 可能使用不同 USB 身份。若新身份仍绑定 Rockusb，对该板身份重复配置，再点击**连接设备 / 连接 Loader**重新授权同一块板子。若 RAM Loader 已传输完成，应重新连接以确认就绪，不要重复下载 Loader。

**恢复官方驱动：**关闭网页，在设备管理器中选择目标设备，依次点击**更新驱动程序 → 浏览我的电脑以查找驱动程序 → 让我从计算机上的可用驱动程序列表中选取**，选择官方 Rockchip Rockusb 驱动。若列表中没有，重新安装开发板厂商提供的官方 DriverAssistant 驱动包，再选择 Rockusb。重新连接并确认 `Rockusb.sys` 后，再使用官方工具或原生桌面版 / CLI / MCP。每个改绑过的 USB 身份均需分别恢复。

参考：[Zadig 使用指南](https://github.com/pbatard/libwdi/wiki/Zadig) · [Chrome WebUSB 文档](https://developer.chrome.com/docs/capabilities/usb)。

</details>

**Linux USB 权限：**`.deb` 安装时自动安装瑞芯微 udev 规则并重载 udev。AppImage、独立 CLI/MCP、WebUSB 或源码运行，可在仓库中执行一次以下命令，然后重新连接开发板：

```sh
sudo packaging/linux/install-udev.sh
```

也可将 `packaging/linux/99-rkdevtool-rockchip.rules` 复制到 `/lib/udev/rules.d/`，再执行 `sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=usb`。规则授予瑞芯微 USB 设备（`2207`）访问权限，之后以普通用户启动图形界面。

ADB 使用独立接口和设备选择。请在运行系统的设备上启用 USB 调试并授权主机；Windows 下 **ADB 接口**需要可用的 WinUSB 绑定，不要为 ADB 改绑 RockUSB 接口。标准 Android Bootloader 重启不保证进入 Loader 或 Maskrom。[ADB 使用指南 →](docs/adb.md)

### CLI 与智能体

```sh
rkdevtool-cli --help
rkdevtool-cli ld --json
rkdevtool-cli fi /path/to/update.img --json
rkdevtool-cli --device DEVICE_ID uf /path/to/update.img --dry-run --json
rkdevtool-mcp --transport stdio
```

请使用设备发现返回的确切 ID。`--dry-run` 只预检，不下载 Loader 或写设备。CLI 提供短别名、JSON 结果与 JSONL 进度；MCP 支持 stdio、Streamable HTTP/SSE、进度、任务查询、取消及幂等执行。MCP 默认只读，执行已授权写操作时需启用 `--allow-write` 并明确目标范围。详见 [CLI 示例](docs/cli.md)、[MCP 配置](docs/mcp.md)与 [Agent 接入](docs/agents.md)。

### 源码开发

需要 [Rust](https://rustup.rs/) **1.94+**；GUI / 网页前端需要 [Node.js](https://nodejs.org/) **22.19+**，桌面端还需要 [Tauri 前置依赖](https://v2.tauri.app/start/prerequisites/)。仅构建 CLI/MCP 不需要 Node 或 WebKit。

源码构建需要对 `crates/` 下的三个私有 Git 子模块拥有读取权限：`rkdevtool-rockfile`、`rkdevtool-rockusb` 和 `rkdevtool-rockusb-mock`。请先初始化子模块，再运行 Cargo。

```sh
git submodule update --init --recursive
npm ci
npm run tauri dev

# 构建桌面安装包，内含同架构 CLI。
npm run bundle:desktop

# 独立 Rust 入口。
cargo run -p rkdevtool-cli -- --help
cargo run -p rkdevtool-mcp -- --transport stdio

# 网页开发，访问 http://localhost:1422。
rustup target add wasm32-unknown-unknown
cargo install wasm-pack --locked
npm run dev:web
```

Linux 桌面构建还需要 `libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf`。桌面产物位于 `target/release/bundle/` 或 `target/<triple>/release/bundle/`；`npm run build:web` 生成 `apps/web/dist`。

Rust 工作区分离了 RockUSB 协议与传输、固件格式解析、可移植核心、原生服务、ADB 和 CLI/Tauri/WASM/MCP 适配器。应用不调用、不内置官方 `upgrade_tool` 二进制。共享前端使用 Vue 3 + TypeScript + Vite + vue-i18n。[架构与工程结构 →](docs/architecture.md)

验证命令为 `cargo test --workspace`、`npm test`、`npm run check:boundaries` 和 `npm run check:contracts`。WASM 先执行 `npm run build:wasm`，再运行 `npm run test:wasm`。自动 USB 测试使用模拟设备；真实烧录与系统启动需要另行验证。

## License / 许可证

RKDevTool is licensed under the **GNU General Public License v3.0** (`GPL-3.0-only`). See [LICENSE](LICENSE) for the full text. Third-party dependencies retain their respective licenses.

RKDevTool 采用 **GNU 通用公共许可证第 3 版**（`GPL-3.0-only`），完整条款见 [LICENSE](LICENSE)。第三方依赖保留各自的许可证。

<details>
<summary>Release notes for maintainers / 维护者发布说明</summary>

The [build workflow](.github/workflows/build.yml) builds `main` / `dev` pushes as development artifacts. A `v*` tag builds and publishes desktop installers, CLI/MCP archives and updater metadata. Branch artifacts are for development; macOS branch builds are not notarized. Use Release downloads for distribution.

[构建流程](.github/workflows/build.yml)将 `main` / `dev` 推送构建为开发产物；`v*` tag 构建并发布桌面包、CLI/MCP 压缩包和更新清单。分支产物仅供开发，macOS 分支构建未公证，分发请使用 Release。

| Secret                                                            | Purpose / 用途                                                                                                   |
| ----------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------- |
| `APPLE_CERTIFICATE`                                               | Developer ID Application `.p12`, base64 / 开发者分发证书                                                         |
| `APPLE_CERTIFICATE_PASSWORD`                                      | Certificate export password / 证书导出密码                                                                       |
| `KEYCHAIN_PASSWORD`                                               | Temporary CI keychain / CI 临时钥匙串密码                                                                        |
| `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`                     | Notarization account, [app-specific password](https://appleid.apple.com) and team / 公证账号、应用专用密码与团队 |
| `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Desktop updater signatures / 桌面更新签名                                                                        |

Prepare matching notes under `docs/releases/` before tagging. / 打 tag 前请在 `docs/releases/` 准备对应版本说明。

</details>
