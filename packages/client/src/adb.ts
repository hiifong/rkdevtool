export interface AdbDevice {
  id: string;
  serial: string;
  label: string;
  state: "available" | "connected" | "unauthorized" | "offline";
  transport: "usb" | "server";
}
export interface AdbFile {
  name: string;
  path: string;
  kind: "file" | "directory" | "symlink" | "other";
  size: number;
  modified: number;
  mode: number;
}
export type AdbRebootTarget = "system" | "recovery" | "bootloader";
export type AdbRequest =
  | { operation: "info"; device_id: string }
  | { operation: "shell"; device_id: string; command: string }
  | { operation: "list"; device_id: string; path: string }
  | { operation: "push"; device_id: string; source: string; destination: string }
  | { operation: "pull"; device_id: string; source: string; destination: string }
  | { operation: "screenshot"; device_id: string; destination: string }
  | { operation: "capture_screenshot"; device_id: string }
  | { operation: "reboot"; device_id: string; target: AdbRebootTarget };
export interface AdbEvent {
  kind: "stdout" | "stderr" | "log" | "progress" | "terminal";
  data?: string;
  text?: string;
  phase?: string;
  completed?: number;
  total?: number;
}
export interface AdbInfo {
  properties: Record<string, string>;
  home: string;
}
export interface AdbShellResult {
  exit_code: number | null;
  stdout: string;
  stderr: string;
  truncated: boolean;
}
export interface AdbTransferResult {
  bytes: number;
  path: string;
}
export interface AdbScreenshotResult extends AdbTransferResult {
  preview_url: string | null;
}
export interface AdbScreenshotCapture {
  bytes: number;
  preview_url: string;
}
export interface AdbTerminalOptions {
  cols: number;
  rows: number;
}
export interface AdbTerminalSession {
  write(data: string): Promise<void>;
  resize(cols: number, rows: number): Promise<void>;
  close(): Promise<void>;
  readonly closed: Promise<void>;
}

/** ADB is independent of RockUSB selection; each operation binds an exact target. */
export interface AdbClient {
  readonly fileTransfer: boolean;
  /** The selected transport can multiplex a terminal and a separate operation. */
  readonly concurrentTerminal: boolean;
  /** Browser hosts can explicitly show their USB permission picker from a user click. */
  listDevices(options?: { requestPermission?: boolean }): Promise<AdbDevice[]>;
  /** User-initiated browser selection followed by connection; null means the picker was cancelled. */
  connectFromPicker?(): Promise<AdbDevice | null>;
  /** Receive the current exact connection immediately, then its changes. */
  onConnectionChanged?(listener: (device: AdbDevice | null) => void): () => void;
  connect(deviceId?: string): Promise<AdbDevice>;
  disconnect(): Promise<void>;
  run<T>(request: AdbRequest, onEvent: (event: AdbEvent) => void): Promise<T>;
  openTerminal(
    deviceId: string,
    options: AdbTerminalOptions,
    onData: (data: string | Uint8Array) => void,
  ): Promise<AdbTerminalSession>;
  cancel(): Promise<void>;
  cancelTerminal(): Promise<void>;
  /** Save a captured or locally edited PNG after the user chooses a destination. */
  saveScreenshot(dataUrl: string, destination: string): Promise<void>;
  releasePreview(url: string): void;
}
