import type {
  BrowserImageRequest,
  BrowserOperationEvent,
  BrowserPlan,
  BrowserSession,
  BrowserWasm,
} from "./wasm";
import { deserializeError, serializeError } from "./worker-protocol";
import type { HostRequest, SessionMethod, WorkerRequest, WorkerResponse } from "./worker-protocol";

/** Main-thread capabilities remain local; the Worker only receives bounded RPCs. */
interface UsbBridge {
  writeControl(
    type: number,
    request: number,
    value: number,
    index: number,
    data: Uint8Array,
  ): Promise<void>;
  writeBulk(data: Uint8Array): Promise<void>;
  readBulk(length: number): Promise<Uint8Array>;
  sleep(milliseconds: number): Promise<void>;
  reconnect(): Promise<void>;
  switchUsb3Reconnect(tag: string): Promise<boolean>;
  isMaskrom(): Promise<boolean>;
}

export interface WorkerEndpoint {
  postMessage(message: unknown, transfer?: Transferable[]): void;
  addEventListener(type: "message", callback: (event: MessageEvent) => void): void;
  addEventListener(type: "error", callback: (event: ErrorEvent) => void): void;
  addEventListener(type: "messageerror", callback: (event: MessageEvent) => void): void;
  removeEventListener(type: "message", callback: (event: MessageEvent) => void): void;
  removeEventListener(type: "error", callback: (event: ErrorEvent) => void): void;
  removeEventListener(type: "messageerror", callback: (event: MessageEvent) => void): void;
  terminate(): void;
}

type SessionCapability = { bridge: UsbBridge; onEvent: (event: BrowserOperationEvent) => void };
type ExportSink = { sessionId: string; write(bytes: Uint8Array): Promise<void> };
type Pending = { resolve(value: unknown): void; reject(error: unknown): void };

/** Worker failures reject outstanding operations; writes are never replayed. */
export async function createWorkerWasm(
  worker: WorkerEndpoint,
  moduleUrl: string,
  options: {
    initializationTimeout?: number;
    onFailure?: () => void;
  } = {},
): Promise<BrowserWasm> {
  const pending = new Map<number, Pending>();
  const sessions = new Map<string, SessionCapability>();
  const sinks = new Map<number, ExportSink>();
  let nextRequest = 0;
  let nextSession = 0;
  let failed: Error | undefined;

  function fail(error: Error) {
    if (failed) return;
    failed = error;
    worker.removeEventListener("message", onMessage);
    worker.removeEventListener("error", onError);
    worker.removeEventListener("messageerror", onMessageError);
    worker.terminate();
    for (const call of pending.values()) call.reject(error);
    pending.clear();
    sessions.clear();
    sinks.clear();
    options.onFailure?.();
  }

  function call(
    method: WorkerRequest["method"],
    args: unknown[],
    sessionId?: string,
    sink?: ExportSink,
  ): Promise<unknown> {
    if (failed) return Promise.reject(failed);
    const id = ++nextRequest;
    if (sink) sinks.set(id, sink);
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      try {
        worker.postMessage({ kind: "request", id, method, sessionId, args });
      } catch (error) {
        pending.delete(id);
        reject(error);
      }
    }).finally(() => {
      sinks.delete(id);
    });
  }

  async function hostCall(request: HostRequest) {
    try {
      const capability = sessions.get(request.sessionId);
      if (!capability || failed) throw new Error("The browser session is closed");
      const bridge = capability.bridge;
      const args = request.args;
      let value: unknown;
      const transfer: Transferable[] = [];
      switch (request.method) {
        case "writeControl":
          await bridge.writeControl(
            args[0] as number,
            args[1] as number,
            args[2] as number,
            args[3] as number,
            args[4] as Uint8Array,
          );
          break;
        case "writeBulk":
          await bridge.writeBulk(args[0] as Uint8Array);
          break;
        case "readBulk": {
          // Own the reply buffer before transferring it away from the bridge.
          const bytes = new Uint8Array(await bridge.readBulk(args[0] as number));
          value = bytes;
          transfer.push(bytes.buffer);
          break;
        }
        case "sleep":
          await bridge.sleep(args[0] as number);
          break;
        case "reconnect":
          await bridge.reconnect();
          break;
        case "switchUsb3Reconnect":
          value = await bridge.switchUsb3Reconnect(args[0] as string);
          break;
        case "isMaskrom":
          value = await bridge.isMaskrom();
          break;
        case "sinkWrite": {
          const sink =
            request.operationId === undefined ? undefined : sinks.get(request.operationId);
          if (!sink || sink.sessionId !== request.sessionId)
            throw new Error("The export stream is closed");
          // Acknowledge only after the browser sink accepts this block.
          await sink.write(args[0] as Uint8Array);
          break;
        }
        default:
          throw new Error("Unsupported browser capability");
      }
      if (!failed)
        worker.postMessage({ kind: "host-response", id: request.id, ok: true, value }, transfer);
    } catch (error) {
      if (!failed) {
        try {
          worker.postMessage({
            kind: "host-response",
            id: request.id,
            ok: false,
            error: serializeError(error),
          });
        } catch {
          fail(new Error("The WASM worker connection was lost; reconnect before continuing"));
        }
      }
    }
  }

  function onMessage(event: MessageEvent) {
    const message = event.data;
    if (message?.kind === "response") {
      const response = message as WorkerResponse;
      const result = pending.get(response.id);
      if (!result) return;
      pending.delete(response.id);
      if (response.ok) result.resolve(response.value);
      else result.reject(deserializeError(response.error));
    } else if (message?.kind === "event") {
      const session = sessions.get(message.sessionId);
      if (session) {
        try {
          session.onEvent(message.event);
        } catch (error) {
          console.warn(error);
        }
      }
    } else if (message?.kind === "host-request") {
      void hostCall(message as HostRequest);
    }
  }
  function onError(event: ErrorEvent) {
    event.preventDefault?.();
    fail(new Error(event.message || "The WASM worker stopped; reconnect before continuing"));
  }
  function onMessageError() {
    fail(new Error("The WASM worker returned an unreadable message"));
  }
  worker.addEventListener("message", onMessage);
  worker.addEventListener("error", onError);
  worker.addEventListener("messageerror", onMessageError);

  const timer = setTimeout(
    () => fail(new Error("WASM worker initialization timed out")),
    options.initializationTimeout ?? 30_000,
  );
  try {
    await call("init", [moduleUrl]);
  } catch (error) {
    fail(error instanceof Error ? error : new Error(String(error)));
    throw error;
  } finally {
    clearTimeout(timer);
  }

  class WorkerSession implements BrowserSession {
    private readonly id = `session:${++nextSession}`;
    private readonly ready: Promise<unknown>;
    private closed = false;
    private cancellationEpoch = 0;
    private release: Promise<void> | undefined;

    constructor(
      bridge: unknown,
      targetId: string,
      onEvent: (event: BrowserOperationEvent) => void,
    ) {
      sessions.set(this.id, { bridge: bridge as UsbBridge, onEvent });
      this.ready = call("createSession", [targetId], this.id);
      // Construction is synchronous; the first method/free observes any error.
      void this.ready.catch(() => {});
    }
    private async invoke<T>(method: SessionMethod, args: unknown[], sink?: ExportSink): Promise<T> {
      if (this.closed) throw new Error("The browser session is closed");
      const epoch = this.cancellationEpoch;
      await this.ready;
      if (this.closed) throw new Error("The browser session is closed");
      if (epoch !== this.cancellationEpoch)
        throw Object.assign(new Error("Operation cancelled"), { code: "cancelled" });
      return (await call("session", [method, ...args], this.id, sink)) as T;
    }
    query(kind: string) {
      return this.invoke("query", [kind]);
    }
    switchStorage(storage: string) {
      return this.invoke<void>("switchStorage", [storage]);
    }
    clearSerial() {
      return this.invoke("clearSerial", []);
    }
    switchUsb3() {
      return this.invoke("switchUsb3", []);
    }
    exportSerialLog(sink: { write(bytes: Uint8Array): Promise<void> }) {
      return this.invoke("exportSerialLog", [], {
        sessionId: this.id,
        write: (bytes) => sink.write(bytes),
      });
    }
    downloadLoader(blob: Blob) {
      return this.invoke("downloadLoader", [blob]);
    }
    prepareFirmware(blob: Blob, verify: boolean, noReboot: boolean) {
      return this.invoke<BrowserPlan>("prepareFirmware", [blob, verify, noReboot]);
    }
    prepareImage(blob: Blob, request: BrowserImageRequest) {
      return this.invoke<BrowserPlan>("prepareImage", [blob, request]);
    }
    executePlan(blob: Blob, id: string) {
      return this.invoke("executePlan", [blob, id]);
    }
    erase(start: number, count: number | null) {
      return this.invoke("erase", [start, count]);
    }
    reset(maskrom: boolean) {
      return this.invoke<void>("reset", [maskrom]);
    }
    exportImage(
      sink: { write(bytes: Uint8Array): Promise<void> },
      start: number,
      count: number | null,
    ) {
      return this.invoke("exportImage", [start, count], {
        sessionId: this.id,
        write: (bytes) => sink.write(bytes),
      });
    }
    cancel() {
      if (this.closed || failed) return;
      this.cancellationEpoch += 1;
      // Message order creates the session before cancellation, without waiting
      // behind an in-flight operation or an export's backpressure.
      try {
        worker.postMessage({ kind: "cancel", sessionId: this.id });
      } catch {
        fail(new Error("The WASM worker connection was lost"));
      }
    }
    free(): Promise<void> {
      this.release ??= (async () => {
        this.closed = true;
        try {
          await this.ready;
          await call("free", [], this.id);
        } finally {
          sessions.delete(this.id);
        }
      })();
      return this.release;
    }
  }

  return {
    default: async () => {},
    inspectFirmware: (blob) =>
      call("inspectFirmware", [blob]) as ReturnType<BrowserWasm["inspectFirmware"]>,
    WebSession: WorkerSession,
  };
}
