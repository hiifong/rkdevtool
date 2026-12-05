import { attachWorkerRuntime, type WorkerRuntimePort } from "./worker-runtime";

attachWorkerRuntime(globalThis as unknown as WorkerRuntimePort);
