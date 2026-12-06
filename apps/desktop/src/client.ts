import { reactive } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { createDesktopAdbClient } from "./adb";
import type {
  ActionParams,
  AppClient,
  ClientCapabilities,
  CurrentStorageInfo,
  DeviceSnapshot,
  FirmwareInfo,
  OperationRequest,
  ToolInfo,
  ToolLogEvent,
} from "@rkdevtool/client";

type Request = OperationRequest extends infer R
  ? R extends { device_id: string }
    ? Omit<R, "device_id">
    : never
  : never;
type StorageResult = { index: number; name: string; label: string };
type PartitionsResult = { partitions: { name: string; start_sector: number }[] };

export interface DesktopIpc {
  invoke<T>(command: string, args?: Record<string, unknown>): Promise<T>;
  listen<T>(event: string, callback: (event: { payload: T }) => void): Promise<() => void>;
}
const defaultIpc: DesktopIpc = { invoke, listen };

async function callIpc<T>(
  ipc: DesktopIpc,
  command: string,
  args?: Record<string, unknown>,
): Promise<T> {
  try {
    return await ipc.invoke<T>(command, args);
  } catch (error) {
    if (error instanceof Error) throw error;
    if (error && typeof error === "object" && "message" in error) {
      const native = error as { message: unknown; code?: unknown };
      throw Object.assign(new Error(String(native.message)), { code: native.code });
    }
    throw new Error(String(error));
  }
}

function sector(text: string | undefined, fallback?: number): number {
  if (!text?.trim()) {
    if (fallback !== undefined) return fallback;
    throw new Error("A sector value is required");
  }
  const value = text.trim();
  if (!/^(?:0x[\da-f]+|\d+)$/i.test(value)) throw new Error(`Invalid sector value: ${value}`);
  const parsed = Number(value);
  if (!Number.isSafeInteger(parsed) || parsed < 0)
    throw new Error("Sector value exceeds the supported range");
  return parsed;
}

function storageInfo(storage: StorageResult): CurrentStorageInfo {
  const numbers = [1, 2, 3, 4, 5, 6, 7, 8, 6, 5, 9, 10, 0];
  const names = [
    "FLASH",
    "EMMC",
    "SD",
    "SD1",
    "SPINOR",
    "SPINAND",
    "RAM",
    "USB",
    "SPINAND",
    "SPINOR",
    "SATA",
    "PCIE",
    "UFS",
  ];
  if (!Number.isInteger(storage.index) || names[storage.index] === undefined)
    throw new Error("Unknown device storage index");
  return { no: numbers[storage.index]!, name: names[storage.index]! };
}

function hex(bytes: number[]): string {
  return bytes.map((byte) => byte.toString(16).padStart(2, "0")).join(" ");
}

/** All desktop IPC is contained in this adapter. */
export function createDesktopClient(ipc: DesktopIpc = defaultIpc): AppClient {
  const capabilities = reactive<ClientCapabilities>({
    connect: false,
    directoryExtraction: true,
    exportImage: true,
    legacyTools: false,
    appUpdates: true,
    nativePaths: true,
  });
  const call = <T>(command: string, args?: Record<string, unknown>) =>
    callIpc<T>(ipc, command, args);
  let observedSnapshot: DeviceSnapshot | undefined;
  function observe(snapshot: DeviceSnapshot): DeviceSnapshot {
    if (!observedSnapshot || snapshot.revision > observedSnapshot.revision)
      observedSnapshot = snapshot;
    return snapshot;
  }
  const logListeners = new Set<(event: ToolLogEvent) => void>();
  const publish = (text: string) => {
    for (const listener of logListeners) listener({ text, level: "info" });
    return text;
  };
  async function selected(): Promise<string> {
    // Capture the target already delivered to the view. A newer backend selection
    // must never silently replace the board that the user is looking at.
    const deviceId = observedSnapshot?.selected_device_id;
    if (!deviceId) throw new Error("Select a RockUSB device first");
    const current = await call<DeviceSnapshot>("get_device_snapshot");
    if (current.selected_device_id !== deviceId) {
      throw Object.assign(
        new Error("The selected device changed; refresh the device selection before retrying"),
        { code: "target_changed" },
      );
    }
    return deviceId;
  }
  async function runOn<T>(deviceId: string, request: Request): Promise<T> {
    return call<T>("native_run", {
      request: { ...request, device_id: deviceId } satisfies OperationRequest,
    });
  }
  async function run<T>(request: Request): Promise<T> {
    return runOn<T>(await selected(), request);
  }
  async function currentStorage(deviceId?: string) {
    return storageInfo(
      await runOn<StorageResult>(deviceId ?? (await selected()), {
        operation: "query",
        query: "storage",
      }),
    );
  }
  async function readChipInfo() {
    const result = await run<{ chip: number[] }>({ operation: "query", query: "chip_info" });
    return publish(`Chip Info: [${hex(result.chip)}]`);
  }
  async function runAction(action: string, params: ActionParams = {}): Promise<string> {
    const queries = {
      "read-flash-id": "flash_id",
      "read-flash-info": "flash_info",
      "read-capability": "capability",
      "test-device": "test",
    } as const;
    const query = queries[action as keyof typeof queries];
    if (query) return publish(JSON.stringify(await run({ operation: "query", query })));
    if (action === "read-chip-info") return readChipInfo();
    if (action === "get-current-storage") return publish(JSON.stringify(await currentStorage()));
    if (action === "reboot-device" || action === "enter-maskrom") {
      return JSON.stringify(
        await run({ operation: "reboot", maskrom: action === "enter-maskrom" }),
      );
    }
    if (action === "switch-storage") {
      return JSON.stringify(
        await run({ operation: "switch_storage", storage: params.start_sector?.trim() || "1" }),
      );
    }
    if (action === "erase-sector") {
      return JSON.stringify(
        await run({
          operation: "erase",
          partition: null,
          start: sector(params.start_sector, 0),
          count: sector(params.sector_count, 1),
          all: false,
        }),
      );
    }
    if (action === "erase-all")
      return JSON.stringify(
        await run({ operation: "erase", partition: null, start: null, count: null, all: true }),
      );
    if (action === "export-image") {
      if (!params.output_path) throw new Error("Output path is required");
      return JSON.stringify(
        await run({
          operation: "export",
          path: params.output_path,
          start: sector(params.start_sector, 0),
          count: params.sector_count?.trim() ? sector(params.sector_count) : null,
        }),
      );
    }
    if (
      ["clear-serial", "detect-secure-mode", "export-serial-log", "switch-usb3"].includes(action)
    ) {
      const result = await call<{ output: string }>("run_legacy", {
        deviceId: await selected(),
        action,
        params,
      });
      return result.output;
    }
    throw new Error(`Unsupported action: ${action}`);
  }
  return {
    adb: createDesktopAdbClient(ipc),
    capabilities,
    connect: async () => {},
    getToolInfo: async () => {
      try {
        const info = await call<ToolInfo>("get_tool_info");
        capabilities.legacyTools = info.legacy_available === true;
        return info;
      } catch (error) {
        capabilities.legacyTools = false;
        throw error;
      }
    },
    listDevices: async () => observe(await call<DeviceSnapshot>("get_device_snapshot")),
    selectDevice: async (locationId) =>
      observe(await call<DeviceSnapshot>("select_device", { locationId })),
    partitionList: async () => {
      const device = await selected();
      const result = await runOn<PartitionsResult>(device, {
        operation: "query",
        query: "partitions",
      });
      const storage = await currentStorage(device);
      return {
        partitions: result.partitions.map((partition) => ({
          name: partition.name,
          address: `0x${partition.start_sector.toString(16).padStart(8, "0")}`,
        })),
        storage,
      };
    },
    upgradeFirmware: async (path, noReset = false) => {
      await run({ operation: "upgrade", path, no_reboot: noReset, verify: false });
    },
    downloadBoot: async (path) => {
      await run({ operation: "download_loader", path });
    },
    downloadExecute: async (payload) => {
      await run({
        operation: "download_images",
        rows: payload.rows,
        force_by_address: payload.force_by_address,
        no_reboot: false,
        verify: false,
      });
    },
    parseFirmware: (path) => call<FirmwareInfo>("parse_firmware", { path }),
    extractFirmware: (path, outputDir) => call<string>("extract_firmware", { path, outputDir }),
    readChipInfo,
    runAction,
    getCurrentStorage: () => currentStorage(),
    isToolBusy: async () => (await call<DeviceSnapshot>("get_device_snapshot")).busy,
    onDevices: (callback) =>
      ipc.listen<DeviceSnapshot>("devices-updated", (event) => callback(observe(event.payload))),
    onLog: async (callback) => {
      logListeners.add(callback);
      try {
        const stop = await ipc.listen<ToolLogEvent>("tool-log", (event) => callback(event.payload));
        return () => {
          stop();
          logListeners.delete(callback);
        };
      } catch (error) {
        logListeners.delete(callback);
        throw error;
      }
    },
  };
}
