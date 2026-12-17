/* tslint:disable */
/* eslint-disable */

/**
 * A browser session is bound to a caller-selected physical target. `bridge`
 * must reopen that target or reject; it must never pick another board merely
 * because it is the sole currently authorized WebUSB device.
 */
export class WebSession {
    free(): void;
    [Symbol.dispose](): void;
    cancel(): void;
    clearSerial(): Promise<any>;
    downloadLoader(blob: Blob): Promise<any>;
    erase(start: number, count: any): Promise<any>;
    /**
     * A plan is consumed once. Core rechecks the complete content hash and the
     * exact storage/geometry before any persistent write. Pending plans live
     * only as long as this session, including slow multi-image operations.
     */
    executePlan(blob: Blob, plan_id: string): Promise<any>;
    /**
     * The caller provides a writable file stream, not an in-memory export
     * accumulator. Each write is awaited before the next bounded USB read.
     */
    exportImage(sink: any, start: number, count: any): Promise<any>;
    exportSerialLog(sink: any): Promise<any>;
    forgetPlans(): void;
    constructor(bridge: any, device_id: string, on_event: Function);
    /**
     * Complete preflight is read-only. It never starts RAM Loader implicitly.
     */
    prepareFirmware(blob: Blob, verify: boolean, no_reboot: boolean): Promise<any>;
    prepareImage(blob: Blob, request: any): Promise<any>;
    /**
     * Query the protocol directly, even when a stale USB descriptor still says
     * Maskrom after RAM Loader has started.
     */
    query(kind: string): Promise<any>;
    reset(maskrom: boolean): Promise<any>;
    switchStorage(storage: string): Promise<void>;
    switchUsb3(): Promise<any>;
    readonly busy: boolean;
}

/**
 * Parse metadata from a File/Blob with bounded slices, including packages whose
 * member offsets wrap beyond 4 GiB. The package itself never enters memory.
 */
export function inspectFirmware(blob: Blob): Promise<any>;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly __wbg_websession_free: (a: number, b: number) => void;
    readonly inspectFirmware: (a: number) => number;
    readonly websession_busy: (a: number) => number;
    readonly websession_cancel: (a: number) => void;
    readonly websession_clearSerial: (a: number) => number;
    readonly websession_downloadLoader: (a: number, b: number) => number;
    readonly websession_erase: (a: number, b: number, c: number) => number;
    readonly websession_executePlan: (a: number, b: number, c: number, d: number) => number;
    readonly websession_exportImage: (a: number, b: number, c: number, d: number) => number;
    readonly websession_exportSerialLog: (a: number, b: number) => number;
    readonly websession_forgetPlans: (a: number, b: number) => void;
    readonly websession_new: (a: number, b: number, c: number, d: number, e: number) => void;
    readonly websession_prepareFirmware: (a: number, b: number, c: number, d: number) => number;
    readonly websession_prepareImage: (a: number, b: number, c: number) => number;
    readonly websession_query: (a: number, b: number, c: number) => number;
    readonly websession_reset: (a: number, b: number) => number;
    readonly websession_switchStorage: (a: number, b: number, c: number) => number;
    readonly websession_switchUsb3: (a: number) => number;
    readonly __wasm_bindgen_func_elem_643: (a: number, b: number, c: number, d: number) => void;
    readonly __wasm_bindgen_func_elem_657: (a: number, b: number, c: number, d: number) => void;
    readonly __wbindgen_export: (a: number, b: number) => number;
    readonly __wbindgen_export2: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_export3: (a: number) => void;
    readonly __wbindgen_export4: (a: number, b: number) => void;
    readonly __wbindgen_add_to_stack_pointer: (a: number) => number;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;

/**
 * Instantiates the given `module`, which can either be bytes or
 * a precompiled `WebAssembly.Module`.
 *
 * @param {{ module: SyncInitInput }} module - Passing `SyncInitInput` directly is deprecated.
 *
 * @returns {InitOutput}
 */
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
 * If `module_or_path` is {RequestInfo} or {URL}, makes a request and
 * for everything else, calls `WebAssembly.instantiate` directly.
 *
 * @param {{ module_or_path: InitInput | Promise<InitInput> }} module_or_path - Passing `InitInput` directly is deprecated.
 *
 * @returns {Promise<InitOutput>}
 */
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>): Promise<InitOutput>;
