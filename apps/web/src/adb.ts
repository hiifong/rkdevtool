/// <reference types="w3c-web-usb" />
import {
  Adb,
  AdbDaemonTransport,
  LinuxFileType,
  type AdbSync,
  type AdbNoneProtocolProcess,
  type AdbShellProtocolProcess,
} from "@yume-chan/adb";
import { ReadableStream } from "@yume-chan/stream-extra";
import AdbWebCredentialStore from "@yume-chan/adb-credential-web";
import {
  AdbDaemonWebUsbDeviceManager,
  type AdbDaemonWebUsbDevice,
} from "@yume-chan/adb-daemon-webusb";
import type {
  AdbClient,
  AdbDevice,
  AdbEvent,
  AdbFile,
  AdbRequest,
  AdbShellResult,
  AdbTerminalOptions,
  AdbTerminalSession,
} from "@rkdevtool/client";
import type { BrowserResources } from "./resources";

const ADB_FILTER = { classCode: 0xff, subclassCode: 0x42, protocolCode: 1 } as const;
const MAX_OUTPUT = 1024 * 1024;
const MAX_SCREENSHOT = 16 * 1024 * 1024;
const HOME_COMMAND = 'if [ -n "$HOME" ] && [ -d "$HOME" ]; then cd "$HOME" || exit; fi; pwd -P';
type Session = Pick<Adb, "subprocess" | "sync" | "power" | "close" | "disconnected">;
type Manager = Pick<AdbDaemonWebUsbDeviceManager, "getDevices" | "requestDevice">;
type Cleanup = () => Promise<void>;
type PtyProcess = Pick<
  Awaited<ReturnType<Adb["subprocess"]["noneProtocol"]["pty"]>>,
  "input" | "output" | "kill"
> & {
  readonly exited: Promise<number | undefined>;
  resize?(rows: number, cols: number): Promise<void>;
};
interface Connection {
  device: AdbDaemonWebUsbDevice;
  info: AdbDevice;
  session: Session;
  disposal: AbortController;
  closed?: Promise<void>;
}
interface Attempt {
  controller: AbortController;
  done: Promise<void>;
  close?: Cleanup;
}
interface Operation extends Attempt {
  connection: Connection;
  request: AdbRequest | { operation: "terminal"; device_id: string };
  cleanups: Set<Cleanup>;
  pending: Set<Promise<unknown>>;
}

export interface BrowserAdbOptions {
  manager?: Manager | null;
  authenticate?: (device: AdbDaemonWebUsbDevice, signal: AbortSignal) => Promise<Session>;
  fileTransfer?: boolean;
  authenticationTimeoutMs?: number;
  cancelTimeoutMs?: number;
  createPreview?: (blob: Blob) => string;
  revokePreview?: (url: string) => void;
}

function failure(code: string, message: string, cause?: unknown) {
  return Object.assign(new Error(message), { code, cause });
}
class PickerCancelled extends Error {
  readonly code = "adb_cancelled";
  constructor() {
    super("No ADB device was selected");
  }
}
function normalize(error: unknown): Error & { code: string } {
  if (error instanceof Error && "code" in error && typeof error.code === "string")
    return error as Error & { code: string };
  const message = error instanceof Error ? error.message : String(error);
  const name = error instanceof Error ? error.name : "";
  return failure(
    name === "SecurityError" || name === "NotAllowedError" ? "adb_permission_denied" : "adb_error",
    message,
    error,
  );
}
function abortable<T>(promise: PromiseLike<T>, signal: AbortSignal): Promise<T> {
  if (signal.aborted) return Promise.reject(signal.reason);
  return new Promise<T>((resolve, reject) => {
    const aborted = () => reject(signal.reason);
    signal.addEventListener("abort", aborted, { once: true });
    Promise.resolve(promise)
      .then(resolve, reject)
      .finally(() => signal.removeEventListener("abort", aborted));
  });
}
function validText(value: string, label: string, limit = 4096) {
  if (!value.trim() || value.includes("\0") || value.length > limit)
    throw failure("adb_invalid_input", `${label} is empty, contains NUL, or is too long`);
}
function remotePath(value: string) {
  validText(value, "Remote path");
  if (!value.startsWith("/"))
    throw failure("adb_invalid_input", "Use an absolute path on the ADB device");
  return value;
}
function exactNumber(value: number | bigint, label: string): number {
  const number = Number(value);
  if (!Number.isSafeInteger(number) || number < 0)
    throw failure("adb_invalid_metadata", `${label} exceeds the browser exact integer range`);
  return number;
}
function hasAdbInterface(device: AdbDaemonWebUsbDevice) {
  return device.raw.configurations.some((configuration) =>
    configuration.interfaces.some((interface_) =>
      interface_.alternates.some(
        (alternate) =>
          alternate.interfaceClass === ADB_FILTER.classCode &&
          alternate.interfaceSubclass === ADB_FILTER.subclassCode &&
          alternate.interfaceProtocol === ADB_FILTER.protocolCode &&
          alternate.endpoints.some(
            (endpoint) => endpoint.type === "bulk" && endpoint.direction === "in",
          ) &&
          alternate.endpoints.some(
            (endpoint) => endpoint.type === "bulk" && endpoint.direction === "out",
          ),
      ),
    ),
  );
}
async function authenticate(device: AdbDaemonWebUsbDevice, signal: AbortSignal): Promise<Session> {
  const close = () => {
    void device.raw.close().catch(() => {});
  };
  signal.addEventListener("abort", close, { once: true });
  try {
    signal.throwIfAborted();
    const connection = await device.connect();
    signal.throwIfAborted();
    const transport = await AdbDaemonTransport.authenticate({
      serial: device.serial,
      connection,
      credentialStore: new AdbWebCredentialStore("RKDevTool"),
    });
    if (signal.aborted) {
      await transport.close();
      signal.throwIfAborted();
    }
    return new Adb(transport);
  } catch (error) {
    await device.raw.close().catch(() => {});
    throw error;
  } finally {
    signal.removeEventListener("abort", close);
  }
}

/** A separate ADB transport: no RockUSB selection, native bridge, or device fallback. */
export function createBrowserAdbClient(
  resources: BrowserResources,
  options: BrowserAdbOptions = {},
): AdbClient {
  const manager =
    options.manager === undefined ? AdbDaemonWebUsbDeviceManager.BROWSER : options.manager;
  const openSession = options.authenticate ?? authenticate;
  const ids = new WeakMap<USBDevice, string>();
  const states = new Map<string, AdbDevice["state"]>();
  const previews = new Set<string>();
  const connectionListeners = new Set<(device: AdbDevice | null) => void>();
  const createPreview = options.createPreview ?? ((blob: Blob) => URL.createObjectURL(blob));
  const revokePreview = options.revokePreview ?? ((url: string) => URL.revokeObjectURL(url));
  let connection: Connection | null = null;
  let connecting: Attempt | null = null;
  let operation: Operation | null = null;
  let terminalOperation: Operation | null = null;
  let stopping: Promise<void> | null = null;

  function notifyConnection(listener: (device: AdbDevice | null) => void) {
    try {
      listener(connection?.info ?? null);
    } catch (error) {
      console.warn(error);
    }
  }
  function setConnection(current: Connection | null) {
    if (connection === current) return;
    connection = current;
    for (const listener of connectionListeners) notifyConnection(listener);
  }

  function requireManager() {
    if (!manager)
      throw failure(
        "adb_unsupported",
        "WebUSB ADB requires a supported browser in a secure context",
      );
    return manager;
  }
  async function requestDevice() {
    try {
      // This call must happen in the original click handler, before any await.
      return await requireManager().requestDevice({ filters: [ADB_FILTER] });
    } catch (error) {
      if (error && typeof error === "object" && "name" in error && error.name === "NotFoundError")
        return undefined;
      throw normalize(error);
    }
  }
  function describe(device: AdbDaemonWebUsbDevice): AdbDevice {
    let id = ids.get(device.raw);
    if (!id) {
      id = `web-adb:${crypto.randomUUID()}`;
      ids.set(device.raw, id);
    }
    const serial = device.raw.serialNumber || "";
    return {
      id,
      serial,
      label: [device.name || "ADB device", serial].filter(Boolean).join(" · "),
      state: connection?.info.id === id ? "connected" : (states.get(id) ?? "available"),
      transport: "usb",
    };
  }
  function check(op: Operation) {
    op.controller.signal.throwIfAborted();
    if ((op.request.operation === "terminal" ? terminalOperation : operation) !== op)
      throw failure("adb_operation_closed", "This ADB operation has already ended");
    if (connection !== op.connection)
      throw failure("adb_disconnected", "The exact ADB device is no longer connected");
  }
  function cleanup(op: Operation, task: Cleanup): Cleanup {
    let pending: Promise<void> | undefined;
    const once = () => (pending ??= Promise.resolve().then(task));
    op.cleanups.add(once);
    return once;
  }
  async function acquired<T>(value: Promise<T>, op: Operation, close: (value: T) => Promise<void>) {
    const checked = value.then(async (result) => {
      if (op.controller.signal.aborted) {
        await close(result).catch(() => {});
        throw op.controller.signal.reason;
      }
      return result;
    });
    // Some SDK service OPEN promises stay pending even after their transport closes.
    // Stop waiting only after that original transport has closed; the checked
    // promise still owns and disposes any resource that arrives later.
    return await abortable(
      track(op, abortable(checked, op.connection.disposal.signal)),
      op.controller.signal,
    );
  }
  function track<T>(op: Operation, promise: Promise<T>): Promise<T> {
    op.pending.add(promise);
    void promise.finally(() => op.pending.delete(promise)).catch(() => {});
    return promise;
  }
  async function closeConnection(current: Connection | null) {
    if (!current) return;
    if (connection === current) setConnection(null);
    if (states.get(current.info.id) !== "offline") states.set(current.info.id, "available");
    current.closed ??= (async () => {
      // Closing USB also interrupts pending transfers if graceful CLSE cannot complete.
      try {
        const results = await Promise.allSettled([
          current.session.close(),
          current.device.raw.close(),
        ]);
        if (results.every((result) => result.status === "rejected"))
          throw failure("adb_close_failed", "Unable to close the original ADB connection", results);
      } finally {
        current.disposal.abort(
          failure("adb_disconnected", "The original ADB connection was closed"),
        );
      }
    })();
    await current.closed;
  }
  async function cleanOperation(op: Operation) {
    await Promise.allSettled([...op.cleanups].map((close) => close()));
  }
  async function stop(reason: Error) {
    if (stopping) return await stopping;
    const pending = connecting;
    const active = [operation, terminalOperation].filter((op): op is Operation => op !== null);
    const current = connection;
    pending?.controller.abort(reason);
    active.forEach((op) => op.controller.abort(reason));
    setConnection(null);
    const done = (async () => {
      const closed = await Promise.allSettled([
        closeConnection(current),
        ...(pending?.close ? [pending.close()] : []),
        ...active.flatMap((op) => [...op.cleanups].map((close) => close())),
      ]);
      await Promise.all([pending?.done, ...active.map((op) => op.done)]);
      const failed = closed.find((result) => result.status === "rejected");
      if (failed?.status === "rejected") throw normalize(failed.reason);
    })();
    stopping = done;
    try {
      await done;
    } finally {
      if (stopping === done) stopping = null;
    }
  }
  async function cancelOperation(op: Operation | null, reason: Error) {
    if (!op) return;
    op.controller.abort(reason);
    let interrupted: Promise<void> | undefined;
    const timer = setTimeout(() => {
      states.set(op.connection.info.id, "offline");
      interrupted = stop(
        failure(
          "adb_disconnected",
          "ADB cancellation timed out; the shared USB connection was closed. Reconnect the device before continuing.",
        ),
      );
      void interrupted.catch(() => {});
    }, options.cancelTimeoutMs ?? 3000);
    try {
      await cleanOperation(op);
      await op.done;
      await interrupted;
    } finally {
      clearTimeout(timer);
    }
  }

  async function read(
    stream: Pick<ReadableStream<Uint8Array>, "getReader">,
    op: Operation,
    consume: (bytes: Uint8Array) => void | Promise<void>,
  ) {
    const reader = stream.getReader();
    const cancel = cleanup(op, () => reader.cancel(op.controller.signal.reason));
    const aborted = () => {
      void cancel().catch(() => {});
    };
    op.controller.signal.addEventListener("abort", aborted, { once: true });
    try {
      while (true) {
        check(op);
        const result = await abortable(reader.read(), op.controller.signal);
        check(op);
        if (result.done) break;
        await consume(result.value);
      }
    } finally {
      op.controller.signal.removeEventListener("abort", aborted);
      await cancel().catch(() => {});
      op.cleanups.delete(cancel);
      reader.releaseLock();
    }
  }
  async function shell(
    command: string,
    op: Operation,
    emit: (event: AdbEvent) => void,
    binary = false,
  ): Promise<AdbShellResult & { bytes: Uint8Array<ArrayBuffer> }> {
    validText(command, "Shell command", 65536);
    const protocol = op.connection.session.subprocess.shellProtocol;
    const process = await acquired<AdbShellProtocolProcess | AdbNoneProtocolProcess>(
      protocol
        ? protocol.spawn([command], op.controller.signal)
        : op.connection.session.subprocess.noneProtocol.spawn([command], op.controller.signal),
      op,
      async (value) => {
        await value.kill();
      },
    );
    const kill = cleanup(op, async () => {
      await process.kill();
    });
    const status = process.exited.then(
      (value) => ({ value: typeof value === "number" ? value : null, error: null as unknown }),
      (error: unknown) => ({ value: null, error }),
    );
    const result: AdbShellResult = { stdout: "", stderr: "", exit_code: null, truncated: false };
    let length = 0;
    const chunks: Uint8Array[] = [];
    let screenshotLength = 0;
    const collect = (kind: "stdout" | "stderr") => {
      const decoder = new TextDecoder();
      function text(value: string) {
        if (!value) return;
        const remaining = MAX_OUTPUT - length;
        result[kind] += value.slice(0, Math.max(remaining, 0));
        length += Math.min(value.length, Math.max(remaining, 0));
        if (value.length > remaining) result.truncated = true;
        emit({ kind, text: value });
      }
      return {
        bytes(value: Uint8Array) {
          if (binary && kind === "stdout") {
            screenshotLength += value.byteLength;
            if (screenshotLength > MAX_SCREENSHOT)
              throw failure("adb_screenshot_too_large", "Screenshot exceeds the 16 MiB limit");
            chunks.push(value.slice());
          } else text(decoder.decode(value, { stream: true }));
        },
        flush() {
          if (!binary || kind === "stderr") text(decoder.decode());
        },
      };
    };
    const stdout = collect("stdout");
    const stderr = collect("stderr");
    if (!protocol)
      emit({
        kind: "log",
        text: "This ADB daemon has no shell-v2: output is combined and the exit code is unknown.",
      });
    try {
      if ("stdout" in process) {
        await Promise.all([
          read(process.stdout, op, stdout.bytes),
          read(process.stderr, op, stderr.bytes),
        ]);
      } else await read(process.output, op, stdout.bytes);
      stdout.flush();
      stderr.flush();
      const exited = await abortable(status, op.controller.signal);
      if (exited.error)
        throw failure(
          "adb_shell_incomplete",
          "ADB shell ended without a confirmed exit status",
          exited.error,
        );
      check(op);
      result.exit_code = exited.value;
      const bytes = new Uint8Array(screenshotLength);
      let offset = 0;
      for (const chunk of chunks) {
        bytes.set(chunk, offset);
        offset += chunk.length;
      }
      return { ...result, bytes };
    } catch (error) {
      const cause = normalize(op.controller.signal.aborted ? op.controller.signal.reason : error);
      throw Object.assign(cause, { partial_result: result });
    } finally {
      await kill().catch(() => {});
      op.cleanups.delete(kill);
    }
  }
  async function withSync<T>(op: Operation, task: (sync: AdbSync) => Promise<T>) {
    const sync = await acquired(op.connection.session.sync(), op, (value) => value.dispose());
    const dispose = cleanup(op, () => sync.dispose());
    try {
      check(op);
      return await task(sync);
    } finally {
      await dispose();
      op.cleanups.delete(dispose);
    }
  }
  async function output(op: Operation, destination: string) {
    const writable = await acquired(resources.output(destination).createWritable(), op, (value) =>
      value.abort(op.controller.signal.reason),
    );
    let committed = false;
    const abort = cleanup(op, async () => {
      if (!committed) await writable.abort(op.controller.signal.reason);
    });
    return {
      writable,
      async commit() {
        check(op);
        await writable.close();
        check(op);
        committed = true;
        op.cleanups.delete(abort);
      },
    };
  }
  async function execute(request: AdbRequest, op: Operation, emit: (event: AdbEvent) => void) {
    switch (request.operation) {
      case "shell": {
        const { bytes: _, ...result } = await shell(request.command, op, emit);
        return result;
      }
      case "info": {
        const logs = (event: AdbEvent) => {
          if (event.kind === "log") emit(event);
        };
        const result = await shell("getprop", op, logs);
        if (result.truncated)
          throw failure("adb_output_limit", "Device properties exceeded the output limit");
        let properties = Object.fromEntries(
          [...result.stdout.matchAll(/^\[([^\]\r\n]+)\]: \[(.*)\]\r?$/gm)].map((match) => [
            match[1],
            match[2],
          ]),
        );
        if (
          (result.exit_code !== null && result.exit_code !== 0) ||
          !Object.keys(properties).length
        ) {
          emit({
            kind: "log",
            text: "Android properties are unavailable; this ADB daemon may be running Linux or Buildroot.",
          });
          properties = {};
        }
        let home = "/";
        try {
          const result = await shell(HOME_COMMAND, op, logs);
          const candidate = result.stdout.replace(/\r?\n$/, "");
          if (
            result.truncated ||
            (result.exit_code !== null && result.exit_code !== 0) ||
            !candidate.startsWith("/") ||
            /[\u0000-\u001f\u007f]/.test(candidate)
          ) {
            throw failure(
              "adb_invalid_home",
              "The device did not return one absolute home directory",
            );
          }
          home = candidate;
        } catch (error) {
          check(op);
          emit({
            kind: "log",
            text: `Unable to read the device home directory; using /: ${normalize(error).message}`,
          });
        }
        return { properties, home };
      }
      case "list": {
        const path = remotePath(request.path);
        return await withSync(op, async (sync) => {
          const files: AdbFile[] = [];
          const iterator = sync.opendir(path);
          while (true) {
            const next = await abortable(iterator.next(), op.controller.signal);
            check(op);
            if (next.done) break;
            const entry = next.value;
            if (entry.name === "." || entry.name === "..") continue;
            if (!entry.name || /[\/\0]/.test(entry.name))
              throw failure("adb_invalid_metadata", "ADB returned an invalid directory entry name");
            if (files.length >= 100000)
              throw failure("adb_output_limit", "Directory exceeds 100,000 entries");
            files.push({
              name: entry.name,
              path: `${path.replace(/\/+$/, "")}/${entry.name}`,
              kind:
                entry.type === 4
                  ? "directory"
                  : entry.type === 8
                    ? "file"
                    : entry.type === 10
                      ? "symlink"
                      : "other",
              size: exactNumber(entry.size, "File size"),
              modified: exactNumber(entry.mtime, "Modification time"),
              mode: exactNumber(entry.mode, "File mode"),
            });
          }
          return { files };
        });
      }
      case "push": {
        const destination = remotePath(request.destination);
        const file = resources.input(request.source);
        return await withSync(op, async (sync) => {
          const reader = file.stream().getReader();
          const cancel = cleanup(op, () => reader.cancel(op.controller.signal.reason));
          let bytes = 0;
          let ended = false;
          const stream = new ReadableStream<Uint8Array>(
            {
              async pull(controller) {
                try {
                  check(op);
                  const next = await abortable(reader.read(), op.controller.signal);
                  check(op);
                  if (next.done) {
                    ended = true;
                    controller.close();
                    return;
                  }
                  bytes += next.value.byteLength;
                  emit({ kind: "progress", phase: "push", completed: bytes, total: file.size });
                  controller.enqueue(next.value);
                } catch (error) {
                  controller.error(error);
                }
              },
              cancel,
            },
            { highWaterMark: 0 },
          );
          try {
            await abortable(
              track(op, sync.write({ filename: destination, file: stream, permission: 0o644 })),
              op.controller.signal,
            );
            check(op);
            if (!ended || bytes !== file.size)
              throw failure(
                "adb_transfer_incomplete",
                "ADB did not consume the complete source file",
              );
            return { bytes, path: destination };
          } finally {
            await cancel().catch(() => {});
            op.cleanups.delete(cancel);
            reader.releaseLock();
          }
        });
      }
      case "pull": {
        const source = remotePath(request.source);
        return await withSync(op, async (sync) => {
          const metadata = await abortable(
            track(
              op,
              abortable(
                sync.supportsStat ? sync.stat(source) : sync.lstat(source),
                op.connection.disposal.signal,
              ),
            ),
            op.controller.signal,
          );
          check(op);
          // stat follows links; legacy lstat reports the link itself, whose
          // length must never be presented as the target file size.
          let total =
            metadata.type === LinuxFileType.File
              ? exactNumber(metadata.size, "File size")
              : undefined;
          emit({ kind: "progress", phase: "pull", completed: 0, total });
          const target = await output(op, request.destination);
          let bytes = 0;
          await read(sync.read(source), op, async (chunk) => {
            check(op);
            await target.writable.write(chunk);
            check(op);
            bytes = exactNumber(bytes + chunk.length, "Transfer size");
            // Files can change after stat (including zero-sized virtual files).
            // Keep transferring to SYNC DONE instead of reporting over 100%.
            if (total !== undefined && bytes > total) total = undefined;
            emit({ kind: "progress", phase: "pull", completed: bytes, total });
          });
          await target.commit();
          emit({ kind: "progress", phase: "pull", completed: bytes, total: bytes });
          return { bytes, path: request.destination };
        });
      }
      case "capture_screenshot":
      case "screenshot": {
        const result = await shell("screencap -p", op, emit, true);
        if ((result.exit_code !== null && result.exit_code !== 0) || !completePng(result.bytes))
          throw failure(
            "adb_screenshot_unavailable",
            `A complete Android PNG screenshot was not returned. This device may not provide screencap: ${result.stderr || "invalid or incomplete PNG"}`,
          );
        if (request.operation === "screenshot") {
          const target = await output(op, request.destination);
          check(op);
          await target.writable.write(result.bytes);
          check(op);
          await target.commit();
        }
        emit({
          kind: "progress",
          phase: "screenshot",
          completed: result.bytes.length,
          total: result.bytes.length,
        });
        if (request.operation === "capture_screenshot") {
          return { bytes: result.bytes.length, preview_url: pngDataUrl(result.bytes) };
        }
        const url = createPreview(new Blob([result.bytes], { type: "image/png" }));
        previews.add(url);
        return { bytes: result.bytes.length, path: request.destination, preview_url: url };
      }
      case "reboot": {
        const target = request.target;
        if (!["system", "recovery", "bootloader"].includes(target))
          throw failure("adb_invalid_input", "Unsupported ADB reboot target");
        const response = await abortable(
          op.connection.session.power.reboot(target === "system" ? "" : target),
          op.controller.signal,
        );
        if (response.trim()) throw failure("adb_reboot_failed", response.trim());
        return { requested: true, target };
      }
      default:
        throw failure("adb_invalid_input", "Unsupported ADB operation");
    }
  }
  function begin(request: Operation["request"]): Operation {
    const terminal = request.operation === "terminal";
    if ((terminal ? terminalOperation : operation) || connecting || stopping)
      throw failure(
        "adb_busy",
        terminal ? "An ADB terminal is already open" : "Another ADB operation is still running",
      );
    if (!connection) throw failure("adb_not_connected", "Connect an ADB device first");
    if (request.device_id !== connection.info.id)
      throw failure("adb_target_mismatch", "The operation targets a different ADB connection");
    const op: Operation = {
      controller: new AbortController(),
      done: Promise.resolve(),
      connection,
      request,
      cleanups: new Set(),
      pending: new Set(),
    };
    if (terminal) terminalOperation = op;
    else operation = op;
    return op;
  }
  function finish<T>(op: Operation, work: Promise<T>): Promise<T> {
    const aborted = () => {
      void cleanOperation(op);
    };
    op.controller.signal.addEventListener("abort", aborted, { once: true });
    const task = work
      .catch(async (error) => {
        const cause = normalize(op.controller.signal.aborted ? op.controller.signal.reason : error);
        op.controller.abort(cause);
        await cleanOperation(op);
        throw cause;
      })
      .finally(async () => {
        await Promise.allSettled([...op.pending]);
        await cleanOperation(op);
        op.controller.signal.removeEventListener("abort", aborted);
        if (operation === op) operation = null;
        if (terminalOperation === op) terminalOperation = null;
      });
    op.done = task.then(
      () => {},
      () => {},
    );
    return task;
  }
  function terminalSize(cols: number, rows: number) {
    if (![cols, rows].every((value) => Number.isInteger(value) && value >= 1 && value <= 1000))
      throw failure(
        "adb_invalid_input",
        "Terminal rows and columns must be integers between 1 and 1000",
      );
  }

  const client: AdbClient = {
    concurrentTerminal: true,
    fileTransfer:
      options.fileTransfer ??
      typeof (globalThis as { showSaveFilePicker?: unknown }).showSaveFilePicker === "function",
    async listDevices(listOptions) {
      const manager = requireManager();
      let selected: AdbDaemonWebUsbDevice | undefined;
      if (listOptions?.requestPermission) {
        selected = await requestDevice();
      }
      const devices = await manager.getDevices({ filters: [ADB_FILTER] });
      const listed = new Map(
        devices.filter(hasAdbInterface).map((device) => {
          const info = describe(device);
          return [info.id, info] as const;
        }),
      );
      if (selected && hasAdbInterface(selected)) {
        const info = describe(selected);
        listed.set(info.id, info);
      }
      // Enumeration can briefly miss an open handle. Its own disconnected
      // promise, not an unrelated device's similar serial, ends this session.
      if (connection) listed.set(connection.info.id, connection.info);
      return [...listed.values()];
    },
    async connectFromPicker() {
      try {
        return await client.connect();
      } catch (error) {
        // Only choosing no device is quiet; transport/authentication errors
        // (including cancellation after selection) must still reach the UI.
        if (error instanceof PickerCancelled) return null;
        throw error;
      }
    },
    onConnectionChanged(listener) {
      connectionListeners.add(listener);
      notifyConnection(listener);
      return () => connectionListeners.delete(listener);
    },
    connect(deviceId) {
      if (operation || terminalOperation || connecting || stopping)
        return Promise.reject(failure("adb_busy", "Wait for the current ADB operation to finish"));
      let selected: Promise<AdbDaemonWebUsbDevice | undefined>;
      try {
        // The permission picker must be called in the original click handler, before any await.
        selected =
          deviceId === undefined
            ? requestDevice()
            : requireManager()
                .getDevices({ filters: [ADB_FILTER] })
                .then((devices) =>
                  devices.find(
                    (device) => hasAdbInterface(device) && describe(device).id === deviceId,
                  ),
                );
      } catch (error) {
        return Promise.reject(normalize(error));
      }
      const attempt: Attempt = { controller: new AbortController(), done: Promise.resolve() };
      connecting = attempt;
      const task = (async () => {
        let timer: ReturnType<typeof setTimeout> | undefined;
        let opening: Promise<Session> | undefined;
        try {
          const device = await abortable(selected, attempt.controller.signal);
          attempt.controller.signal.throwIfAborted();
          if (!device) {
            if (deviceId === undefined) throw new PickerCancelled();
            throw failure(
              "adb_device_not_found",
              "The exact authorized ADB device is unavailable; select it again",
            );
          }
          if (!hasAdbInterface(device))
            throw failure(
              "adb_invalid_device",
              "The selected device has no ADB interface (ff/42/01)",
            );
          const info = describe(device);
          if (connection?.info.id === info.id) return { ...info, state: "connected" as const };
          let closed: Promise<void> | undefined;
          attempt.close = () => (closed ??= device.raw.close());
          await closeConnection(connection);
          attempt.controller.signal.throwIfAborted();
          states.set(info.id, "unauthorized");
          timer = setTimeout(
            () =>
              attempt.controller.abort(
                failure(
                  "adb_authorization_timeout",
                  "ADB authentication timed out; unlock the device and approve USB debugging",
                ),
              ),
            options.authenticationTimeoutMs ?? 90000,
          );
          opening = openSession(device, attempt.controller.signal).then(async (session) => {
            if (attempt.controller.signal.aborted) {
              await session.close().catch(() => {});
              throw attempt.controller.signal.reason;
            }
            return session;
          });
          const session = await abortable(opening, attempt.controller.signal);
          const current: Connection = {
            device,
            info: { ...info, state: "connected" },
            session,
            disposal: new AbortController(),
          };
          setConnection(current);
          states.delete(info.id);
          const disconnected = () => {
            if (connection !== current) return;
            setConnection(null);
            states.set(info.id, "offline");
            const reason = failure(
              "adb_disconnected",
              "The exact ADB device disconnected during the operation",
            );
            if (operation?.connection === current && operation.request.operation !== "reboot")
              operation.controller.abort(reason);
            if (terminalOperation?.connection === current)
              terminalOperation.controller.abort(reason);
            void closeConnection(current).catch(() => {});
          };
          void session.disconnected.then(disconnected, disconnected);
          return current.info;
        } catch (error) {
          await attempt.close?.().catch(() => {});
          // Wait for a late authentication result to be closed before allowing a new connection.
          if (opening) await opening.catch(() => {});
          throw normalize(
            attempt.controller.signal.aborted ? attempt.controller.signal.reason : error,
          );
        } finally {
          clearTimeout(timer);
          if (connecting === attempt) connecting = null;
        }
      })();
      attempt.done = task.then(
        () => {},
        () => {},
      );
      return task;
    },
    disconnect: () => stop(failure("adb_cancelled", "ADB connection was disconnected")),
    cancel: () =>
      connecting
        ? stop(failure("adb_cancelled", "ADB connection was cancelled"))
        : cancelOperation(operation, failure("adb_cancelled", "ADB operation was cancelled")),
    cancelTerminal: () =>
      cancelOperation(terminalOperation, failure("adb_terminal_closed", "ADB terminal was closed")),
    async saveScreenshot(dataUrl, destination) {
      const bytes = screenshotBytes(dataUrl);
      const writable = await resources.output(destination).createWritable();
      try {
        await writable.write(bytes);
        await writable.close();
      } catch (error) {
        await writable.abort(error).catch(() => {});
        throw normalize(error);
      }
    },
    async run<T>(request: AdbRequest, onEvent: (event: AdbEvent) => void): Promise<T> {
      const op = begin(request);
      return (await finish(
        op,
        execute(request, op, (event) => {
          check(op);
          onEvent(event);
        }),
      )) as T;
    },
    openTerminal(
      deviceId: string,
      size: AdbTerminalOptions,
      onData: (data: string | Uint8Array) => void,
    ): Promise<AdbTerminalSession> {
      let op: Operation;
      try {
        terminalSize(size.cols, size.rows);
        op = begin({ operation: "terminal", device_id: deviceId });
      } catch (error) {
        return Promise.reject(normalize(error));
      }
      let resolveReady!: (value: AdbTerminalSession) => void;
      let rejectReady!: (reason: unknown) => void;
      const ready = new Promise<AdbTerminalSession>((resolve, reject) => {
        resolveReady = resolve;
        rejectReady = reject;
      });
      let closed!: Promise<void>;
      const work = (async () => {
        try {
          const shellProtocol = op.connection.session.subprocess.shellProtocol;
          const process = await acquired<PtyProcess>(
            shellProtocol
              ? shellProtocol.pty({ terminalType: "xterm-256color" })
              : op.connection.session.subprocess.noneProtocol.pty(),
            op,
            async (value) => {
              await value.kill();
            },
          );
          cleanup(op, async () => {
            await process.kill();
          });
          const writer = process.input.getWriter();
          cleanup(op, async () => {
            try {
              await writer.abort(op.controller.signal.reason);
            } catch {
            } finally {
              writer.releaseLock();
            }
          });
          let queue = Promise.resolve();
          function enqueue(task: () => Promise<void>) {
            const pending = queue
              .then(async () => {
                check(op);
                await task();
                check(op);
              })
              .catch((error) => {
                throw normalize(op.controller.signal.aborted ? op.controller.signal.reason : error);
              });
            queue = pending.catch(() => {});
            track(op, pending);
            void pending.catch((error) => op.controller.abort(normalize(error)));
            return pending;
          }
          const status = process.exited.then(
            (value) => ({ code: typeof value === "number" ? value : null, error: null as unknown }),
            (error: unknown) => ({ code: null, error }),
          );
          const pumped = track(
            op,
            read(process.output, op, (bytes) => onData(bytes.slice())),
          );
          void pumped.catch((error) => op.controller.abort(normalize(error)));
          if (process.resize) await enqueue(() => process.resize!(size.rows, size.cols));
          else onData("\r\n[Legacy ADB: terminal resize and exit status are unavailable.]\r\n");
          check(op);
          resolveReady({
            closed,
            async write(data) {
              if (data.length > MAX_OUTPUT)
                throw failure("adb_invalid_input", "Terminal input exceeds the 1 MiB paste limit");
              if (!data.length) return;
              await enqueue(() => writer.write(new TextEncoder().encode(data)));
            },
            async resize(cols, rows) {
              terminalSize(cols, rows);
              check(op);
              if (process.resize) await enqueue(() => process.resize!(rows, cols));
            },
            async close() {
              await cancelOperation(op, failure("adb_terminal_closed", "ADB terminal was closed"));
              await closed;
            },
          });
          await pumped;
          const exited = await abortable(status, op.controller.signal);
          if (exited.error)
            throw failure(
              "adb_shell_incomplete",
              "ADB terminal ended without a confirmed exit status",
              exited.error,
            );
          if (exited.code !== null && exited.code !== 0)
            throw failure("adb_shell_failed", `ADB terminal exited with status ${exited.code}`);
        } catch (error) {
          const cause = normalize(
            op.controller.signal.aborted ? op.controller.signal.reason : error,
          );
          rejectReady(cause);
          if (cause.code !== "adb_terminal_closed" && cause.code !== "adb_cancelled") throw cause;
        }
      })();
      closed = finish(op, work);
      void closed.catch(() => {});
      return ready;
    },
    releasePreview(url) {
      if (previews.delete(url)) revokePreview(url);
    },
  };
  return client;
}

function pngDataUrl(bytes: Uint8Array): string {
  const chunks: string[] = [];
  for (let offset = 0; offset < bytes.length; offset += 16 * 1024) {
    chunks.push(String.fromCharCode(...bytes.subarray(offset, offset + 16 * 1024)));
  }
  return `data:image/png;base64,${btoa(chunks.join(""))}`;
}

function screenshotBytes(dataUrl: string): Uint8Array<ArrayBuffer> {
  const prefix = "data:image/png;base64,";
  if (
    !dataUrl.startsWith(prefix) ||
    dataUrl.length > prefix.length + 4 * Math.ceil(MAX_SCREENSHOT / 3)
  ) {
    throw failure("adb_invalid_screenshot", "Choose a PNG screenshot no larger than 16 MiB");
  }
  const encoded = dataUrl.slice(prefix.length);
  if (encoded.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/.test(encoded)) {
    throw failure("adb_invalid_screenshot", "Screenshot must contain valid PNG base64 data");
  }
  const binary = atob(encoded);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index++) bytes[index] = binary.charCodeAt(index);
  if (bytes.length > MAX_SCREENSHOT || !completePng(bytes)) {
    throw failure("adb_invalid_screenshot", "Screenshot is not a complete PNG image");
  }
  return bytes;
}

function completePng(bytes: Uint8Array): boolean {
  if (
    bytes.length < 45 ||
    ![137, 80, 78, 71, 13, 10, 26, 10].every((value, index) => bytes[index] === value)
  )
    return false;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let offset = 8;
  let first = true;
  let imageData = false;
  while (offset + 12 <= bytes.length) {
    const length = view.getUint32(offset);
    const type = String.fromCharCode(...bytes.subarray(offset + 4, offset + 8));
    if (length > bytes.length - offset - 12 || (first && (type !== "IHDR" || length !== 13)))
      return false;
    if (
      pngCrc(bytes.subarray(offset + 4, offset + 8 + length)) !==
      view.getUint32(offset + 8 + length)
    )
      return false;
    if (first && (!view.getUint32(offset + 8) || !view.getUint32(offset + 12))) return false;
    if (type === "IDAT") imageData = true;
    offset += length + 12;
    first = false;
    if (type === "IEND") return imageData && length === 0 && offset === bytes.length;
  }
  return false;
}

const PNG_CRC_TABLE = Uint32Array.from({ length: 256 }, (_, value) => {
  for (let bit = 0; bit < 8; bit++) value = value & 1 ? 0xedb88320 ^ (value >>> 1) : value >>> 1;
  return value >>> 0;
});
function pngCrc(bytes: Uint8Array): number {
  let crc = 0xffffffff;
  for (const byte of bytes) crc = PNG_CRC_TABLE[(crc ^ byte) & 0xff]! ^ (crc >>> 8);
  return (crc ^ 0xffffffff) >>> 0;
}
