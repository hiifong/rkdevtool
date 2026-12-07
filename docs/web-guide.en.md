# Web app user guide

Flash Rockchip boards through RockUSB directly from your browser. Firmware is processed locally in the browser and is not uploaded to an application server.

Screenshots show interface examples in Chinese; the app also offers English. Actual partition layouts and images depend on your board and firmware.

## Before you start

- Use macOS or Linux with a current Chrome or Edge browser supporting WebUSB and Web Locks. Open the app over HTTPS; localhost works for local development.
- Prepare firmware for your exact board, a USB data cable and stable power. Flashing overwrites the target storage, so back up its data first.
- Close desktop flashing tools, command-line tools and other tabs that use the board.
- Linux also requires USB read/write permission. From the project source root, run `sudo packaging/linux/install-udev.sh` to install the rule, then reconnect the board.

Windows is currently outside the recommended web environment. Browser WebUSB cannot use the official Rockusb driver. Experimental use requires rebinding to WinUSB, which affects access by official tools and the native desktop app, CLI and MCP server. Keep the official driver and use the [desktop app or CLI](https://github.com/hiifong/rkdevtool/releases). If you specifically need WebUSB, see the [Windows driver setup and restoration steps](https://github.com/hiifong/rkdevtool#windows-webusb-en).

## Connect your board

1. Follow your board vendor's instructions to enter Maskrom or Loader mode and connect the USB port intended for flashing.
2. Click **Connect device** in the bottom status bar, then select and authorize the board in the browser picker.
3. If several boards are connected, confirm the target using the device list at the bottom right.

**Maskrom** usually needs a Loader downloaded to RAM first. **Loader** means a loading program is running, and the app probes whether its commands are ready. Some Loaders retain a Maskrom USB descriptor, so the status bar may still show Maskrom; check the log for confirmation that Loader commands are ready.

A mode change can expose a new USB identity. If the app shows **Connect Loader** or asks for authorization again, select the same board. Automatic reconnection depends on existing permission and a trustworthy device identity; it cannot always avoid the picker.

![Connect device, target selection and theme controls in the bottom status bar](images/web-guide/connection.png)

## Download a Loader

1. Open **Advanced** and choose the board vendor's Loader in the **Boot** row, such as `MiniLoaderAll.bin` or `download.bin`.
2. Click **Download** and wait for RAM transfer and Loader readiness. A standalone Loader download does not request a device reboot and does not install the complete firmware to storage.
3. If RAM transfer completed but a connection is required, click **Connect Loader** and authorize the same board. Do not repeatedly download the Loader.

After authorization, click the original **Execute** or **Upgrade** action again. The app checks the selected inputs again and does not automatically resume persistent writes. To replace a running Loader, enter Maskrom first.

The Advanced page also supports clearing the stored serial number, checking
secure mode in Maskrom, saving the Loader's serial log and requesting USB3.
These operations use Rust/WebUSB and depend on the device's capabilities. Log
export opens a save-file picker. After a USB3 request, click **Connect device**
if new authorization is needed; browsers cannot confirm negotiated USB speed.

![Boot file selection and the Loader download action on the Advanced page](images/web-guide/advanced.png)

## Download partition images

Use this page when you have separate partition images.

1. Once the Loader is ready, open **Download Image** and click **Partition table**. The app reads GPT or Rockchip parameter metadata and fills in partition names, addresses and storage types. File selections for matching existing rows are preserved.
2. Select an image for each partition you want to write and enable its row. Use **＋** in the table header to add a row and the trash icon to remove one.
3. Normal mode writes by partition name. Match the names to the device's partition table and select the intended storage type when needed.
4. Enable **Force write by address** only when you know the target LBA. Addresses use sectors, for example `0x00004000`, rather than byte offsets.
5. Click **Execute**. Partition writes begin only after all selected images and ranges pass preflight. A successful image batch requests one reboot. Selecting only a Loader row downloads it to RAM.

![Partition configuration, Partition table and Execute controls on the Download Image page](images/web-guide/download-image.png)

## Upgrade complete firmware

1. Open **Upgrade Firmware** and select the complete `update.img` for the board. Version and chip information are read from the firmware file.
2. Confirm the target and click **Upgrade**. In Maskrom, the app downloads the package's Loader first. If a usable Loader is already running, it is reused.
3. Follow the separate progress stages: preflight, Loader IDBlock, partition tables, partition writes and reset. Preflight reads and checks images, so large packages need time.
4. Wait for **Firmware upgrade succeeded**. Keep the page open and maintain USB and power connections during writes. The app requests a reboot after a successful upgrade. A successful system boot also depends on matching firmware and hardware.

The web app reads the selected file directly; you do not need to extract it to a host directory first. Use the desktop app or CLI for unsupported features such as extracting firmware to a local directory.

![update.img selection, firmware information and the Upgrade action on the Upgrade Firmware page](images/web-guide/upgrade-firmware.png)

## ADB tools

ADB communicates with a board running its operating system, independently of RockUSB flashing mode. Enable USB debugging, open **ADB Tools**, click **Refresh** or **Connect**, then select and confirm the device in the browser picker to connect immediately. No second Connect click is required. Approve debugging on the device if prompted; cancelling the picker preserves an existing connection.

Use the device selector and connection controls on the right of the status bar. Open the **Shell** terminal for interactive xterm.js input and output. Ctrl+C interrupts the foreground program; the terminal fills the available area and resizes with the window and log divider. Close the terminal before using files or rebooting. **Files** supports absolute remote paths and upload/download of regular files; **Screenshot** saves a PNG through `screencap`. Buildroot/Linux devices without Android properties still support Shell and files, while screenshots need `screencap`.

On Windows, ADB driver requirements apply to the ADB interface; do not rebind the RockUSB flashing interface for ADB. File saving needs a supported save-file picker. See the [ADB guide](https://github.com/hiifong/rkdevtool/blob/main/docs/adb.md).

## Everyday controls

- Download configurations, upgrade file records and Advanced file records are saved in the current browser. Filenames survive a refresh, but browser file access does not. Click **…** to select those files again.
- The bottom status bar offers **Follow system, Light and Dark** themes. Language controls are at the bottom of the sidebar.
- Drag the divider above the log to resize it. Log lines stay on one line and scroll horizontally. Use the copy icon in its header to copy all logs.

## Troubleshooting

- **No device or Access denied:** check the cable, USB port, device mode and other tools holding the board. On Linux, check udev permissions; on Windows, check the driver binding. Browser authorization cannot replace system permissions or a compatible driver.
- **USB transfer timed out / transfer error:** do not repeatedly start writes. Check the connection and power. If RAM transfer was incomplete and the device state is uncertain, power-cycle and use the vendor's procedure to re-enter Maskrom before reconnecting.
- **Repeated connection requests after Loader download:** click **Connect Loader** and select the original board. When RAM transfer has completed, authorization verifies readiness instead of repeating the download.
- **“Choose again” after refresh:** browser file access cannot be restored from a saved filename. Select the original file again.
- **Permission required after changing the URL:** USB permissions belong to an origin. Localhost, 127.0.0.1 and the hosted domain require separate authorization.

## Collect logs and get help

Use the log copy icon and include the complete log in [GitHub Issues](https://github.com/hiifong/rkdevtool/issues), along with the app version, operating system, browser version, chip and storage type, firmware source and reproduction steps. If flashing succeeds but the system does not boot, include the serial boot log too. Remove personal information such as local paths or serial numbers before sharing.
