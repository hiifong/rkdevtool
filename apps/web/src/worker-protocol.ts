import type { BrowserOperationEvent } from "./wasm";

/** Error's custom properties do not survive structured cloning consistently. */
export interface SerializedError {
  name: string;
  message: string;
  code?: string;
  cause?: SerializedError;
}

export type SessionMethod =
  | "query"
  | "switchStorage"
  | "clearSerial"
  | "switchUsb3"
  | "exportSerialLog"
  | "downloadLoader"
  | "prepareFirmware"
  | "prepareImage"
  | "executePlan"
  | "erase"
  | "reset"
  | "exportImage";
export type HostMethod =
  | "writeControl"
  | "writeBulk"
  | "readBulk"
  | "sleep"
  | "reconnect"
  | "switchUsb3Reconnect"
  | "isMaskrom"
  | "sinkWrite";

export const SESSION_METHODS: ReadonlySet<string> = new Set<SessionMethod>([
  "query",
  "switchStorage",
  "clearSerial",
  "switchUsb3",
  "exportSerialLog",
  "downloadLoader",
  "prepareFirmware",
  "prepareImage",
  "executePlan",
  "erase",
  "reset",
  "exportImage",
]);
export const HOST_METHODS: ReadonlySet<string> = new Set<HostMethod>([
  "writeControl",
  "writeBulk",
  "readBulk",
  "sleep",
  "reconnect",
  "switchUsb3Reconnect",
  "isMaskrom",
  "sinkWrite",
]);

export interface WorkerRequest {
  kind: "request";
  id: number;
  method: "init" | "inspectFirmware" | "createSession" | "session" | "free";
  sessionId?: string;
  args: unknown[];
}
export interface WorkerResponse {
  kind: "response";
  id: number;
  ok: boolean;
  value?: unknown;
  error?: SerializedError;
}
export interface WorkerEvent {
  kind: "event";
  sessionId: string;
  event: BrowserOperationEvent;
}
export interface HostRequest {
  kind: "host-request";
  id: number;
  sessionId: string;
  method: HostMethod;
  args: unknown[];
  operationId?: number;
}
export interface HostResponse {
  kind: "host-response";
  id: number;
  ok: boolean;
  value?: unknown;
  error?: SerializedError;
}
export interface Cancel {
  kind: "cancel";
  sessionId: string;
}
export type HostToWorker = WorkerRequest | HostResponse | Cancel;
export type WorkerToHost = WorkerResponse | WorkerEvent | HostRequest;

export function serializeError(error: unknown, seen = new Set<unknown>()): SerializedError {
  if (seen.has(error) || seen.size >= 8) return { name: "Error", message: "Error cause omitted" };
  seen.add(error);
  if (!error || typeof error !== "object") return { name: "Error", message: String(error) };
  const value = error as { name?: unknown; message?: unknown; code?: unknown; cause?: unknown };
  const serialized: SerializedError = {
    name: typeof value.name === "string" ? value.name : "Error",
    message: typeof value.message === "string" ? value.message : String(error),
  };
  if (typeof value.code === "string") serialized.code = value.code;
  if (value.cause !== undefined) serialized.cause = serializeError(value.cause, seen);
  return serialized;
}

export function deserializeError(
  value: SerializedError | undefined,
): Error & { code?: string; cause?: Error } {
  const error: Error & { code?: string; cause?: Error } = new Error(
    value?.message ?? "Worker operation failed",
  );
  error.name = value?.name ?? "Error";
  if (value?.code !== undefined) error.code = value.code;
  if (value?.cause !== undefined) error.cause = deserializeError(value.cause);
  return error;
}

/** Allocate exactly the bounded view, never transfer a WASM or oversized buffer. */
export function ownedBytes(value: Uint8Array): Uint8Array<ArrayBuffer> {
  if (!(value instanceof Uint8Array)) throw new TypeError("A Uint8Array is required");
  return Uint8Array.from(value);
}
