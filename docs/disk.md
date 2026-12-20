# 磁盘烧录 / Disk Flasher

此功能支持桌面版与 CLI，目标是连接到运行 RKDevTool 的电脑上的外置磁盘，包括 SD 卡、通过 USB 读卡器接入的 eMMC 模块和外置 SSD 等存储设备。读卡器需要将介质识别为本机整块磁盘。它与通过 RockUSB 烧录开发板内部存储是两个独立流程，目标选择不会互相替代。网页版暂不提供本机磁盘烧录。

## 支持的镜像

- Rockchip `update.img`：识别 RKFW / RKAF 固件包，按照固件分区参数规划 IDBlock、GPT 和各分区，再逐项写入。仅支持适用于块存储的固件，不会将 NAND / UBI 固件自动转换为 SD 卡系统。
- 原始整盘 `.img`：例如 Armbian 发布的磁盘镜像，按原布局写入。单个文件系统或分区镜像不等同于可启动的整盘镜像。
- Android sparse 镜像：展开 RAW / FILL 数据，并将 DONT_CARE 区域写零。是否为完整可启动磁盘仍取决于输入镜像。
- 压缩镜像：XZ、Gzip、Bzip2、Zstandard，以及包含一个 `.img` 文件的 ZIP。ZIP 中有多个候选镜像时会拒绝写入，需要先明确选择。暂不支持 7z 或 tar 压缩包。

镜像必须适配目标开发板及启动介质。写入校验通过表示磁盘内容与写入计划一致，开发板是否能从目标介质启动仍取决于其启动支持和固件。更大的磁盘不会自动扩大镜像中的文件系统。

## Rockchip 分区布局与限制

`update.img` 是固件容器。应用读取 `parameter.txt`，按声明的地址放置分区镜像，展开 sparse 数据。包内指定了 LBA `0x40` 的 `idblock.img` 时直接使用，否则从 Loader 生成 IDBlock，在 `0x40` 和 `0x440` 各写一份。GPT 布局同时生成主表与备份表，保留启动标志和指定的分区 UUID。此流程不执行 RAM Loader USB 下载。多介质 SSFW 包需要先解包，再选择适用于目标盘的子固件。

GPT 中的 grow 分区延伸到目标盘最后一个可用扇区，但不会扩大分区内的文件系统。旧式 parameter 布局保留其元数据，并清除过期的主 MBR / GPT 数据。Rockchip 固件包写入要求目标为 512 字节逻辑扇区，目前 GPT 目标容量须小于 2 TiB；原始整盘镜像可以使用更大的目标，也支持 4096 字节逻辑扇区。

缺少可支持的分区参数或持久化启动代码的包，以及 NAND / UBI 固件，会在写入前被拒绝。SD、eMMC、SATA 和 NVMe 启动需要开发板启动链本身支持，请为仅面向 NAND 的设备选择厂商提供的专用 SD 镜像。

复用更大的磁盘时，会清除镜像范围之外盘尾残留的旧分区表，避免系统恢复出上一次的 GPT；不会更改镜像内的文件系统大小。这是整盘烧录，不适用于依赖目标盘原有数据的局部恢复。

## 桌面版

1. 通过读卡器或硬盘盒接入目标介质，在 ADB 工具之前打开“磁盘烧录”。SD 卡和 eMMC 模块需由读卡器识别为整块磁盘。
2. 选择镜像，点击“刷新磁盘”，根据名称、容量和完整磁盘路径选择目标。不会默认选择第一块磁盘，系统盘与只读磁盘不可写。
3. 点击“烧录”，在覆盖确认中核对镜像和目标名称、容量及完整磁盘路径，确认后开始。该操作将覆盖目标的分区表和数据，请提前备份。
4. 应用自动准备镜像、按需请求系统授权、写入、同步并回读校验。准备阶段不会改动目标盘；压缩镜像会解压到应用缓存，缓存需要有足够空间且不能位于目标盘。图形界面始终以普通用户运行。等待校验完成，再安全弹出磁盘。

点击取消会在当前操作边界停止。中断或失败后，磁盘可能包含不完整镜像，需要重新检查并确认后再写入；不会自动重试。选择的磁盘被拔出或替换后，旧计划也不能用于另一块磁盘。

准备阶段扫描镜像一次，记录每个源数据块的 SHA-256。写入时随读随校验，直接使用刚校验的同一缓冲区；同步后仅回读磁盘，与实际写入数据的摘要比较，不再重复扫描源镜像。Linux 和 Windows 的提权进程还会重新解析镜像并核对一次完整摘要，确认接收到的源内容与用户确认的计划一致；macOS 的普通用户写盘进程不需要这次跨进程检查。

macOS 可能无法挂载镜像中的 Linux 文件系统，弹出“此电脑不能读取你连接的磁盘”时选择“忽略”，不要初始化磁盘。该弹窗不能证明烧录成功或失败，应以应用中的回读校验结果为准。

## CLI

先列出磁盘，再使用返回的完整 `id`。磁盘命令使用 `--disk`，不使用选择 RockUSB 设备的 `--device`。

```sh
rkdevtool-cli disk list --json
rkdevtool-cli disk inspect ./Armbian.img.xz --disk /dev/disk4 --json
rkdevtool-cli disk write ./Armbian.img.xz --disk /dev/disk4 --dry-run --json
rkdevtool-cli disk write ./Armbian.img.xz --disk /dev/disk4 --confirm /dev/disk4 --yes
```

`/dev/disk4` 只是示例，请替换为实际目标。Linux 常见标识如 `/dev/sdb` 或 `/dev/mmcblk1`，Windows 为 `\\.\PhysicalDriveN`；不要根据编号猜测目标。`disk write` 需要 `--yes` 和与 `--disk` 完全一致的 `--confirm`，`--dry-run` 除外。`disk list`、`disk inspect` 和预检不会请求写盘权限或覆盖磁盘。

默认使用系统应用缓存目录；缓存所在磁盘空间不足时可使用 `--cache-dir`，例如：

```sh
rkdevtool-cli --cache-dir /path/to/large-cache disk write ./update.img.xz \
  --disk /dev/sdb --confirm /dev/sdb --yes --progress=jsonl
```

CLI 与桌面版共用镜像规划、磁盘保护、授权写入和回读校验逻辑。`Ctrl+C` 请求取消后会等待写入停止并释放磁盘。此功能不会安全擦除磁盘未覆盖的区域。

`--json` 将最终结果写入标准输出，`--progress=jsonl` 将阶段进度写入标准错误；`--progress=off` 可关闭进度。`disk` 的别名为 `dk`，子命令别名为 `list (ls)`、`inspect (i)`、`write (w)`。压缩格式按文件内容识别，不依赖扩展名；ZIP 内部路径不会解压到文件系统。加密压缩包、嵌套压缩包不受支持。临时镜像会保留到写入与校验结束，之后在操作或进程结束时清理。

## 系统授权

各原生平台都需要取得目标磁盘的写入授权，具体实现由系统适配层负责，无需额外安装本地服务。

- **macOS：**先使用 `diskutil` 卸载整块目标磁盘并复核身份、容量，再调用系统 `authopen`，仅以 `O_RDWR | O_EXLOCK` 打开所选原始磁盘。系统授权后，普通进程取得磁盘文件描述符；此调用不会创建或截断文件。源镜像读取、Rust 写盘和回读校验始终在普通用户进程中执行。
- **Linux：**通过 `pkexec` / Polkit 授权短期提权写盘进程，桌面会话需要可用的认证代理。无桌面会话的主机可使用具备相应管理员权限的独立 CLI。
- **Windows：**由 UAC 授权短期提权写盘进程，写入前锁定并卸载目标上的卷。其他程序占用目标时可能无法获得独占访问权限。
- **Web / WASM：**浏览器不能直接打开本机原始磁盘，本功能仅提供桌面版与 CLI，不安装本地磁盘服务。WebUSB 开发板烧录仍可使用。

实际写入前还会复核磁盘身份、容量、扇区大小与源镜像元数据，写入的源数据块必须与准备阶段记录的 SHA-256 一致。取消不会回滚已经写入的内容，失败后也不会自动恢复写入或重启开发板。

---

## English

On larger reused targets, unrepresented final partition-table sectors are cleared. Image contents and filesystem sizes remain unchanged. This is a whole-disk workflow, not a partial restore that preserves existing target data.

Desktop and CLI can flash external disks attached to the host computer, such as SD cards, eMMC modules connected through USB readers, and external SSDs. The reader must expose the medium as a whole host disk. This is separate from RockUSB board flashing and uses its own disk selection. Host-disk flashing is not available in the Web edition.

Supported inputs are block-storage Rockchip RKFW/RKAF `update.img` packages, raw whole-disk images such as Armbian `.img`, XZ/Gzip/Bzip2/Zstandard compressed images, and ZIP archives with exactly one `.img` member. NAND-only/UBI firmware is not converted to a bootable SD image; 7z and tar archives are unsupported. Rockchip packages are planned as IDBlock, GPT and partition writes rather than copied verbatim. A larger target does not resize the image's filesystems. Bootability also depends on the board and firmware's support for the chosen medium.

Android sparse inputs expand RAW/FILL chunks and zero DONT_CARE ranges. Compressed formats are detected by content. ZIP paths are never extracted; encrypted or nested archives are unsupported. Temporary images stay in cache through writing and verification and are removed when the operation or process ends.

### Rockchip layout limits

The planner reads `parameter.txt` and places images at their declared offsets. It uses a packaged `idblock.img` at LBA `0x40` or generates two IDBlock copies from the Loader at `0x40` and `0x440`. This does not download a RAM Loader over USB. Both GPT copies preserve boot flags and specified partition UUIDs. Grow partitions respect the reserved tail without resizing filesystems. Legacy layouts retain their metadata and clear stale primary MBR/GPT data. Extract multi-storage SSFW packages first and select the firmware for the intended medium.

Rockchip packages require 512-byte logical sectors and currently support GPT targets below 2 TiB. Complete raw images can use larger targets and 4096-byte sectors. Packages without a supported partition layout or persistent bootloader, and NAND/UBI firmware, are rejected. Writing a package cannot add SD/eMMC/SATA/NVMe boot support to a board's boot chain.

In the desktop sidebar, **Disk Flasher** is before **ADB Tools**. Choose the image and an explicit disk, then click **Flash**. Review the image and target name, capacity and full ID in the overwrite confirmation, then confirm to start. The application automatically prepares the image, requests system authorization when needed, writes, flushes and verifies the disk. Preparation is read-only for the target; compressed input is staged in application cache, which needs enough free space and must not reside on the target. Keep backups of any data you need.

The application obtains authorization for the selected disk write while the GUI stays unprivileged. Each platform uses the authorization mechanism described below. Written data is flushed and read back for verification. Safely eject the disk only after completion. A failed or cancelled write may leave an incomplete image; prepare and confirm again before retrying. Changed or replaced targets invalidate their old plans. Unwritten areas are not securely erased.

Preparation scans the image once to record SHA-256 digests for its source blocks. Writing checks each block as it is read and uses the same checked buffer. Read-back verification scans only the disk and compares it against digests of the bytes actually written, without rescanning the source image. The Linux and Windows privileged worker also reparses the input and checks its complete digest once to bind its source to the user-confirmed plan. The macOS ordinary-process writer does not need this cross-process check.

macOS may show “The disk you attached was not readable by this computer” for Linux filesystems it cannot mount. Choose **Ignore**, rather than initializing the disk. This alert does not determine whether flashing succeeded; use the application's read-back verification result.

### Authorization

Every supported native platform requires authorization to write the selected disk. The platform adapter supplies the mechanism; no additional local service is installed.

- **macOS:** `diskutil` first unmounts the whole target, and its identity and capacity are checked again. The ordinary process then invokes the system `authopen` utility to open only the selected raw disk with `O_RDWR | O_EXLOCK`. System authorization returns the disk file descriptor to that process, without creating or truncating a file. Source-image reading, Rust disk writing and read-back verification all remain in the ordinary user process.
- **Linux:** `pkexec` uses Polkit to authorize a short-lived privileged disk worker, requiring an authentication agent in a desktop session. On a headless host, use the standalone CLI with the necessary administrator privileges.
- **Windows:** UAC authorizes a short-lived privileged disk worker; mounted volumes are locked and dismounted before opening the physical drive. Other programs holding the target open can prevent exclusive access.
- **Web/WASM:** host raw disks are unavailable. Use desktop or CLI; WebUSB board flashing remains available and no local disk-service daemon is installed.

Target identity and geometry and source metadata are checked again before writing. Every source block used for writing must match its prepared SHA-256 digest. Cancellation does not roll back disk data. Failed writes do not resume automatically or reboot a board. `--json` emits the final result on stdout; `--progress=jsonl` streams stages to stderr and `--progress=off` silences progress. Short aliases are `disk (dk)`, `list (ls)`, `inspect (i)` and `write (w)`.

CLI commands are shown above. Replace every sample disk path with the exact `id` from `disk list`; do not guess disk numbers. `disk write` requires both `--yes` and `--confirm` equal to `--disk`, except with `--dry-run`. `--cache-dir` selects a larger staging location, `--progress=jsonl` streams progress, and Ctrl+C waits for cancellation and handle release. See [CLI documentation](cli.md) for output and installation details.
