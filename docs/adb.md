# ADB 工具 / ADB tools

## 中文

桌面版、CLI 和 Web 版支持独立的 ADB 设备选择、Shell、文件浏览与上传下载、
PNG 截图，以及重启到系统、Recovery 或标准 Android Bootloader。ADB 与
RockUSB 是不同协议；重启到 Bootloader 不保证进入 Rockchip Loader 或 Maskrom。

1. 在运行系统的设备上开启 USB 调试，连接数据线，并允许此计算机调试。
2. 打开 **ADB 工具**，使用状态栏右侧的设备控件。桌面版先刷新、选择设备并点击 **连接**；Web 版点击 **刷新** 或 **连接**，
   在浏览器选择器中选中设备并确认后会直接建立 ADB 连接，无需再次点击页面的连接按钮。取消选择会保留现有连接。多设备时必须明确选择目标。
3. **Shell** 使用 xterm.js 交互式 PTY。点击 **打开终端** 后可输入命令，
   Ctrl+C 中断前台程序；终端自动占满可用区域，并随窗口或日志分隔条调整大小。Web 和已有 ADB Server 连接允许保留终端并传输文件；USB 直连模式需先关闭终端。重启前需关闭终端。
4. **文件管理** 默认读取设备当前 ADB 用户的家目录，无法取得时使用 `/`。可浏览设备的绝对路径。上传目标以 `/` 结尾时使用本地文件名；
   下载只支持普通文件。原生端不会覆盖已有下载目标，请选择新文件名。
5. **屏幕截图** 调用 `screencap -p`，验证完整 PNG 后先预览，不立即创建用户文件。可以保存原图，或在本地裁剪、旋转后另行选择位置保存。CLI 截图仍直接写入指定路径。没有 Android
   `screencap` 的 Buildroot/Linux 系统仍可使用 Shell 和文件管理。

原生端使用 Rust `adb_client`，优先复用已运行且拥有对应 USB 设备的本地 ADB Server（仅 `127.0.0.1:5037`）；没有对应服务时直连 USB，不自动启动、停止或重启 `adb`。设备选择绑定具体传输，重复序列号不会自动匹配。
Web 端使用 Tango WebUSB ADB；需要 HTTPS/localhost 和支持 WebUSB 的浏览器。
Web 文件下载和截图保存还需要浏览器的保存文件选择器。USB 调试授权凭据按主机
持久保存；清除应用数据或浏览器站点数据后需要重新授权。

Linux 需要 ADB USB 接口的访问权限。Windows 需要 ADB 接口本身可用的 WinUSB
驱动绑定；这与烧录模式下的官方 Rockusb 驱动不同，请勿为使用 ADB 改绑
RockUSB 接口。Web 无法复用桌面的 ADB Server；已有 Android ADB 工具或其他网页占用接口时，Web 需要先释放该接口。

常用 CLI 示例：

```bash
cargo run -p rkdevtool-cli -- adb devices
cargo run -p rkdevtool-cli -- --device '<ID>' adb info
cargo run -p rkdevtool-cli -- --device '<ID>' adb shell 'uname -a'
cargo run -p rkdevtool-cli -- --device '<ID>' adb ls /sdcard
cargo run -p rkdevtool-cli -- --device '<ID>' adb push ./file.txt /data/local/tmp/file.txt
cargo run -p rkdevtool-cli -- --device '<ID>' adb pull /sdcard/file.txt ./download.txt
cargo run -p rkdevtool-cli -- --device '<ID>' adb screenshot ./screen.png
cargo run -p rkdevtool-cli -- --device '<ID>' adb reboot recovery
```

CLI 的 `adb shell` 执行单条命令并实时输出；交互式 xterm.js 终端位于桌面版
和 Web 页面。实时尺寸同步需要设备支持 shell-v2；旧 ADB PTY 仍支持输入和 Ctrl+C。
旧 ADB Shell 不提供远端退出码时，结果保留 `exit_code: null`。
命令的 JSON 结果与进度分别写入 stdout、stderr。`--dry-run` 仅预检，
不会枚举或访问 USB，也不创建输出文件。

当前原生 ADB 文件传输受上游 sync STAT v1 限制，不支持 4 GiB 及以上的文件。
这与 RockUSB 固件烧录的大文件支持相互独立。

---

## English

Desktop, CLI and Web provide independent ADB target selection, Shell, remote file
browsing, upload/download, PNG screenshots and standard Android reboot targets.
Enable USB debugging and approve the host on the device. Desktop users refresh
and select an exact target before connecting; Web users click **Refresh** or
**Connect**, then select and confirm a device in the browser picker to connect
immediately. No second Connect click is needed; cancelling the picker preserves
an existing connection. RockUSB target selection is independent.

The shared **Shell** page uses an interactive xterm.js PTY with keyboard input,
Ctrl+C and terminal sizing. Web and existing local ADB server connections allow
file transfers alongside the terminal. Direct USB requires closing the terminal first;
rebooting always requires closing it. The CLI
`adb shell` command runs one command with streaming output. Legacy daemons do not
report an exit status; this remains `null`, rather than a fabricated zero.
Live terminal resizing needs shell-v2; legacy PTYs still support input and Ctrl+C.

The file browser starts in the device ADB user's home directory, falling back to
`/` when unavailable. Use absolute remote paths for file operations. An upload destination ending in
`/` uses the selected file's name. Native downloads never overwrite existing
files. GUI screenshots are previewed before saving; crop or rotate locally and choose
where to save the PNG. CLI screenshots still save directly to the specified path.
Screenshots require `screencap -p` and a complete PNG; Buildroot/Linux
devices without Android properties or screencap can still use Shell and files.

Native ADB uses Rust `adb_client` and reuses an already-running local ADB server
at `127.0.0.1:5037` for the exact USB target, otherwise using direct USB. It never
starts, stops or restarts an external `adb` process. Duplicate serials are not
automatically matched between transports.
Browser ADB uses Tango WebUSB with persistent browser credentials. Web downloads
and screenshots require a save-file picker. Linux needs USB interface permissions;
Windows needs a working WinUSB binding on the **ADB interface**, independently of
the official Rockusb driver used in flashing mode. Close other tools claiming
the ADB interface. A standard Bootloader reboot does not guarantee Rockchip
Loader or Maskrom mode.

Native ADB file transfers currently use upstream sync STAT v1 and do not support
files of 4 GiB or larger. This is independent of large RockUSB firmware support.
