import type { BrowserImageRequest, BrowserSession, BrowserWasm } from "./wasm";
import {
  SESSION_METHODS,
  deserializeError,
  ownedBytes,
  serializeError,
  type HostMethod,
  type HostResponse,
  type WorkerRequest,
  type WorkerToHost,
} from "./worker-protocol";

/** Minimal common surface of a dedicated worker and a test message endpoint. */
export interface WorkerRuntimePort {
  postMessage(message: WorkerToHost, transfer?: Transferable[]): void;
  addEventListener(type: "message", listener: (event: { data: unknown }) => void): void;
  removeEventListener(type: "message", listener: (event: { data: unknown }) => void): void;
}
export type LoadBindings = (absoluteUrl: string) => Promise<BrowserWasm>;

interface Session {
  wasm: BrowserSession;
  closing: boolean;
  active?: Promise<unknown>;
  operationId?: number;
  disposal?: Promise<void>;
}
interface PendingHost {
  sessionId: string;
  resolve(value: unknown): void;
  reject(error: unknown): void;
}

const importBindings: LoadBindings = async (url) =>
  (await import(/* @vite-ignore */ url)) as BrowserWasm;

/** All protocol processing and firmware reads happen here; USB handles stay in Window. */
export function attachWorkerRuntime(
  port: WorkerRuntimePort,
  loadBindings: LoadBindings = importBindings,
): () => void {
  let disposed = false;
  let moduleUrl: string | undefined;
  let bindings: Promise<BrowserWasm> | undefined;
  let nextHostId = 1;
  const sessions = new Map<string, Session>();
  const creating = new Set<string>();
  const hostCalls = new Map<number, PendingHost>();

  function post(message: WorkerToHost, transfer: Transferable[] = []) {
    if (disposed) throw new Error("The WASM worker is closed");
    port.postMessage(message, transfer);
  }
  function getSession(id: string | undefined): Session {
    const session = id ? sessions.get(id) : undefined;
    if (!session) throw new Error("The WASM session is closed or unavailable");
    return session;
  }
  function initialized(): Promise<BrowserWasm> {
    if (!bindings) throw new Error("The WASM worker has not been initialized");
    return bindings;
  }
  function rejectHostCalls(sessionId: string, error: Error) {
    for (const [id, pending] of hostCalls) {
      if (pending.sessionId !== sessionId) continue;
      hostCalls.delete(id);
      pending.reject(error);
    }
  }
  function callHost(
    sessionId: string,
    method: HostMethod,
    args: unknown[],
    transfer: Transferable[] = [],
  ): Promise<unknown> {
    const session = getSession(sessionId);
    if (disposed || session.operationId === undefined)
      return Promise.reject(new Error("The WASM operation is no longer active"));
    const id = nextHostId++;
    return new Promise((resolve, reject) => {
      hostCalls.set(id, { sessionId, resolve, reject });
      try {
        post(
          { kind: "host-request", id, sessionId, method, args, operationId: session.operationId },
          transfer,
        );
      } catch (error) {
        hostCalls.delete(id);
        reject(error);
      }
    });
  }
  function sendBytes(
    sessionId: string,
    method: "writeBulk" | "sinkWrite",
    data: Uint8Array,
  ): Promise<unknown> {
    const bytes = ownedBytes(data);
    return callHost(sessionId, method, [bytes], [bytes.buffer]);
  }
  function hostBridge(sessionId: string) {
    return {
      writeControl(
        requestType: number,
        request: number,
        value: number,
        index: number,
        data: Uint8Array,
      ) {
        const bytes = ownedBytes(data);
        return callHost(
          sessionId,
          "writeControl",
          [requestType, request, value, index, bytes],
          [bytes.buffer],
        );
      },
      writeBulk: (data: Uint8Array) => sendBytes(sessionId, "writeBulk", data),
      async readBulk(length: number) {
        const bytes = await callHost(sessionId, "readBulk", [length]);
        if (!(bytes instanceof Uint8Array))
          throw new TypeError("USB reads must return a Uint8Array");
        return bytes;
      },
      sleep: (milliseconds: number) => callHost(sessionId, "sleep", [milliseconds]),
      reconnect: () => callHost(sessionId, "reconnect", []),
      switchUsb3Reconnect: (tag: string) => callHost(sessionId, "switchUsb3Reconnect", [tag]),
      isMaskrom: () => callHost(sessionId, "isMaskrom", []),
    };
  }
  function onHostResponse(message: HostResponse) {
    const pending = hostCalls.get(message.id);
    if (!pending) return; // A late reply cannot resurrect a disposed session.
    hostCalls.delete(message.id);
    if (message.ok) pending.resolve(message.value);
    else pending.reject(deserializeError(message.error));
  }
  async function invoke(
    sessionId: string,
    session: BrowserSession,
    args: unknown[],
  ): Promise<unknown> {
    const [method, ...parameters] = args;
    if (typeof method !== "string" || !SESSION_METHODS.has(method))
      throw new Error("Unknown WASM session method");
    switch (method) {
      case "query":
        return session.query(parameters[0] as string);
      case "switchStorage":
        return session.switchStorage(parameters[0] as string);
      case "clearSerial":
        return session.clearSerial();
      case "switchUsb3":
        return session.switchUsb3();
      case "exportSerialLog":
        return session.exportSerialLog({
          write: async (bytes) => {
            await sendBytes(sessionId, "sinkWrite", bytes);
          },
        });
      case "downloadLoader":
        return session.downloadLoader(parameters[0] as Blob);
      case "prepareFirmware":
        return session.prepareFirmware(
          parameters[0] as Blob,
          parameters[1] as boolean,
          parameters[2] as boolean,
        );
      case "prepareImage":
        return session.prepareImage(parameters[0] as Blob, parameters[1] as BrowserImageRequest);
      case "executePlan":
        return session.executePlan(parameters[0] as Blob, parameters[1] as string);
      case "erase":
        return session.erase(parameters[0] as number, parameters[1] as number | null);
      case "reset":
        return session.reset(parameters[0] as boolean);
      case "exportImage":
        return session.exportImage(
          {
            write: async (bytes) => {
              await sendBytes(sessionId, "sinkWrite", bytes);
            },
          },
          parameters[0] as number,
          parameters[1] as number | null,
        );
      default:
        throw new Error("Unknown WASM session method");
    }
  }
  async function free(sessionId: string, session: Session) {
    if (session.disposal) return session.disposal;
    session.closing = true;
    session.disposal = (async () => {
      try {
        session.wasm.cancel();
      } catch {
        /* Disposal still waits for the outstanding invocation. */
      }
      await session.active?.catch(() => {});
      try {
        await session.wasm.free();
      } finally {
        sessions.delete(sessionId);
        rejectHostCalls(sessionId, new Error("The WASM session is closed"));
      }
    })();
    return session.disposal;
  }
  async function handle(request: WorkerRequest) {
    try {
      let value: unknown;
      if (!Array.isArray(request.args)) throw new TypeError("Invalid WASM request arguments");
      switch (request.method) {
        case "init": {
          const url = request.args[0];
          if (typeof url !== "string")
            throw new TypeError("An absolute WASM module URL is required");
          new URL(url); // Relative URLs cannot silently resolve against a bundled worker path.
          if (moduleUrl !== undefined && moduleUrl !== url)
            throw new Error("The WASM module is already initialized");
          moduleUrl = url;
          bindings ??= (async () => {
            const loaded = await loadBindings(url);
            await loaded.default();
            return loaded;
          })();
          await bindings;
          value = true;
          break;
        }
        case "inspectFirmware":
          value = await (await initialized()).inspectFirmware(request.args[0] as Blob);
          break;
        case "createSession": {
          const id = request.sessionId;
          if (!id || sessions.has(id) || creating.has(id))
            throw new Error("A unique WASM session ID is required");
          creating.add(id);
          try {
            const loaded = await initialized();
            if (disposed) throw new Error("The WASM worker is closed");
            const wasm = new loaded.WebSession(
              hostBridge(id),
              request.args[0] as string,
              (event) => {
                if (!disposed && (sessions.has(id) || creating.has(id)))
                  post({ kind: "event", sessionId: id, event });
              },
            );
            sessions.set(id, { wasm, closing: false });
          } finally {
            creating.delete(id);
          }
          break;
        }
        case "session": {
          const session = getSession(request.sessionId);
          if (session.closing) throw new Error("The WASM session is closing");
          if (session.active)
            throw Object.assign(new Error("A WASM session operation is already running"), {
              code: "device_busy",
            });
          session.operationId = request.id;
          session.active = invoke(request.sessionId!, session.wasm, request.args);
          try {
            value = await session.active;
          } finally {
            session.active = undefined;
            session.operationId = undefined;
          }
          break;
        }
        case "free":
          await free(request.sessionId!, getSession(request.sessionId));
          break;
        default:
          throw new Error("Unknown WASM worker method");
      }
      if (!disposed) post({ kind: "response", id: request.id, ok: true, value });
    } catch (error) {
      if (!disposed) {
        try {
          post({ kind: "response", id: request.id, ok: false, error: serializeError(error) });
        } catch {
          dispose();
        }
      }
    }
  }
  const onMessage = ({ data }: { data: unknown }) => {
    if (disposed || !data || typeof data !== "object") return;
    const message = data as { kind?: unknown; id?: unknown; sessionId?: unknown };
    if (message.kind === "host-response" && Number.isSafeInteger(message.id))
      onHostResponse(data as HostResponse);
    else if (message.kind === "cancel" && typeof message.sessionId === "string") {
      // Cancellation must run while the active operation awaits host I/O.
      try {
        sessions.get(message.sessionId)?.wasm.cancel();
      } catch {
        /* No request is associated with this signal. */
      }
    } else if (message.kind === "request" && Number.isSafeInteger(message.id))
      void handle(data as WorkerRequest);
  };
  function dispose() {
    if (disposed) return;
    disposed = true;
    port.removeEventListener("message", onMessage);
    for (const pending of hostCalls.values())
      pending.reject(new Error("The WASM worker is closed"));
    hostCalls.clear();
    for (const [id, session] of sessions) void free(id, session).catch(() => {});
  }
  port.addEventListener("message", onMessage);
  return dispose;
}
