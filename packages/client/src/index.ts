export interface RockusbDevice {
  location_id: string;
  mode: string;
  label: string;
}
export interface DeviceSnapshot {
  revision: number;
  devices: RockusbDevice[];
  selected_device_id: string | null;
  busy: boolean;
  connection_request?: { device_id: string; mode: "Loader"; reason: "loader_download" };
}
export interface ToolInfo {
  version: string;
}
export interface FirmwareInfo {
  format: string;
  firmware_version: string;
  loader_version: string;
  chip_family: string;
}
export interface DownloadRowPayload {
  enabled: boolean;
  storage: string;
  address: string;
  name: string;
  path: string;
}
export interface DownloadExecutePayload {
  rows: DownloadRowPayload[];
  force_by_address: boolean;
}
export interface ActionParams {
  boot_path?: string;
  start_sector?: string;
  sector_count?: string;
  output_path?: string;
}
export interface CurrentStorageInfo {
  no: number;
  name: string;
}
export interface DevicePartitionInfo {
  name: string;
  address: string;
}
export interface DevicePartitionTable {
  partitions: DevicePartitionInfo[];
  storage: CurrentStorageInfo | null;
}
export interface ToolLogEvent {
  text: string;
  level: "default" | "info" | "success" | "error";
  update?: boolean;
  progress_id?: string;
}
export interface InputRef {
  id: string;
  name: string;
  size: number;
}
export interface ClientCapabilities {
  connect: boolean;
  directoryExtraction: boolean;
  exportImage: boolean;
  appUpdates: boolean;
  nativePaths: boolean;
}
export interface DialogOptions {
  title?: string;
  kind?: string;
  defaultPath?: string;
  filters?: { name: string; extensions: string[] }[];
  directory?: boolean;
  multiple?: boolean;
  okLabel?: string;
  cancelLabel?: string;
}
export interface UpdateInfo {
  version: string;
  body?: string;
}
export interface UpdateProgress {
  stage: "downloading" | "installing";
  downloaded: number;
  total: number;
}
export type Unsubscribe = () => void;

/** Presentation contract shared by the desktop and browser entry points. */
export interface AppClient {
  readonly adb?: import("./adb").AdbClient;
  readonly disk?: import("./disk").DiskClient;
  readonly capabilities: ClientCapabilities;
  connect(): Promise<void>;
  getToolInfo(): Promise<ToolInfo>;
  listDevices(): Promise<DeviceSnapshot>;
  selectDevice(id: string | null): Promise<DeviceSnapshot>;
  partitionList(): Promise<DevicePartitionTable>;
  upgradeFirmware(path: string, noReset?: boolean): Promise<void>;
  downloadBoot(path: string): Promise<void>;
  downloadExecute(payload: DownloadExecutePayload): Promise<void>;
  parseFirmware(path: string): Promise<FirmwareInfo>;
  extractFirmware(path: string, output: string): Promise<string>;
  readChipInfo(): Promise<string>;
  runAction(action: string, params?: ActionParams): Promise<string>;
  getCurrentStorage(): Promise<CurrentStorageInfo>;
  isToolBusy(): Promise<boolean>;
  onDevices(callback: (snapshot: DeviceSnapshot) => void): Promise<Unsubscribe>;
  onLog(callback: (event: ToolLogEvent) => void): Promise<Unsubscribe>;
}
export type {
  AdbDevice,
  AdbFile,
  AdbRebootTarget,
  AdbRequest,
  AdbEvent,
  AdbInfo,
  AdbShellResult,
  AdbTransferResult,
  AdbScreenshotResult,
  AdbScreenshotCapture,
  AdbClient,
  AdbTerminalOptions,
  AdbTerminalSession,
} from "./adb";
export type { PhysicalDisk, PreparedDisk, DiskEvent, DiskClient } from "./disk";
/** Host services; shared components import no Tauri or browser USB APIs. */
export interface PlatformServices {
  version(): Promise<string>;
  openUrl(url: string): Promise<void>;
  pickFile(title?: string, options?: { allowEmpty?: boolean }): Promise<InputRef | null>;
  displayPath(id: string): string;
  open(options: DialogOptions): Promise<string | string[] | null>;
  save(options: DialogOptions): Promise<string | null>;
  message(text: string, options?: DialogOptions): Promise<void>;
  ask(text: string, options?: DialogOptions): Promise<boolean>;
  join(parent: string, child: string): Promise<string>;
  checkUpdate(): Promise<UpdateInfo | null>;
  installUpdate(progress: (progress: UpdateProgress) => void): Promise<void>;
  closeUpdate(): Promise<void>;
  relaunch(): Promise<void>;
}
let runtime: { client: AppClient; platform: PlatformServices } | undefined;
export function configureRuntime(client: AppClient, platform: PlatformServices) {
  runtime = { client, platform };
}
export function getClient(): AppClient {
  if (!runtime) throw new Error("Application client is not configured");
  return runtime.client;
}
export function getPlatform(): PlatformServices {
  if (!runtime) throw new Error("Platform services are not configured");
  return runtime.platform;
}
export type {
  DeviceDescriptor,
  DeviceQuery,
  ImageRow,
  NativeError,
  OperationRequest,
  PreparedOperation,
  TaskEvent,
  TaskProgress,
  TaskSnapshot,
  TaskState,
} from "./generated";
