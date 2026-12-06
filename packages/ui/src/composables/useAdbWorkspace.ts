import { computed, ref, type Ref } from "vue";
import type {
  AdbClient,
  AdbDevice,
  AdbEvent,
  AdbFile,
  AdbInfo,
  AdbRequest,
  AdbScreenshotCapture,
  AdbShellResult,
  AdbTransferResult,
} from "@rkdevtool/client";
import { createToolCommand, commandErrorLog } from "./useToolCommand";
import type { AppState } from "./useAppState";

export const ADB_OUTPUT_LIMIT = 256 * 1024;
type SelectedRequest = AdbRequest extends infer Request
  ? Request extends { device_id: string }
    ? Omit<Request, "device_id">
    : never
  : never;

export function parentAdbPath(path: string): string {
  const parts = path.split("/").filter(Boolean);
  parts.pop();
  return `/${parts.join("/")}`;
}

/** Bounded presentation state shared by desktop and browser ADB transports. */
export function createAdbWorkspace(
  client: AdbClient,
  state: Pick<AppState, "busy" | "setBusy" | "appendLog"> & { adbDevice?: Ref<AdbDevice | null> },
) {
  const devices = ref<AdbDevice[]>([]);
  const selected = ref("");
  const connected = state.adbDevice ?? ref<AdbDevice | null>(null);
  const info = ref<AdbInfo | null>(null);
  const output = ref("");
  const outputTruncated = ref(false);
  const exitCode = ref<number | null>(null);
  const running = ref(false);
  const cancelling = ref(false);
  const files = ref<AdbFile[]>([]);
  const directory = ref("/");
  const uploadPath = ref("/");
  const preview = ref<string | null>(null);
  const progress = ref<AdbEvent | null>(null);
  const { run } = createToolCommand(state);
  let operationRevision = 0;
  let disposed = false;
  let connectionRevision = 0;
  let observedConnection: AdbDevice | null | undefined;

  function clearConnectionState() {
    connected.value = null;
    info.value = null;
    files.value = [];
  }
  const stopConnectionUpdates = client.onConnectionChanged?.((device) => {
    if (disposed) return;
    observedConnection = device;
    connectionRevision++;
    // Transport readiness alone does not initialize a workspace. Only info
    // completion below may accept a new target; a lost/switched target is stale.
    if (connected.value && (!device || device.id !== connected.value.id)) clearConnectionState();
  });
  function requireCurrentConnection(target: AdbDevice, revision: number) {
    if (
      observedConnection !== undefined &&
      (observedConnection?.id !== target.id || revision !== connectionRevision)
    )
      throw Object.assign(
        new Error("The selected ADB connection changed before the operation completed"),
        {
          code: "adb_disconnected",
        },
      );
  }

  function receive(event: AdbEvent) {
    if (event.kind === "stdout" || event.kind === "stderr") {
      const text = output.value + (event.text ?? "");
      if (text.length > ADB_OUTPUT_LIMIT) outputTruncated.value = true;
      output.value = text.slice(-ADB_OUTPUT_LIMIT);
    } else if (event.kind === "progress") {
      progress.value = event;
    } else if (event.text) {
      state.appendLog(event.text, "info");
    }
  }

  async function perform<T>(task: () => Promise<T>): Promise<T | undefined> {
    if (disposed) return undefined;
    try {
      return await run(async () => {
        operationRevision++;
        running.value = true;
        progress.value = null;
        try {
          return await task();
        } finally {
          progress.value = null;
          running.value = false;
          cancelling.value = false;
        }
      }, "ADB");
    } catch (error) {
      if (
        error &&
        typeof error === "object" &&
        "code" in error &&
        ["cancelled", "adb_cancelled"].includes(String(error.code))
      ) {
        state.appendLog(String(error), "info");
      } else state.appendLog(...commandErrorLog(error));
      return undefined;
    }
  }

  async function request<T>(request: SelectedRequest): Promise<T> {
    const target = connected.value;
    if (!target) throw new Error("Connect an ADB device first");
    const revision = operationRevision;
    const targetRevision = connectionRevision;
    try {
      const result = await client.run<T>(
        { ...request, device_id: target.id } as AdbRequest,
        (event) => {
          if (!disposed && running.value && revision === operationRevision) receive(event);
        },
      );
      // Reboot deliberately ends the connection. Other results must still refer
      // to the session that started them, including late directory/info replies.
      if (request.operation !== "reboot") requireCurrentConnection(target, targetRevision);
      return result;
    } catch (error) {
      if (
        error &&
        typeof error === "object" &&
        "code" in error &&
        ["adb_disconnected", "adb_not_connected", "adb_device_not_found"].includes(
          String(error.code),
        )
      ) {
        if (
          connected.value?.id === target.id &&
          (observedConnection === undefined || targetRevision === connectionRevision)
        )
          clearConnectionState();
      }
      throw error;
    }
  }

  function clearPreview() {
    if (preview.value) client.releasePreview(preview.value);
    preview.value = null;
  }

  async function establishConnection(connect: () => Promise<AdbDevice | null>) {
    const revision = operationRevision;
    const current = () => !disposed && revision === operationRevision;
    function clearConnection() {
      clearConnectionState();
    }
    let abandoned = false;
    let acquired = false;
    async function abandon() {
      if (abandoned) return;
      abandoned = true;
      try {
        await client.disconnect();
      } catch (cleanupError) {
        state.appendLog("ADB connection cleanup failed: " + String(cleanupError), "error");
      } finally {
        clearConnection();
      }
    }
    try {
      // Invoke before awaiting anything: browser selection needs the original click.
      const target = await connect();
      if (!current()) {
        await abandon();
        return;
      }
      if (!target) return;
      acquired = true;
      const targetRevision = connectionRevision;
      requireCurrentConnection(target, targetRevision);
      const details = await client.run<AdbInfo>(
        { operation: "info", device_id: target.id },
        (event) => {
          if (current() && running.value) receive(event);
        },
      );
      if (!current()) {
        await abandon();
        return;
      }
      requireCurrentConnection(target, targetRevision);
      const changed = connected.value?.id !== target.id;
      const initializeLocation = changed || info.value === null;
      connected.value = target;
      selected.value = target.id;
      devices.value = [...devices.value.filter((device) => device.id !== target.id), target];
      info.value = details;
      if (changed) {
        files.value = [];
        clearPreview();
      }
      if (initializeLocation) {
        const home = details.home;
        directory.value =
          typeof home === "string" && home.startsWith("/") && !/[\u0000-\u001f\u007f]/.test(home)
            ? home
            : "/";
        uploadPath.value = `${directory.value.replace(/\/+$/, "")}/`;
      }
    } catch (error) {
      if (!current()) {
        await abandon();
        return;
      }
      const code = error && typeof error === "object" && "code" in error ? String(error.code) : "";
      if (acquired) {
        await abandon();
      } else if (!["cancelled", "adb_cancelled", "adb_busy"].includes(code)) {
        clearConnection();
      }
      throw error;
    }
  }

  return {
    devices,
    selected,
    connected,
    info,
    output,
    outputTruncated,
    exitCode,
    running,
    cancelling,
    files,
    directory,
    uploadPath,
    preview,
    discardScreenshot() {
      if (!running.value) clearPreview();
    },
    progress,
    ready: computed(() => connected.value !== null),
    async refresh() {
      await perform(async () => {
        if (client.connectFromPicker) {
          await establishConnection(() => client.connectFromPicker!());
          return;
        }
        const discovered = await client.listDevices();
        if (disposed) return;
        devices.value = discovered;
        if (selected.value && !devices.value.some((device) => device.id === selected.value)) {
          selected.value = "";
          connected.value = null;
          info.value = null;
        }
        if (!selected.value && devices.value.length === 1) selected.value = devices.value[0]!.id;
      });
    },
    async connect() {
      await perform(() => establishConnection(() => client.connect(selected.value || undefined)));
    },
    async disconnect() {
      await perform(async () => {
        await client.disconnect();
        clearConnectionState();
      });
    },
    async shell(command: string) {
      if (!command.trim()) return;
      await perform(async () => {
        output.value = "";
        outputTruncated.value = false;
        exitCode.value = null;
        const result = await request<AdbShellResult>({ operation: "shell", command });
        // Streams may be unavailable on older transports; retain the final captured output.
        if (!output.value) output.value = (result.stdout + result.stderr).slice(-ADB_OUTPUT_LIMIT);
        outputTruncated.value ||= result.truncated;
        exitCode.value = result.exit_code;
      });
    },
    async browse(path = directory.value) {
      await perform(async () => {
        const target = connected.value;
        const targetRevision = connectionRevision;
        const result = await request<{ files: AdbFile[] }>({ operation: "list", path });
        if (target) requireCurrentConnection(target, targetRevision);
        directory.value = path;
        files.value = result.files;
      });
    },
    async transfer(direction: "push" | "pull", source: string, destination: string) {
      return perform(() =>
        request<AdbTransferResult>({ operation: direction, source, destination }),
      );
    },
    async screenshot() {
      await perform(async () => {
        const result = await request<AdbScreenshotCapture>({ operation: "capture_screenshot" });
        if (disposed) {
          client.releasePreview(result.preview_url);
          return;
        }
        clearPreview();
        preview.value = result.preview_url;
      });
    },
    async saveScreenshot(dataUrl: string, destination: string) {
      return perform(async () => {
        await client.saveScreenshot(dataUrl, destination);
        return true;
      });
    },
    async reboot(target: "system" | "recovery" | "bootloader") {
      await perform(async () => {
        await request({ operation: "reboot", target });
        connected.value = null;
        info.value = null;
      });
    },
    async cancel() {
      if (!running.value || cancelling.value) return;
      cancelling.value = true;
      operationRevision++;
      try {
        await client.cancel();
      } catch (error) {
        state.appendLog(...commandErrorLog(error));
      } finally {
        cancelling.value = false;
      }
    },
    dispose() {
      disposed = true;
      stopConnectionUpdates?.();
      operationRevision++;
      progress.value = null;
      clearPreview();
      if (running.value) void client.cancel().catch(() => {});
    },
  };
}
