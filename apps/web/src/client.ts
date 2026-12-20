import packageInfo from "../package.json" with { type: "json" };
import type {
  ActionParams,
  AppClient,
  CurrentStorageInfo,
  DeviceSnapshot,
  DownloadExecutePayload,
  RockusbDevice,
  ToolLogEvent,
} from "@rkdevtool/client";
import { BrowserResources } from "./resources";
import {
  availableUsb,
  BrowserUsbBridge,
  deviceSerial,
  hasRockusbBulkInterface,
  isRockusbDevice,
  requestRockchipDevice,
  type UsbDevice,
  type UsbManager,
} from "./usb";
import {
  loadBrowserWasm,
  type BrowserOperationEvent,
  type BrowserPlan,
  type BrowserSession,
  type BrowserWasm,
} from "./wasm";

type Bridge = Pick<BrowserUsbBridge, "device" | "open" | "close" | "isConnected">;
type BridgeTiming = { transferTimeout?: number; cleanupTimeout?: number };
type LoaderAttempt = {
  id: string;
  device: UsbDevice;
  stage: "validating" | "attempted" | "transferred";
};
type Storage = { index: number; name: string; label: string };
type Partitions = {
  partitions: { name: string; start_sector: number; sector_count: number | null }[];
};
export interface BrowserClientDependencies {
  usb?: () => UsbManager;
  requestDevice?: (manager: UsbManager) => Promise<UsbDevice>;
  bridge?: (manager: UsbManager, device: UsbDevice, timing?: BridgeTiming) => Bridge;
  wasm?: () => Promise<BrowserWasm>;
  lock?: <T>(task: () => Promise<T>) => Promise<T>;
  version?: string;
  exportImage?: boolean;
}

function failure(error: unknown): Error {
  if (error instanceof Error) return error;
  if (error && typeof error === "object" && "message" in error) {
    const details = error as { code?: unknown; message: unknown };
    return Object.assign(new Error(String(details.message)), { code: details.code });
  }
  return new Error(String(error));
}

function sector(text: string | undefined, fallback?: number, hexadecimal = false): number {
  const value = text?.trim();
  if (!value) {
    if (fallback !== undefined) return fallback;
    throw new Error("A sector value is required");
  }
  const valid = hexadecimal ? /^(?:0x)?[\da-f]+$/i : /^(?:0x[\da-f]+|\d+)$/i;
  if (!valid.test(value)) throw new Error(`Invalid sector value: ${value}`);
  const parsed = hexadecimal ? Number.parseInt(value.replace(/^0x/i, ""), 16) : Number(value);
  if (!Number.isSafeInteger(parsed) || parsed < 0)
    throw new Error("Sector value exceeds the supported range");
  return parsed;
}

function mode(device: UsbDevice): string {
  return ((device.usbVersionSubminor ?? 0) & 1) === 0 ? "Maskrom" : "Loader";
}

function storageInfo(storage: Storage): CurrentStorageInfo {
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

function exactStorage(storage: Storage): string {
  return (
    [
      "FLASH",
      "EMMC",
      "SD",
      "SD1",
      "RAW-SPI-NOR",
      "RAW-SPI-NAND",
      "RAM",
      "MTD-BLK-NAND",
      "MTD-BLK-SPI-NAND",
      "MTD-BLK-SPI-NOR",
      "SATA",
      "PCIE",
      "UFS",
    ][storage.index] ??
    (() => {
      throw new Error("Unknown device storage index");
    })()
  );
}

function quantity(value: number): string {
  for (const [scale, unit] of [
    [2 ** 30, "GiB"],
    [2 ** 20, "MiB"],
    [2 ** 10, "KiB"],
  ] as const) {
    if (value >= scale) return `${(value / scale).toFixed(2)} ${unit}`;
  }
  return `${value} B`;
}

function operationLog(event: BrowserOperationEvent, operationId: string): ToolLogEvent {
  const loaderPhase = ["download_loader", "waiting_for_loader", "loader_ready"].includes(
    event.stage,
  );
  const total = event.stage === "waiting_for_loader" ? null : event.total;
  const determinate =
    !["idblock_retry", "loader_transferred"].includes(event.stage) &&
    total !== undefined &&
    total !== null &&
    total > 0;
  let text = event.message;
  if (event.target && (loaderPhase || determinate)) text += ` [${event.target}]`;
  if (determinate) {
    const percent = Math.min(100, Math.floor((event.completed / total) * 100));
    if (
      [
        "download_loader",
        "hash_source",
        "check_source",
        "write_idblock",
        "write_gpt",
        "write_partition",
        "verify_partition",
        "completed",
        "export",
      ].includes(event.stage)
    ) {
      text += `: ${quantity(event.completed)} / ${quantity(total)} (${percent}%)`;
    } else if (event.stage === "erase") text += `: ${event.completed} / ${total} (${percent}%)`;
    else text += ` (${percent}%)`;
  }
  const update = loaderPhase || determinate;
  const stage = event.stage === "loader_ready" ? "waiting_for_loader" : event.stage;
  return {
    text,
    level: event.error ? "error" : "default",
    update,
    ...(update ? { progress_id: JSON.stringify([operationId, stage, event.target ?? null]) } : {}),
  };
}

async function browserLock<T>(task: () => Promise<T>): Promise<T> {
  const locks = globalThis.navigator?.locks;
  if (!locks)
    throw new Error(
      "This browser cannot coordinate USB access across tabs; use a current Chrome or Edge version",
    );
  // Device IDs are intentionally opaque per tab. One origin-wide lock also
  // protects boards without a trustworthy USB serial number.
  return locks.request(
    "rkdevtool-webusb",
    { mode: "exclusive", ifAvailable: true },
    async (lock) => {
      if (!lock)
        throw Object.assign(new Error("Another RKDevTool tab is using USB"), {
          code: "device_busy",
        });
      return task();
    },
  );
}

/** Browser lifecycle and resource routing. Flash algorithms remain in WASM/core. */
export function createBrowserClient(
  resources: BrowserResources,
  dependencies: BrowserClientDependencies = {},
): AppClient & { cancel(): void } {
  const devicesById = new Map<string, UsbDevice>();
  const ids = new WeakMap<UsbDevice, string>();
  // A bridge may prove that a new USB object replaced the selected one before
  // getDevices drops the old enumeration. Do not expose that stale object as a
  // second target or let it overwrite the selected identity.
  const replacedDevices = new WeakSet<UsbDevice>();
  const verifiedLoaders = new WeakSet<UsbDevice>();
  const disconnects = new WeakMap<UsbDevice, number>();
  const loaderAttempts = new WeakMap<UsbDevice, LoaderAttempt>();
  const sessionAttempts = new WeakMap<BrowserSession, LoaderAttempt>();
  const sessionBridges = new WeakMap<BrowserSession, { bridge: Bridge; original: UsbDevice }>();
  const deviceListeners = new Set<(snapshot: DeviceSnapshot) => void>();
  const logListeners = new Set<(event: ToolLogEvent) => void>();
  const wasm = dependencies.wasm ?? loadBrowserWasm;
  const withLock = dependencies.lock ?? browserLock;
  let manager: UsbManager | undefined;
  let selected: string | null = null;
  let devices: RockusbDevice[] = [];
  let revision = 1;
  let busy = false;
  let scan = 0;
  let activeSession: BrowserSession | undefined;
  let cancellationRequested = false;
  let pendingMaskrom:
    | { id: string; device: UsbDevice; serial?: string; notice?: string; afterDisconnect?: number }
    | undefined;
  let pendingLoader: LoaderAttempt | undefined;
  let connectionRequest: DeviceSnapshot["connection_request"];

  function setConnectionRequest(request: DeviceSnapshot["connection_request"]) {
    if (JSON.stringify(request) === JSON.stringify(connectionRequest)) return;
    connectionRequest = request;
    publish();
  }
  function clearPendingLoader() {
    pendingLoader = undefined;
    setConnectionRequest(undefined);
  }
  function requestLoaderConnection(attempt: LoaderAttempt) {
    setConnectionRequest({ device_id: attempt.id, mode: "Loader", reason: "loader_download" });
  }
  function couldBePendingLoader(device: UsbDevice): boolean {
    if (!pendingLoader) return false;
    if (pendingLoader.device === device) return true;
    const pendingSerial = deviceSerial(pendingLoader.device);
    const serial = deviceSerial(device);
    // A different trustworthy board serial proves this is another target.
    // Unknown identities remain guarded until an explicit selection and probe;
    // this never authorizes automatic reconnection or resumes a prior write.
    return !pendingSerial || !serial || pendingSerial === serial;
  }

  // A usbplug may expose Loader commands while retaining its Maskrom descriptor.
  // Runtime capability protects operations; the UI reports the USB descriptor,
  // matching native enumeration rather than relabeling it after a handshake.
  function operationMode(device: UsbDevice): string {
    return verifiedLoaders.has(device) ? "Loader" : mode(device);
  }
  function bridgeFor(device: UsbDevice, timing?: BridgeTiming): Bridge {
    return (
      dependencies.bridge?.(usb(), device, timing) ?? new BrowserUsbBridge(usb(), device, timing)
    );
  }
  function flashSectors(value: unknown): number | undefined {
    const sectors = (value as { sectors?: unknown } | null)?.sectors;
    return typeof sectors === "number" && Number.isSafeInteger(sectors) && sectors > 0
      ? sectors
      : undefined;
  }
  function confirmLoader(device: UsbDevice) {
    verifiedLoaders.add(device);
    loaderAttempts.delete(device);
    if (pendingLoader?.device === device) clearPendingLoader();
  }
  function invalidateSessionMode(session: BrowserSession) {
    const binding = sessionBridges.get(session);
    if (!binding) return;
    for (const device of [binding.original, binding.bridge.device]) {
      verifiedLoaders.delete(device);
      loaderAttempts.delete(device);
      if (pendingLoader?.device === device) clearPendingLoader();
    }
  }

  function snapshot(): DeviceSnapshot {
    return {
      revision,
      devices: devices.map((device) => ({ ...device })),
      selected_device_id: selected,
      busy,
      ...(connectionRequest ? { connection_request: { ...connectionRequest } } : {}),
    };
  }
  function publish() {
    revision += 1;
    const value = snapshot();
    for (const callback of deviceListeners) {
      try {
        callback(value);
      } catch (error) {
        console.warn(error);
      }
    }
  }
  function log(event: ToolLogEvent) {
    for (const callback of logListeners) {
      try {
        callback(event);
      } catch (error) {
        console.warn(error);
      }
    }
  }
  function identity(device: UsbDevice): string {
    let id = ids.get(device);
    if (!id) {
      id = `webusb:${crypto.randomUUID()}`;
      ids.set(device, id);
    }
    return id;
  }
  function usb(): UsbManager {
    if (!manager) {
      manager = (dependencies.usb ?? availableUsb)();
      const refresh = () => {
        void refreshDevices().catch((error) =>
          log({ text: failure(error).message, level: "error" }),
        );
      };
      manager.addEventListener("connect", refresh);
      manager.addEventListener("disconnect", (event) => {
        disconnects.set(event.device, (disconnects.get(event.device) ?? 0) + 1);
        verifiedLoaders.delete(event.device);
        loaderAttempts.delete(event.device);
        refresh();
      });
    }
    return manager;
  }
  async function refreshDevices(): Promise<DeviceSnapshot> {
    const current = ++scan;
    const connected = (await usb().getDevices()).filter(
      (device) => isRockusbDevice(device) && !replacedDevices.has(device),
    );
    if (current !== scan) return snapshot();
    const pending = pendingMaskrom;
    if (pending && selected === pending.id) {
      // USB permissions can span modes, but descriptors/objects may change.
      // Keep the explicit target unless the old object or a unique nonempty
      // serial proves that an authorized Maskrom device is the same board.
      const originalReady =
        pending.afterDisconnect === undefined ||
        (disconnects.get(pending.device) ?? 0) > pending.afterDisconnect;
      let target = connected.find(
        (device) => device === pending.device && originalReady && mode(device) === "Maskrom",
      );
      const matches = pending.serial
        ? connected.filter((device) => deviceSerial(device) === pending.serial)
        : [];
      if (
        !target &&
        matches.length === 1 &&
        (matches[0] !== pending.device || originalReady) &&
        mode(matches[0]!) === "Maskrom"
      )
        target = matches[0];
      if (target) {
        ids.set(target, pending.id);
        pendingMaskrom = undefined;
        log({ text: "Reconnected to the selected board in Maskrom mode", level: "success" });
      } else {
        const notice =
          matches.length > 1
            ? "Multiple authorized devices share the selected board's serial number. Click Connect and explicitly select the board again."
            : connected.some((device) => device !== pending.device && !matches.includes(device))
              ? "The board's new USB identity could not be verified. Click Connect and select the same board to authorize its Maskrom connection."
              : undefined;
        if (notice && pending.notice !== notice) {
          pending.notice = notice;
          log({ text: notice, level: "info" });
        }
      }
    }
    devicesById.clear();
    const next = connected
      .filter((device) => !(pendingMaskrom?.device === device && selected === pendingMaskrom.id))
      .map((device) => {
        const id = identity(device);
        devicesById.set(id, device);
        const currentMode = mode(device);
        return {
          location_id: id,
          mode: currentMode,
          label: `${device.productName || "Rockchip"} : ${currentMode.toUpperCase()} (${id.slice(-8)})`,
        };
      })
      .sort((left, right) => left.location_id.localeCompare(right.location_id));
    if (JSON.stringify(next) !== JSON.stringify(devices)) {
      devices = next;
      publish();
    }
    return snapshot();
  }
  function acquire(): { id: string; device: UsbDevice } {
    if (busy)
      throw Object.assign(new Error("Another browser operation is already running"), {
        code: "device_busy",
      });
    if (!selected) throw new Error("Click Connect and select a RockUSB device first");
    const device = devicesById.get(selected);
    if (!device)
      throw Object.assign(
        new Error("The selected device is disconnected; explicitly select the target board again"),
        { code: "device_disconnected" },
      );
    return { id: selected, device };
  }
  function checkCancellation() {
    if (cancellationRequested)
      throw Object.assign(new Error("Operation cancelled"), { code: "cancelled" });
  }
  /** A WASM call owns one token; a browser operation can span many calls. */
  function cancellableSession(session: BrowserSession): BrowserSession {
    const invoke = <T>(task: () => Promise<T>): Promise<T> => {
      checkCancellation();
      return task();
    };
    return {
      query: (kind) => invoke(() => session.query(kind)),
      switchStorage: (storage) => invoke(() => session.switchStorage(storage)),
      clearSerial: () => invoke(() => session.clearSerial()),
      switchUsb3: () => invoke(() => session.switchUsb3()),
      exportSerialLog: (sink) => invoke(() => session.exportSerialLog(sink)),
      downloadLoader: (blob) => invoke(() => session.downloadLoader(blob)),
      prepareFirmware: (blob, verify, noReboot) =>
        invoke(() => session.prepareFirmware(blob, verify, noReboot)),
      prepareImage: (blob, request) => invoke(() => session.prepareImage(blob, request)),
      executePlan: (blob, id) => invoke(() => session.executePlan(blob, id)),
      erase: (start, count) => invoke(() => session.erase(start, count)),
      reset: (maskrom) => invoke(() => session.reset(maskrom)),
      exportImage: (sink, start, count) => invoke(() => session.exportImage(sink, start, count)),
      cancel: () => session.cancel(),
      free: () => session.free(),
    };
  }
  async function run<T>(
    task: (session: BrowserSession, device: UsbDevice) => Promise<T>,
    options: {
      validate?: (device: UsbDevice) => void;
      cleanupWarningOnSuccess?: boolean;
    } = {},
  ): Promise<T> {
    const target = acquire();
    options.validate?.(target.device);
    cancellationRequested = false;
    busy = true;
    publish();
    try {
      return await withLock(async () => {
        const bridge = bridgeFor(target.device);
        let session: BrowserSession | undefined;
        let operationFailed = false;
        try {
          await bridge.open();
          const bindings = await wasm();
          checkCancellation();
          const operationId = crypto.randomUUID();
          session = cancellableSession(
            new bindings.WebSession(bridge, target.id, (event) => {
              const attempt = session && sessionAttempts.get(session);
              if (
                !event.error &&
                event.stage === "download_loader" &&
                attempt?.stage === "validating"
              ) {
                attempt.stage = "attempted";
                loaderAttempts.set(attempt.device, attempt);
              }
              if (
                !event.error &&
                event.stage === "loader_transferred" &&
                event.completed === 1 &&
                event.total === 1 &&
                attempt
              ) {
                attempt.stage = "transferred";
                pendingLoader = attempt;
              }
              if (
                !event.error &&
                event.stage === "loader_ready" &&
                event.completed === 1 &&
                event.total === 1 &&
                bridge.isConnected()
              ) {
                confirmLoader(bridge.device);
                if (attempt) {
                  loaderAttempts.delete(attempt.device);
                  if (pendingLoader === attempt) clearPendingLoader();
                }
              }
              log(operationLog(event, operationId));
            }),
          );
          sessionBridges.set(session, { bridge, original: target.device });
          activeSession = session;
          const result = await task(session, target.device);
          checkCancellation();
          // Only the bridge may establish a new identity within an operation,
          // after matching the original object or a unique trusted serial.
          return result;
        } catch (error) {
          operationFailed = true;
          throw error;
        } finally {
          activeSession = undefined;
          if (bridge.isConnected()) {
            if (bridge.device !== target.device) {
              replacedDevices.add(target.device);
              ids.delete(target.device);
            }
            ids.set(bridge.device, target.id);
          }
          const cleanupErrors: Error[] = [];
          try {
            await session?.free();
          } catch (error) {
            cleanupErrors.push(failure(error));
          }
          try {
            await bridge.close();
          } catch (error) {
            cleanupErrors.push(failure(error));
          }
          for (const error of operationFailed || options.cleanupWarningOnSuccess
            ? cleanupErrors
            : cleanupErrors.slice(1)) {
            log(
              options.cleanupWarningOnSuccess && !operationFailed
                ? {
                    text: `Reset succeeded; USB cleanup needs attention: ${error.message}`,
                    level: "info",
                  }
                : { text: `USB cleanup failed: ${error.message}`, level: "error" },
            );
          }
          if (!operationFailed && !options.cleanupWarningOnSuccess && cleanupErrors.length)
            throw cleanupErrors[0];
        }
      });
    } catch (error) {
      const normalized = failure(error);
      log({
        text: normalized.message,
        level:
          (normalized as Error & { code?: string }).code === "reconnect_required"
            ? "info"
            : "error",
      });
      throw normalized;
    } finally {
      busy = false;
      publish();
      await refreshDevices().catch(() => {});
    }
  }
  async function query<T>(session: BrowserSession, kind: string): Promise<T> {
    const result = await session.query(kind);
    const binding = sessionBridges.get(session);
    if (kind === "flash_info" && flashSectors(result) && binding?.bridge.isConnected())
      confirmLoader(binding.bridge.device);
    return result as T;
  }
  async function currentStorage(session: BrowserSession): Promise<Storage> {
    return query<Storage>(session, "storage");
  }
  async function requireLoaderFlash(session: BrowserSession) {
    if (!flashSectors(await query<unknown>(session, "flash_info"))) {
      throw new Error(
        "The current Loader returned invalid flash geometry; reconnect the board before continuing",
      );
    }
    if (!sessionBridges.get(session)?.bridge.isConnected()) {
      throw Object.assign(
        new Error("The selected Loader disconnected during its readiness probe"),
        { code: "device_disconnected" },
      );
    }
  }
  function allowRamDownload(device: UsbDevice) {
    const attempt =
      loaderAttempts.get(device) ?? (couldBePendingLoader(device) ? pendingLoader : undefined);
    if (attempt) {
      if (attempt.stage === "transferred") requestLoaderConnection(attempt);
      throw Object.assign(
        new Error(
          "A RAM Loader transfer was already attempted. Click Connect and select the same board to verify its Loader; do not download it again. Power-cycle into Maskrom if verification cannot succeed.",
        ),
        { code: attempt.stage === "transferred" ? "reconnect_required" : "loader_state_uncertain" },
      );
    }
  }
  async function downloadRamLoader(session: BrowserSession, blob: Blob) {
    const binding = sessionBridges.get(session)!;
    allowRamDownload(binding.bridge.device);
    const attempt: LoaderAttempt = {
      id: identity(binding.original),
      device: binding.bridge.device,
      stage: "validating",
    };
    sessionAttempts.set(session, attempt);
    try {
      await session.downloadLoader(blob);
      if (!binding.bridge.isConnected())
        throw Object.assign(
          new Error("The Loader disconnected before readiness could be confirmed"),
          { code: "reconnect_required" },
        );
      confirmLoader(binding.bridge.device);
      loaderAttempts.delete(attempt.device);
      if (pendingLoader === attempt) clearPendingLoader();
    } catch (error) {
      // Core validates the complete Loader before emitting its first transfer
      // event. A malformed file can be corrected without resetting the board.
      if (attempt.stage === "validating") throw error;
      if (attempt.stage === "transferred") {
        const code = error && typeof error === "object" && "code" in error ? error.code : undefined;
        if (
          code === undefined ||
          ["reconnect_required", "device_disconnected", "transport"].includes(String(code))
        ) {
          requestLoaderConnection(attempt);
          throw Object.assign(
            new Error(
              "Loader was sent to RAM. Click Connect and select the same board to verify readiness; do not download it again.",
            ),
            { code: "reconnect_required", cause: error },
          );
        }
      } else {
        log({
          text: "RAM Loader transfer did not complete. Its state is uncertain; reconnect to verify the Loader or power-cycle into Maskrom before retrying.",
          level: "info",
        });
      }
      throw error;
    } finally {
      sessionAttempts.delete(session);
    }
  }
  async function resetSession(session: BrowserSession, maskrom: boolean) {
    await session.reset(maskrom);
    invalidateSessionMode(session);
  }
  async function probeSelectedLoader(device: UsbDevice) {
    const checkpointMatches = couldBePendingLoader(device);
    if (pendingLoader && !checkpointMatches) setConnectionRequest(undefined);
    if (!hasRockusbBulkInterface(device)) {
      // Selecting the same old control-only object does not prove that an
      // attempted transfer was undone. A disconnect clears its local attempt;
      // a freshly selected control-only Maskrom object can then start again.
      if (mode(device) === "Maskrom" && !loaderAttempts.has(device) && checkpointMatches)
        clearPendingLoader();
      return;
    }
    const checkpoint = pendingLoader;
    const previousRequest = connectionRequest;
    const previousAttempt = loaderAttempts.get(device);
    let checkedBridge: Bridge | undefined;
    // This is an independent, bounded, read-only session. A failed probe never
    // becomes a Maskrom write in that session or a retry of a sent RAM Loader.
    try {
      await withLock(async () => {
        const bridge = bridgeFor(device, { transferTimeout: 2_000, cleanupTimeout: 2_000 });
        checkedBridge = bridge;
        let session: BrowserSession | undefined;
        let operationFailed = false;
        try {
          await bridge.open();
          const bindings = await wasm();
          session = new bindings.WebSession(bridge, identity(device), () => {});
          sessionBridges.set(session, { bridge, original: device });
          await requireLoaderFlash(session);
        } catch (error) {
          operationFailed = true;
          throw error;
        } finally {
          const cleanupErrors: Error[] = [];
          try {
            await session?.free();
          } catch (error) {
            cleanupErrors.push(failure(error));
          }
          try {
            await bridge.close();
          } catch (error) {
            cleanupErrors.push(failure(error));
          }
          for (const error of operationFailed ? cleanupErrors : cleanupErrors.slice(1)) {
            log({
              text: `Loader probe USB cleanup needs attention: ${error.message}`,
              level: "info",
            });
          }
          if (!operationFailed && cleanupErrors.length) throw cleanupErrors[0];
        }
      });
      if (!checkedBridge?.isConnected() || !verifiedLoaders.has(device)) {
        throw Object.assign(
          new Error("The selected Loader disconnected before its readiness probe finished"),
          { code: "device_disconnected" },
        );
      }
      if (checkpointMatches) clearPendingLoader();
      log({
        text:
          mode(device) === "Maskrom"
            ? "Loader commands are available; the device's reported USB mode is Maskrom"
            : "The selected device's Loader is ready",
        level: "success",
      });
    } catch (error) {
      verifiedLoaders.delete(device);
      if (checkpoint) pendingLoader = checkpoint;
      setConnectionRequest(previousRequest);
      if (previousAttempt) loaderAttempts.set(device, previousAttempt);
      if (pendingLoader && checkpointMatches) loaderAttempts.set(device, pendingLoader);
      log({
        text: `Loader probe did not confirm readiness: ${failure(error).message}. ${
          pendingLoader && checkpointMatches
            ? "The RAM Loader was already sent; reconnect the same board or power-cycle into Maskrom."
            : "The USB descriptor mode is retained."
        }`,
        level: "info",
      });
    }
  }
  async function downloadBatch(
    session: BrowserSession,
    device: UsbDevice,
    payload: DownloadExecutePayload,
  ) {
    const rows = payload.rows.filter((row) => row.enabled);
    if (!rows.length) throw new Error("Enable at least one image");
    const loaderRows = rows.filter((row) => /^(?:loader|bootloader)$/i.test(row.name));
    if (loaderRows.length > 1) throw new Error("Only one Loader may be downloaded");
    // Resolve every browser capability and all basic inputs before any Loader or
    // persistent write. A saved name is never treated as a local filesystem path.
    const inputs = rows.map((row) => {
      if (!row.name.trim()) throw new Error("Image name cannot be empty");
      if (payload.force_by_address && !loaderRows.includes(row))
        sector(row.address, undefined, true);
      return { row, file: resources.input(row.path) };
    });
    const loader = inputs.find((input) => loaderRows.includes(input.row));
    const reuseLoader = !!loader && operationMode(device) === "Loader";
    if (reuseLoader) {
      await requireLoaderFlash(session);
      log({ text: "Reusing current Loader; selected RAM Loader download skipped", level: "info" });
    } else if (loader) await downloadRamLoader(session, loader.file);
    if (inputs.length === (loader ? 1 : 0)) {
      checkCancellation();
      log({
        text: reuseLoader ? "Existing Loader reused" : "Loader downloaded to RAM",
        level: "success",
      });
      return;
    }
    const inherited = loader?.row.storage.trim() || exactStorage(await currentStorage(session));
    const prepared: { file: File; selector: string; index: number; plan: BrowserPlan }[] = [];
    const images = inputs.filter((input) => input !== loader);
    const isParameter = (name: string) => !payload.force_by_address && /^parameter$/i.test(name);
    images.sort((a, b) => Number(isParameter(b.row.name)) - Number(isParameter(a.row.name)));
    const tables = new Map<number, string>();
    for (const input of images) {
      const selector = input.row.storage.trim() || inherited;
      await session.switchStorage(selector);
      const storage = await currentStorage(session);
      const parameter = tables.get(storage.index);
      const plan = await session.prepareImage(input.file, {
        name: input.row.name,
        ...(parameter ? { parameter_plan_id: parameter } : {}),
        target: payload.force_by_address
          ? { kind: "lba", start_sector: sector(input.row.address, undefined, true) }
          : { kind: "partition", name: input.row.name },
        verify: false,
        reboot: false,
      });
      if (isParameter(input.row.name)) tables.set(storage.index, plan.plan_id);
      for (const previous of prepared.filter((previous) => previous.index === storage.index)) {
        for (const left of previous.plan.summary.images)
          for (const right of plan.summary.images) {
            if (
              [left, ...(left.erase_ranges ?? [])].some((a) =>
                [right, ...(right.erase_ranges ?? [])].some(
                  (b) =>
                    a.start_sector < b.start_sector + b.sector_count &&
                    b.start_sector < a.start_sector + a.sector_count,
                ),
              )
            ) {
              throw new Error(`Images ${left.name} and ${right.name} overlap`);
            }
          }
      }
      for (const warning of plan.summary.warnings ?? []) log({ text: warning, level: "info" });
      prepared.push({
        file: input.file,
        selector: exactStorage(storage),
        index: storage.index,
        plan,
      });
    }
    for (const image of prepared) {
      await session.switchStorage(image.selector);
      await session.executePlan(image.file, image.plan.plan_id);
    }
    if (prepared.length) await resetSession(session, false);
    checkCancellation();
    log({
      text: prepared.length ? "Download image succeeded" : "Loader downloaded to RAM",
      level: "success",
    });
  }
  async function readChipInfo(): Promise<string> {
    return run(async (session) => {
      const result = await query<{ chip: number[] }>(session, "chip_info");
      const text = `Chip Info: [${result.chip.map((byte) => byte.toString(16).padStart(2, "0")).join(" ")}]`;
      log({ text, level: "info" });
      return text;
    });
  }
  async function runAction(action: string, params: ActionParams = {}): Promise<string> {
    if (action === "read-chip-info") return readChipInfo();
    return run(
      async (session, device) => {
        const queries = {
          "read-flash-id": "flash_id",
          "read-flash-info": "flash_info",
          "read-capability": "capability",
          "test-device": "test",
          "get-current-storage": "storage",
          "detect-secure-mode": "secure_mode",
        };
        let result: unknown;
        const requested = queries[action as keyof typeof queries];
        if (requested) result = await query(session, requested);
        else if (action === "reboot-device" || action === "enter-maskrom") {
          const afterDisconnect =
            mode(device) === "Maskrom" ? (disconnects.get(device) ?? 0) : undefined;
          result = await resetSession(session, action === "enter-maskrom");
          if (action === "enter-maskrom") {
            pendingMaskrom = {
              id: identity(device),
              device,
              serial: deviceSerial(device),
              afterDisconnect,
            };
            log({
              text: "Maskrom reset succeeded. Waiting for the selected board to reconnect; click Connect if the browser needs permission for its new USB identity.",
              level: "info",
            });
          }
        } else if (action === "switch-storage")
          result = await session.switchStorage(params.start_sector?.trim() || "1");
        else if (action === "clear-serial") result = await session.clearSerial();
        else if (action === "switch-usb3") {
          result = await session.switchUsb3();
          invalidateSessionMode(session);
          if ((result as { reconnect_required?: boolean })?.reconnect_required) {
            selected = null;
            log({
              text: "USB3 switch requested. Click Connect and select the same board to authorize its new USB identity; the browser cannot verify the negotiated USB speed.",
              level: "info",
            });
          }
        } else if (action === "erase-sector")
          result = await session.erase(
            sector(params.start_sector, 0),
            sector(params.sector_count, 1),
          );
        else if (action === "erase-all") result = await session.erase(0, null);
        else if (action === "export-image" || action === "export-serial-log") {
          if (!params.output_path) throw new Error("Choose an export file first");
          const destination = resources.output(params.output_path);
          const stream = await destination.createWritable();
          try {
            const sink = { write: (bytes: Uint8Array) => stream.write(bytes) };
            result =
              action === "export-serial-log"
                ? await session.exportSerialLog(sink)
                : await session.exportImage(
                    sink,
                    sector(params.start_sector, 0),
                    params.sector_count?.trim() ? sector(params.sector_count) : null,
                  );
            checkCancellation();
            await stream.close();
          } catch (error) {
            await stream.abort(error).catch(() => {});
            throw error;
          }
        } else throw new Error(`Unsupported action: ${action}`);
        const text = JSON.stringify(result ?? { completed: true });
        log({ text, level: "info" });
        return text;
      },
      { cleanupWarningOnSuccess: action === "enter-maskrom" },
    );
  }
  return {
    capabilities: {
      connect: true,
      directoryExtraction: false,
      exportImage: dependencies.exportImage ?? false,
      appUpdates: false,
      nativePaths: false,
    },
    connect: async () => {
      if (busy) throw new Error("Wait for the current operation before connecting another device");
      busy = true;
      publish();
      try {
        // Do not load WASM or await enumeration before the browser's picker;
        // requestDevice must retain the Connect button's user activation.
        const chosen = await (dependencies.requestDevice ?? requestRockchipDevice)(usb());
        if (!isRockusbDevice(chosen))
          throw new Error("The selected device has no compatible RockUSB interface");
        // A later physical reconnect may reuse an earlier USB object. Only an
        // explicit picker selection can authorize using a retired object again.
        replacedDevices.delete(chosen);
        pendingMaskrom = undefined;
        await refreshDevices();
        const id = identity(chosen);
        if (!devicesById.has(id))
          throw new Error("The selected board disconnected before it could be selected");
        selected = id;
        await probeSelectedLoader(chosen);
        await refreshDevices();
      } catch (error) {
        if (!(error instanceof DOMException && error.name === "NotFoundError"))
          throw failure(error);
      } finally {
        busy = false;
        publish();
      }
    },
    getToolInfo: async () => ({
      version: `RKDevTool ${dependencies.version ?? packageInfo.version} · Rust / WASM / WebUSB`,
    }),
    listDevices: () => refreshDevices(),
    selectDevice: async (id) => {
      if (busy) throw new Error("Wait for the current operation before changing its target");
      // Reserve selection before the first await. A slower previous selection
      // cannot overwrite a newer choice or race an operation's target capture.
      busy = true;
      publish();
      try {
        await refreshDevices();
        if (id !== null && !devicesById.has(id))
          throw new Error("The requested device is disconnected");
        pendingMaskrom = undefined;
        selected = id;
        if (id !== null) {
          await probeSelectedLoader(devicesById.get(id)!);
          await refreshDevices();
        }
      } finally {
        busy = false;
        publish();
      }
      return snapshot();
    },
    partitionList: () =>
      run(async (session) => {
        const result = await query<Partitions>(session, "partitions");
        return {
          partitions: result.partitions.map((partition) => ({
            name: partition.name,
            address: `0x${partition.start_sector.toString(16).padStart(8, "0")}`,
          })),
          storage: storageInfo(await currentStorage(session)),
        };
      }),
    upgradeFirmware: (path, noReset = false) =>
      run(async (session, device) => {
        const file = resources.input(path);
        if (operationMode(device) === "Loader") await requireLoaderFlash(session);
        else {
          const index = await (await wasm()).inspectFirmware(file);
          const loader = index.loader === null ? undefined : index.entries[index.loader];
          if (!loader && index.info.format === "SSFW")
            throw new Error(
              "No common SSFW RAM Loader; extract the intended storage firmware or start its Loader first",
            );
          if (!loader) throw new Error("Firmware contains no RAM Loader");
          const end = loader.source_offset + loader.source_length;
          if (!Number.isSafeInteger(end) || loader.source_offset < 0 || end > file.size)
            throw new Error("Firmware Loader is outside its source file");
          await downloadRamLoader(session, file.slice(loader.source_offset, end));
        }
        const plan = await session.prepareFirmware(file, false, noReset);
        for (const warning of plan.summary.warnings ?? []) log({ text: warning, level: "info" });
        await session.executePlan(file, plan.plan_id);
        if (!noReset) invalidateSessionMode(session);
        checkCancellation();
        log({ text: "Firmware upgrade succeeded", level: "success" });
      }),
    downloadBoot: async (path) => {
      const { device } = acquire();
      if (verifiedLoaders.has(device)) {
        log({
          text: "Existing Loader is ready; the selected RAM Loader file was not downloaded. Enter Maskrom to replace it.",
          level: "success",
        });
        return;
      }
      return run(
        async (session) => {
          await downloadRamLoader(session, resources.input(path));
          checkCancellation();
          log({ text: "Loader downloaded to RAM", level: "success" });
        },
        {
          validate: (target) => {
            if (operationMode(target) === "Loader")
              throw new Error(
                "RAM Loader download requires Maskrom mode. The current Loader can read partitions or flash images. Enter Maskrom first to replace it.",
              );
            allowRamDownload(target);
          },
        },
      );
    },
    downloadExecute: (payload) => run((session, device) => downloadBatch(session, device, payload)),
    parseFirmware: async (path) => {
      try {
        return (await (await wasm()).inspectFirmware(resources.input(path))).info;
      } catch (error) {
        throw failure(error);
      }
    },
    extractFirmware: async () => {
      throw new Error("Directory extraction is available in the desktop application");
    },
    readChipInfo,
    runAction,
    getCurrentStorage: () => run(async (session) => storageInfo(await currentStorage(session))),
    isToolBusy: async () => busy,
    onDevices: async (callback) => {
      deviceListeners.add(callback);
      return () => deviceListeners.delete(callback);
    },
    onLog: async (callback) => {
      logListeners.add(callback);
      return () => logListeners.delete(callback);
    },
    cancel: () => {
      cancellationRequested = true;
      activeSession?.cancel();
    },
  };
}
