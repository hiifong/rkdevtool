import type { DiskClient, DiskEvent, PhysicalDisk, PreparedDisk } from "@rkdevtool/client";
import type { DesktopIpc } from "./client";

export function createDesktopDiskClient(ipc: DesktopIpc): DiskClient {
  let active: { id: string; cancelled: boolean; started: boolean } | undefined;
  async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
    try {
      return await ipc.invoke<T>(command, args);
    } catch (error) {
      if (error instanceof Error) throw error;
      if (error && typeof error === "object" && "message" in error)
        throw Object.assign(new Error(String(error.message)), error);
      throw new Error(String(error));
    }
  }
  async function run<T>(
    command: string,
    args: Record<string, unknown>,
    onProgress: (event: DiskEvent) => void,
  ): Promise<T> {
    if (active) throw new Error("A disk operation is already running");
    const operation = { id: crypto.randomUUID(), cancelled: false, started: false };
    active = operation;
    let stop: (() => void) | undefined;
    try {
      stop = await ipc.listen<{ operation_id: string; event: DiskEvent }>(
        "disk-progress",
        ({ payload }) => {
          if (payload.operation_id === operation.id) onProgress(payload.event);
        },
      );
      if (operation.cancelled)
        throw Object.assign(new Error("Disk operation cancelled"), { code: "cancelled" });
      operation.started = true;
      return await invoke<T>(command, { ...args, operationId: operation.id });
    } finally {
      stop?.();
      active = undefined;
    }
  }
  return {
    list: () => invoke<PhysicalDisk[]>("disk_list"),
    prepare: (path, diskId, onProgress) =>
      run<PreparedDisk>("disk_prepare", { path, diskId }, onProgress),
    flash: (planId, confirmation, onProgress) =>
      run<void>("disk_flash", { planId, confirmation }, onProgress),
    async cancel() {
      if (!active) return;
      active.cancelled = true;
      if (active.started) await invoke<void>("disk_cancel", { operationId: active.id });
    },
  };
}
