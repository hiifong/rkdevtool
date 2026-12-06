import type {
  AdbClient,
  AdbDevice,
  AdbEvent,
  AdbRequest,
  AdbTerminalSession,
} from "@rkdevtool/client";
import type { DesktopIpc } from "./client";

function failure(code: string, message: string): Error {
  return Object.assign(new Error(message), { code });
}
const errorCodes: Record<string, string> = {
  device_not_found: "adb_disconnected",
  cancelled: "adb_cancelled",
  access_denied: "adb_permission_denied",
  device_busy: "adb_busy",
  timeout: "adb_timeout",
};

/** ADB has a separate, explicitly connected target from the RockUSB registry. */
export function createDesktopAdbClient(ipc: DesktopIpc): AdbClient {
  let connected: AdbDevice | undefined;
  let listed = new Map<string, AdbDevice>();
  type Operation = { id: string; settled: Promise<void>; cancelled: boolean; started: boolean };
  let active: Operation | undefined;
  let terminalOperation: Operation | undefined;
  let sequence = 0;

  async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
    try {
      return await ipc.invoke<T>(command, args);
    } catch (error) {
      if (error && typeof error === "object" && "message" in error) {
        const native = error as { message: unknown; code?: string };
        throw Object.assign(new Error(String(error.message)), error, {
          code: errorCodes[native.code ?? ""] ?? native.code,
        });
      }
      throw new Error(String(error));
    }
  }

  async function perform<T>(
    request:
      | AdbRequest
      | { operation: "list_devices" }
      | { operation: "terminal"; device_id: string; cols: number; rows: number },
    onEvent: (event: AdbEvent) => void,
  ): Promise<T> {
    const terminal = request.operation === "terminal";
    if (
      (terminal ? terminalOperation : active) ||
      ((terminal ? active : terminalOperation) &&
        (!client.concurrentTerminal ||
          request.operation === "reboot" ||
          request.operation === "list_devices"))
    )
      throw failure("adb_busy", "The selected ADB transport cannot run these operations together");
    const id = `adb-${Date.now()}-${++sequence}`;
    let settle!: () => void;
    const operation = {
      id,
      settled: new Promise<void>((resolve) => {
        settle = resolve;
      }),
      cancelled: false,
      started: false,
    };
    if (terminal) terminalOperation = operation;
    else active = operation;
    let stop: (() => void) | undefined;
    try {
      stop = await ipc.listen<{ operation_id: string; event: AdbEvent }>(
        "adb-event",
        ({ payload }) => {
          if (payload.operation_id === id) onEvent(payload.event);
        },
      );
      if (operation.cancelled) throw failure("adb_cancelled", "ADB operation cancelled");
      operation.started = true;
      return await invoke<T>("adb_run", { request, operationId: id });
    } finally {
      stop?.();
      if (active === operation) active = undefined;
      if (terminalOperation === operation) terminalOperation = undefined;
      settle();
    }
  }

  const client: AdbClient = {
    fileTransfer: true,
    get concurrentTerminal() {
      return connected?.transport === "server";
    },
    async listDevices() {
      const devices = await perform<AdbDevice[]>({ operation: "list_devices" }, () => {});
      listed = new Map(devices.map((device) => [device.id, device]));
      if (connected && !listed.has(connected.id)) connected = undefined;
      return devices;
    },
    async connect(deviceId) {
      if (!deviceId) throw failure("adb_not_connected", "Select an ADB device first");
      if (active || terminalOperation)
        throw failure("adb_busy", "Another ADB operation is still running");
      connected = undefined;
      const device = listed.get(deviceId);
      if (!device)
        throw failure("adb_disconnected", "The selected ADB device is no longer connected");
      await perform({ operation: "info", device_id: deviceId }, () => {});
      connected = { ...device, state: "connected" };
      return connected;
    },
    async disconnect() {
      await Promise.all([client.cancel(), client.cancelTerminal()]);
      connected = undefined;
    },
    async run<T>(request: AdbRequest, onEvent: (event: AdbEvent) => void): Promise<T> {
      if (!connected) throw failure("adb_not_connected", "Connect an ADB device first");
      if (request.device_id !== connected.id) {
        throw failure(
          "adb_target_mismatch",
          "The requested ADB device is not the connected target",
        );
      }
      try {
        const result = await perform<T>(request, onEvent);
        if (request.operation === "reboot") connected = undefined;
        return result;
      } catch (error) {
        if (
          error &&
          typeof error === "object" &&
          "code" in error &&
          ["adb_disconnected", "adb_not_found"].includes(String(error.code))
        )
          connected = undefined;
        throw error;
      }
    },
    async openTerminal(deviceId, options, onData) {
      if (!connected) throw failure("adb_not_connected", "Connect an ADB device first");
      if (connected.id !== deviceId)
        throw failure("adb_target_mismatch", "The terminal target is not the connected ADB device");
      if (terminalOperation || (active && !client.concurrentTerminal))
        throw failure("adb_busy", "Another ADB operation is still running");
      for (const value of [options.cols, options.rows]) {
        if (!Number.isInteger(value) || value < 1 || value > 1000)
          throw failure("adb_invalid_input", "Invalid terminal dimensions");
      }
      let ready!: () => void;
      let rejectReady!: (error: unknown) => void;
      let closing = false;
      const started = new Promise<void>((resolve, reject) => {
        ready = resolve;
        rejectReady = reject;
      });
      const completion = perform<{ exit_code: number | null }>(
        { operation: "terminal", device_id: deviceId, ...options },
        (event) => {
          if (event.phase === "terminal_ready") ready();
          if (event.kind === "terminal" && event.data) {
            const bytes = Uint8Array.from(atob(event.data), (character) => character.charCodeAt(0));
            onData(bytes);
          } else if (event.kind === "stdout" && event.text) onData(event.text);
          else if (event.kind === "log" && event.phase !== "terminal_ready" && event.text)
            onData(`\r\n[${event.text}]\r\n`);
        },
      );
      const operation = terminalOperation!;
      const closed = completion
        .then((result) => {
          if (result.exit_code !== null && result.exit_code !== 0)
            throw failure(
              "adb_shell_exit",
              `Remote terminal exited with status ${result.exit_code}`,
            );
        })
        .catch((error: unknown) => {
          if (
            closing &&
            error &&
            typeof error === "object" &&
            "code" in error &&
            error.code === "adb_cancelled"
          )
            return;
          throw error;
        });
      // Attach both outcomes before awaiting readiness, including early worker failure.
      void closed.then(
        () => rejectReady(failure("adb_terminal_closed", "Terminal closed before it was ready")),
        rejectReady,
      );
      await started;
      function requireSession() {
        if (closing || terminalOperation !== operation)
          throw failure("adb_terminal_closed", "The terminal session is closed");
      }
      const terminal: AdbTerminalSession = {
        closed,
        async write(data) {
          requireSession();
          const bytes = new TextEncoder().encode(data);
          for (let start = 0; start < bytes.length; start += 16384) {
            requireSession();
            const base64 = btoa(String.fromCharCode(...bytes.subarray(start, start + 16384)));
            await invoke("adb_terminal_input", {
              operationId: operation.id,
              input: { type: "input", data: base64 },
            });
          }
        },
        async resize(cols, rows) {
          requireSession();
          if (
            ![cols, rows].every((value) => Number.isInteger(value) && value >= 1 && value <= 1000)
          )
            throw failure("adb_invalid_input", "Invalid terminal dimensions");
          await invoke("adb_terminal_input", {
            operationId: operation.id,
            input: { type: "resize", cols, rows },
          });
        },
        async close() {
          closing = true;
          if (terminalOperation === operation) await cancelOperation(operation);
          await closed;
        },
      };
      return terminal;
    },
    async cancel() {
      const operation = active;
      if (!operation) return;
      await cancelOperation(operation);
    },
    async cancelTerminal() {
      if (terminalOperation) await cancelOperation(terminalOperation);
    },
    async saveScreenshot(dataUrl, destination) {
      await invoke("adb_save_screenshot", { dataUrl, destination });
    },
    releasePreview() {
      /* Native previews are bounded data URLs, with no object URL to revoke. */
    },
  };
  async function cancelOperation(operation: Operation) {
    operation.cancelled = true;
    if (operation.started) await invoke("adb_cancel", { operationId: operation.id });
    await operation.settled;
  }
  return client;
}
