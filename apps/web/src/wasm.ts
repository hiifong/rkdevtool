import type { FirmwareInfo } from "@rkdevtool/client";
import { createWorkerWasm } from "./worker-client";

export interface BrowserOperationEvent {
  sequence: number;
  stage: string;
  target?: string | null;
  completed: number;
  total?: number | null;
  message: string;
  error?: { code: string; message: string } | null;
}

export interface BrowserFirmwareIndex {
  info: FirmwareInfo;
  source_size: number;
  loader: number | null;
  entries: { name: string; path: string; source_offset: number; source_length: number }[];
}

interface SectorRange {
  start_sector: number;
  sector_count: number;
}

export interface BrowserPlan {
  plan_id: string;
  summary: {
    storage: string;
    warnings?: string[];
    images: (SectorRange & { name: string; erase_ranges?: SectorRange[] })[];
  };
}

export interface BrowserImageRequest {
  name: string;
  parameter_plan_id?: string;
  target: { kind: "partition"; name: string } | { kind: "lba"; start_sector: number };
  verify: boolean;
  reboot: boolean;
}

export interface BrowserSession {
  query(kind: string): Promise<unknown>;
  switchStorage(storage: string): Promise<void>;
  clearSerial(): Promise<unknown>;
  switchUsb3(): Promise<unknown>;
  exportSerialLog(sink: { write(bytes: Uint8Array): Promise<void> }): Promise<unknown>;
  downloadLoader(blob: Blob): Promise<unknown>;
  prepareFirmware(blob: Blob, verify: boolean, noReboot: boolean): Promise<BrowserPlan>;
  prepareImage(blob: Blob, request: BrowserImageRequest): Promise<BrowserPlan>;
  executePlan(blob: Blob, id: string): Promise<unknown>;
  erase(start: number, count: number | null): Promise<unknown>;
  reset(maskrom: boolean): Promise<void>;
  exportImage(
    sink: { write(bytes: Uint8Array): Promise<void> },
    start: number,
    count: number | null,
  ): Promise<unknown>;
  cancel(): void;
  free(): void | Promise<void>;
}

export interface BrowserWasm {
  default(): Promise<unknown>;
  inspectFirmware(blob: Blob): Promise<BrowserFirmwareIndex>;
  WebSession: new (
    bridge: unknown,
    id: string,
    onEvent: (event: BrowserOperationEvent) => void,
  ) => BrowserSession;
}

let loaded: Promise<BrowserWasm> | undefined;
export function loadBrowserWasm(): Promise<BrowserWasm> {
  loaded ??= (async () => {
    // Resolve on the page, since a bundled worker lives under assets/ in a
    // production build. An absolute URL also avoids Vite's ?import helper.
    const url = new URL(`${import.meta.env.BASE_URL}wasm/rkdevtool_wasm.js`, window.location.href)
      .href;
    const worker = new Worker(new URL("./wasm.worker.ts", import.meta.url), {
      type: "module",
      name: "rkdevtool-wasm",
    });
    return createWorkerWasm(worker, url, {
      onFailure: () => {
        loaded = undefined;
      },
    });
  })().catch((error) => {
    loaded = undefined;
    throw error;
  });
  return loaded;
}
