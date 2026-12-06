import{E as e,F as t,H as n,L as r,N as i,O as a,P as ee,Q as o,T as s,Y as c,a as l,b as u,c as te,d,et as ne,j as f,n as re,o as p,r as m,s as h,t as g,tt as _,v,w as y,x as b}from"./package-TUS8m-yN.js";var ie=`# Web 版使用教程

直接在浏览器中使用 RockUSB 为瑞芯微开发板烧录。固件在本地浏览器中处理，不会上传到应用服务器。

下方截图为界面示例，实际分区布局和镜像以开发板及固件为准。

## 开始前

- 使用 macOS 或 Linux，以及支持 WebUSB、Web Locks 的新版 Chrome 或 Edge。通过 HTTPS 打开网页，本地开发可使用 localhost。
- 准备对应开发板的固件、支持数据传输的 USB 线和稳定电源。烧录会覆盖目标存储中的数据，请先备份。
- 关闭占用开发板的桌面烧录工具、命令行工具及其他网页。
- Linux 还需要 USB 读写权限。从项目源码根目录执行 \`sudo packaging/linux/install-udev.sh\` 安装规则，再重新插拔开发板。

Windows 目前不属于 Web 版推荐使用环境。浏览器无法使用官方 Rockusb 驱动；实验性使用需要改绑为 WinUSB，这会影响官方工具及原生桌面版、CLI、MCP 访问设备。建议保留官方驱动，使用[桌面版或 CLI](https://github.com/hiifong/rkdevtool/releases)。确需尝试时，参阅 [Windows 驱动改绑与恢复步骤](https://github.com/hiifong/rkdevtool#windows-webusb-zh)。

## 连接开发板

1. 按开发板厂商的说明进入 Maskrom 或 Loader 模式，连接用于烧录的 USB 接口。
2. 点击底部状态栏的 **连接设备**，在浏览器选择器中选择并授权这块开发板。
3. 有多块设备时，通过右下角列表确认当前目标。

**Maskrom** 通常需要先将 Loader 下载到内存；**Loader** 表示设备正在运行加载程序，应用会探测其命令是否就绪。部分 Loader 会保留 Maskrom 的 USB 描述符，此时状态栏仍可能显示 Maskrom，以日志中的 Loader 命令就绪结果为准。

模式切换后，浏览器可能将设备视为新的 USB 身份。看到 **连接 Loader** 或重新授权提示时，选择同一块板。自动重连需要已有授权和可靠的设备身份，不能保证每次免确认。

![底部状态栏中的连接设备按钮、目标设备选择和主题切换](images/web-guide/connection.png)

## 下载 Loader

1. 打开 **高级功能**，在 **Boot** 行选择板厂提供的 Loader，例如 \`MiniLoaderAll.bin\` 或 \`download.bin\`。
2. 点击 **下载**，等待 RAM 传输及 Loader 就绪。单独下载 Loader 不会主动重启设备，也不等于已把完整固件写入存储。
3. 若提示 RAM 传输完成但需要连接，点击 **连接 Loader**，重新授权同一块板；不要反复下载 Loader。

完成重新授权后，点击原来的 **执行** 或 **升级** 继续；应用会重新检查待写入内容，不会自动恢复持久写入。如果要替换当前正在运行的 Loader，先进入 Maskrom。

![高级功能页面的 Boot 文件选择和下载 Loader 入口](images/web-guide/advanced.png)

## 下载镜像

适合已有独立分区镜像的情况。

1. Loader 就绪后，打开 **下载镜像**，点击 **设备分区表**，读取 GPT 或 Rockchip parameter 并填充名称、地址和存储类型。已有匹配项的文件选择会保留。
2. 为需要写入的分区选择镜像，勾选相应行。使用表头的 **＋** 新增配置，行末垃圾桶删除配置。
3. 普通模式按分区名称写入；确认名字与设备分区表一致。需要指定存储时选择相应类型。
4. 只有明确知道目标 LBA 时才勾选 **强制按地址写**，地址以扇区为单位，例如 \`0x00004000\`，不是字节偏移。
5. 点击 **执行**。全部镜像及写入范围通过检查后才开始分区写入，整批成功后重启一次。只选择 Loader 行时仅下载到 RAM。

![下载镜像页面的分区配置、设备分区表和执行入口](images/web-guide/download-image.png)

## 升级固件

1. 打开 **升级固件**，选择对应开发板的完整 \`update.img\`。版本和芯片信息从固件文件中读取。
2. 确认目标设备后点击 **升级**。Maskrom 下会先下载包内 Loader；已有可用 Loader 时复用当前 Loader。
3. 查看分阶段进度：预检查、Loader IDBlock、分区表、各分区写入和设备重启。预检查会读取并检查镜像，较大的包需要等待。
4. 等待 **Firmware upgrade succeeded**。写入期间保持网页打开和 USB、电源连接；升级成功后应用请求设备重启。系统能否正常启动还取决于固件与硬件是否匹配。

Web 版直接读取所选文件，不需要先解包到主机目录。将固件解包到本地目录等未支持的功能，请使用桌面版或 CLI。

![升级固件页面的 update.img 选择、固件信息和升级按钮](images/web-guide/upgrade-firmware.png)

## ADB 工具

ADB 用于与已经运行系统的开发板交互，与烧录模式下的 RockUSB 独立。

1. 开启设备的 USB 调试，打开 **ADB 工具** 并点击状态栏右侧的 **刷新** 或 **连接**，在浏览器中选择设备并确认后会直接连接，不需要再次点击页面的连接按钮；设备弹出调试授权时选择允许。取消选择会保留现有连接。
2. 在 **Shell** 中点击 **打开终端**，即可使用 xterm.js 交互式终端。Ctrl+C 中断前台程序，终端会随窗口和日志分隔条自动调整大小。结束终端后再使用其他操作。
3. 在 **文件管理** 中浏览绝对路径，上传本地文件或下载设备上的普通文件；**屏幕截图** 可通过 \`screencap\` 保存 PNG。
4. Buildroot/Linux 系统没有 Android 属性时仍可使用 Shell 和文件；没有 \`screencap\` 时无法截图。

ADB 的 Windows 驱动要求针对 ADB 接口，不需要改绑烧录模式的 RockUSB 接口。文件保存需要浏览器支持保存文件选择器，详情见 [ADB 使用说明](https://github.com/hiifong/rkdevtool/blob/main/docs/adb.md)。

## 常用设置

- 下载镜像配置、升级文件选择记录及高级功能的文件记录会保存在当前浏览器中。刷新后文件名仍在，但浏览器不会恢复文件访问权限，需要点击 **…** 重新选择文件。
- 底部状态栏可切换 **跟随系统、浅色、深色**；语言切换位于左侧栏下方。
- 拖动日志区上方分隔条调整高度；日志保持单行，可横向滚动。右上角复制图标可一键复制全部日志。

## 故障排查

- **找不到设备或 Access denied**：先检查 USB 线、接口、设备模式及其他工具是否占用设备；Linux 检查 udev 权限，Windows 检查驱动绑定。浏览器授权不能替代系统权限或驱动。
- **USB transfer timed out / transfer error**：不要重复点击写入。检查连接和供电；如果 Loader 传输未完成、设备状态不确定，断电后按板厂方式重新进入 Maskrom 再连接。
- **下载后一直要求连接**：点击 **连接 Loader** 并选择原开发板。RAM 传输已经完成时，重新授权用于验证就绪，不必再次下载。
- **刷新后显示“请重新选择”**：这是浏览器的文件权限限制，重新选择原文件即可。
- **换网址后需要再次授权**：USB 授权按网页来源保存；localhost、127.0.0.1 和正式域名分别授权。

## 收集日志与反馈

点击日志区的复制图标，向 [GitHub Issues](https://github.com/hiifong/rkdevtool/issues) 提供完整日志、应用版本、操作系统、浏览器版本、芯片与存储类型、固件来源和复现步骤。若烧录成功却不能开机，也请提供串口启动日志；分享前可去掉路径、序列号等个人信息。
`,ae=`# Web app user guide

Flash Rockchip boards through RockUSB directly from your browser. Firmware is processed locally in the browser and is not uploaded to an application server.

Screenshots show interface examples in Chinese; the app also offers English. Actual partition layouts and images depend on your board and firmware.

## Before you start

- Use macOS or Linux with a current Chrome or Edge browser supporting WebUSB and Web Locks. Open the app over HTTPS; localhost works for local development.
- Prepare firmware for your exact board, a USB data cable and stable power. Flashing overwrites the target storage, so back up its data first.
- Close desktop flashing tools, command-line tools and other tabs that use the board.
- Linux also requires USB read/write permission. From the project source root, run \`sudo packaging/linux/install-udev.sh\` to install the rule, then reconnect the board.

Windows is currently outside the recommended web environment. Browser WebUSB cannot use the official Rockusb driver. Experimental use requires rebinding to WinUSB, which affects access by official tools and the native desktop app, CLI and MCP server. Keep the official driver and use the [desktop app or CLI](https://github.com/hiifong/rkdevtool/releases). If you specifically need WebUSB, see the [Windows driver setup and restoration steps](https://github.com/hiifong/rkdevtool#windows-webusb-en).

## Connect your board

1. Follow your board vendor's instructions to enter Maskrom or Loader mode and connect the USB port intended for flashing.
2. Click **Connect device** in the bottom status bar, then select and authorize the board in the browser picker.
3. If several boards are connected, confirm the target using the device list at the bottom right.

**Maskrom** usually needs a Loader downloaded to RAM first. **Loader** means a loading program is running, and the app probes whether its commands are ready. Some Loaders retain a Maskrom USB descriptor, so the status bar may still show Maskrom; check the log for confirmation that Loader commands are ready.

A mode change can expose a new USB identity. If the app shows **Connect Loader** or asks for authorization again, select the same board. Automatic reconnection depends on existing permission and a trustworthy device identity; it cannot always avoid the picker.

![Connect device, target selection and theme controls in the bottom status bar](images/web-guide/connection.png)

## Download a Loader

1. Open **Advanced** and choose the board vendor's Loader in the **Boot** row, such as \`MiniLoaderAll.bin\` or \`download.bin\`.
2. Click **Download** and wait for RAM transfer and Loader readiness. A standalone Loader download does not request a device reboot and does not install the complete firmware to storage.
3. If RAM transfer completed but a connection is required, click **Connect Loader** and authorize the same board. Do not repeatedly download the Loader.

After authorization, click the original **Execute** or **Upgrade** action again. The app checks the selected inputs again and does not automatically resume persistent writes. To replace a running Loader, enter Maskrom first.

![Boot file selection and the Loader download action on the Advanced page](images/web-guide/advanced.png)

## Download partition images

Use this page when you have separate partition images.

1. Once the Loader is ready, open **Download Image** and click **Partition table**. The app reads GPT or Rockchip parameter metadata and fills in partition names, addresses and storage types. File selections for matching existing rows are preserved.
2. Select an image for each partition you want to write and enable its row. Use **＋** in the table header to add a row and the trash icon to remove one.
3. Normal mode writes by partition name. Match the names to the device's partition table and select the intended storage type when needed.
4. Enable **Force write by address** only when you know the target LBA. Addresses use sectors, for example \`0x00004000\`, rather than byte offsets.
5. Click **Execute**. Partition writes begin only after all selected images and ranges pass preflight. A successful image batch requests one reboot. Selecting only a Loader row downloads it to RAM.

![Partition configuration, Partition table and Execute controls on the Download Image page](images/web-guide/download-image.png)

## Upgrade complete firmware

1. Open **Upgrade Firmware** and select the complete \`update.img\` for the board. Version and chip information are read from the firmware file.
2. Confirm the target and click **Upgrade**. In Maskrom, the app downloads the package's Loader first. If a usable Loader is already running, it is reused.
3. Follow the separate progress stages: preflight, Loader IDBlock, partition tables, partition writes and reset. Preflight reads and checks images, so large packages need time.
4. Wait for **Firmware upgrade succeeded**. Keep the page open and maintain USB and power connections during writes. The app requests a reboot after a successful upgrade. A successful system boot also depends on matching firmware and hardware.

The web app reads the selected file directly; you do not need to extract it to a host directory first. Use the desktop app or CLI for unsupported features such as extracting firmware to a local directory.

![update.img selection, firmware information and the Upgrade action on the Upgrade Firmware page](images/web-guide/upgrade-firmware.png)

## ADB tools

ADB communicates with a board running its operating system, independently of RockUSB flashing mode. Enable USB debugging, open **ADB Tools**, click **Refresh** or **Connect**, then select and confirm the device in the browser picker to connect immediately. No second Connect click is required. Approve debugging on the device if prompted; cancelling the picker preserves an existing connection.

Use the device selector and connection controls on the right of the status bar. Open the **Shell** terminal for interactive xterm.js input and output. Ctrl+C interrupts the foreground program; the terminal fills the available area and resizes with the window and log divider. Close the terminal before using files or rebooting. **Files** supports absolute remote paths and upload/download of regular files; **Screenshot** saves a PNG through \`screencap\`. Buildroot/Linux devices without Android properties still support Shell and files, while screenshots need \`screencap\`.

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
`,x=``+new URL(`connection-Dbqoz8Qq.png`,import.meta.url).href,S=``+new URL(`advanced-zZ9fR802.png`,import.meta.url).href,C=``+new URL(`download-image-JPbZUSbZ.png`,import.meta.url).href,w=``+new URL(`upgrade-firmware-TUqbmSwI.png`,import.meta.url).href;function T(e,t){let n=document.createElement(`template`);n.innerHTML=l(e,t);let r=n.content.querySelector(`h1`)?.textContent??`RKDevTool`;n.content.querySelector(`h1`)?.remove();for(let e of n.content.querySelectorAll(`img`)){let t=document.createElement(`figure`),n=document.createElement(`a`);n.href=e.getAttribute(`src`)??``,n.target=`_blank`,n.rel=`noopener noreferrer`;let r=document.createElement(`figcaption`);r.textContent=e.alt;let i=e.parentElement;i?.tagName===`P`&&i.childNodes.length===1?i.replaceWith(t):e.replaceWith(t),n.append(e),t.append(n,r)}let i=[],a=``;for(let e of n.content.childNodes){if(e instanceof Element&&e.tagName===`H2`){i.push({id:`section-${i.length+1}`,title:e.textContent??``,html:``});continue}let t=document.createElement(`div`);t.append(e.cloneNode(!0));let n=i[i.length-1];n?n.html+=t.innerHTML:a+=t.innerHTML}return{title:r,introduction:a,sections:i}}var E={class:`guide-skip`,href:`#guide-content`},D={class:`guide-header__inner`},O={class:`guide-brand`,href:`../`},k={class:`guide-header__controls`},A={class:`guide-language`,role:`group`,"aria-label":`Language / 语言`},j=[`aria-pressed`],M=[`aria-pressed`],N={class:`guide-back`,href:`../`},P={class:`guide-layout`},F={class:`guide-toc`},I={open:``},L=[`aria-label`],R=[`href`,`aria-current`],z={class:`guide-toc__number`},B=[`href`],oe={id:`guide-content`,class:`guide-content`,tabindex:`-1`},V={class:`guide-hero`},H={class:`guide-hero__eyebrow`},U=[`innerHTML`],W={class:`guide-hero__image-hint`},G={class:`guide-hero__actions`},K={href:`#section-5`},q={href:`#section-4`},se=[`aria-labelledby`],ce={class:`guide-section__heading`},le={"aria-hidden":`true`},ue=[`id`],de=[`innerHTML`],J={class:`guide-footer`},fe={class:`guide-footer__version`},pe={href:`https://github.com/hiifong/rkdevtool/issues`,target:`_blank`,rel:`noopener noreferrer`};d(p(a({__name:`GuideApp`,setup(a){let{locale:l,setLocale:d,t:p}=te(),m=c(null),h=c(null),Y=c(80),X=null,Z=c(`section-1`),me={"images/web-guide/connection.png":{src:x,width:1280,height:56},"images/web-guide/advanced.png":{src:S,width:1280,height:800},"images/web-guide/download-image.png":{src:C,width:1280,height:800},"images/web-guide/upgrade-firmware.png":{src:w,width:1280,height:800}},Q=u(()=>T(l.value===`zh-CN`?ie:ae,me)),he=u(()=>`https://github.com/hiifong/rkdevtool/blob/main/docs/web-guide.${l.value}.md`);function $(){if(!m.value)return;let e=m.value.getBoundingClientRect().top+Y.value+24,t=Q.value.sections[0]?.id;for(let n of Q.value.sections){let r=m.value.querySelector(`#${n.id}`);r&&r.getBoundingClientRect().top<=e&&(t=n.id)}t&&(Z.value=t)}return n(Q,async e=>{document.title=`${e.title} · RKDevTool`,await f(),$()},{immediate:!0}),i(async()=>{await f();let e=()=>{Y.value=h.value?.getBoundingClientRect().height??80};e(),X=new ResizeObserver(e),h.value&&X.observe(h.value),await f(),/^#section-\d+$/.test(location.hash)&&m.value?.querySelector(location.hash)?.scrollIntoView(),$()}),ee(()=>X?.disconnect()),(n,i)=>(t(),y(`div`,{ref_key:`scroller`,ref:m,class:`guide-app`,style:ne({"--guide-header-offset":`${Y.value+24}px`}),onScrollPassive:$},[b(`a`,E,_(o(p)(`guide.skip`)),1),b(`header`,{ref_key:`header`,ref:h,class:`guide-header`},[b(`div`,D,[b(`a`,O,[i[3]||=b(`span`,{class:`guide-brand__mark`,"aria-hidden":`true`},`RK`,-1),b(`span`,null,[i[2]||=b(`strong`,null,`RKDevTool`,-1),b(`small`,null,_(o(p)(`guide.label`)),1)])]),b(`div`,k,[b(`div`,A,[b(`button`,{type:`button`,"aria-pressed":o(l)===`zh-CN`,onClick:i[0]||=e=>o(d)(`zh-CN`)},` 中文 `,8,j),b(`button`,{type:`button`,"aria-pressed":o(l)===`en`,onClick:i[1]||=e=>o(d)(`en`)},` EN `,8,M)]),e(o(re)),b(`a`,N,[b(`span`,null,_(o(p)(`guide.back`)),1),i[4]||=b(`svg`,{viewBox:`0 0 24 24`,fill:`none`,stroke:`currentColor`,"stroke-width":`1.8`,"stroke-linecap":`round`,"stroke-linejoin":`round`,"aria-hidden":`true`},[b(`path`,{d:`M5 12h14m-6-6 6 6-6 6`})],-1)])])])],512),b(`div`,P,[b(`aside`,F,[b(`details`,I,[b(`summary`,null,_(o(p)(`guide.contents`)),1),b(`nav`,{"aria-label":o(p)(`guide.contents`)},[(t(!0),y(v,null,r(Q.value.sections,(e,n)=>(t(),y(`a`,{key:e.id,href:`#${e.id}`,"aria-current":Z.value===e.id?`location`:void 0},[b(`span`,z,_(String(n+1).padStart(2,`0`)),1),s(_(e.title),1)],8,R))),128))],8,L)]),b(`a`,{class:`guide-toc__source`,href:he.value,target:`_blank`,rel:`noopener noreferrer`},_(o(p)(`guide.source`))+` ↗`,9,B)]),b(`main`,oe,[b(`div`,V,[b(`p`,H,[i[5]||=s(` WEBUSB · RUST / WASM `,-1),b(`span`,null,`v`+_(o(g).version),1)]),b(`h1`,null,_(Q.value.title),1),b(`div`,{class:`guide-hero__intro guide-markdown`,innerHTML:Q.value.introduction},null,8,U),b(`p`,W,_(o(p)(`guide.imageHint`)),1),b(`div`,G,[b(`a`,K,[s(_(o(p)(`guide.quickUpgrade`))+` `,1),i[6]||=b(`span`,{"aria-hidden":`true`},`↓`,-1)]),b(`a`,q,[s(_(o(p)(`guide.quickDownload`))+` `,1),i[7]||=b(`span`,{"aria-hidden":`true`},`↓`,-1)])])]),(t(!0),y(v,null,r(Q.value.sections,(e,n)=>(t(),y(`section`,{key:e.id,class:`guide-section`,"aria-labelledby":e.id},[b(`div`,ce,[b(`span`,le,_(String(n+1).padStart(2,`0`)),1),b(`h2`,{id:e.id,tabindex:`-1`},_(e.title),9,ue)]),b(`div`,{class:`guide-markdown`,innerHTML:e.html},null,8,de)],8,se))),128)),b(`footer`,J,[b(`span`,null,[i[8]||=s(`RKDevTool `,-1),b(`span`,fe,`v`+_(o(g).version),1)]),b(`a`,pe,_(o(p)(`guide.feedback`))+` ↗`,1)])])])],36))}}),[[`__scopeId`,`data-v-6af4d869`]])).use(h()).use(m()).mount(`#app`);