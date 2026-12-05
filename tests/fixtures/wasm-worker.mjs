// Node adapter for the production Worker runtime. Only loading bytes and the
// Worker message surface differ from the browser; the generated WASM is real.
import "../../scripts/register-typescript.mjs";
import { readFile } from "node:fs/promises";
import { parentPort, threadId, isMainThread } from "node:worker_threads";

const { attachWorkerRuntime } = await import("../../apps/web/src/worker-runtime.ts");
const moduleUrl = new URL("../../apps/web/public/wasm/rkdevtool_wasm.js", import.meta.url);
const wasmUrl = new URL("../../apps/web/public/wasm/rkdevtool_wasm_bg.wasm", import.meta.url);
const listeners = new Map();
const port = {
  postMessage(message, transfer) {
    parentPort.postMessage(message, transfer);
  },
  addEventListener(_type, listener) {
    const adapted = (data) => listener({ data });
    listeners.set(listener, adapted);
    parentPort.on("message", adapted);
  },
  removeEventListener(_type, listener) {
    parentPort.off("message", listeners.get(listener));
    listeners.delete(listener);
  },
};
attachWorkerRuntime(port, async (requestedUrl) => {
  if (requestedUrl !== moduleUrl.href)
    throw new Error("The test must load the actual generated module");
  const bindings = await import(moduleUrl.href);
  return {
    ...bindings,
    default: async () => bindings.default({ module_or_path: await readFile(wasmUrl) }),
    async inspectFirmware(blob) {
      parentPort.postMessage({
        kind: "test-observation",
        threadId,
        isMainThread,
        blob: blob instanceof Blob,
        size: blob.size,
      });
      return bindings.inspectFirmware(blob);
    },
  };
});
