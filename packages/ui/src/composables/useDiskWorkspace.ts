import { computed, ref, shallowRef, watch, type Ref } from "vue";
import type { DiskClient, DiskEvent, PhysicalDisk, PreparedDisk } from "@rkdevtool/client";
import type { AppState } from "./useAppState";
import { createTransferProgress } from "../utils/transferProgress";

type DiskWorkspaceHost = Pick<AppState, "setBusy" | "appendLog"> & {
  busy: Readonly<Ref<boolean>>;
  successMessage(): string;
};
type DiskConfirmation = { source: string; disk: PhysicalDisk; selectionVersion: number };

/** One explicit target confirmation covers preparation, authorization and writing. */
export function createDiskWorkspace(client: DiskClient, host: DiskWorkspaceHost) {
  const imagePath = ref("");
  const diskId = ref("");
  const disks = shallowRef<PhysicalDisk[]>([]);
  const plan = shallowRef<PreparedDisk | null>(null);
  const progress = shallowRef<DiskEvent | null>(null);
  const transfer = createTransferProgress();
  const metrics = shallowRef(transfer.snapshot(performance.now()));
  const confirmation = shallowRef<DiskConfirmation | null>(null);
  const error = ref("");
  const phase = ref<"idle" | "preparing" | "writing" | "done" | "failed">("idle");
  const loading = ref(false);
  const cancelling = ref(false);
  const disposed = ref(false);
  const currentDisk = computed(() => disks.value.find((disk) => disk.id === diskId.value));
  const working = computed(() => phase.value === "preparing" || phase.value === "writing");
  const locked = computed(() => host.busy.value || loading.value || working.value);
  const canStart = computed(() =>
    Boolean(
      !disposed.value &&
      imagePath.value.trim() &&
      currentDisk.value &&
      !currentDisk.value.system &&
      !currentDisk.value.read_only &&
      !locked.value,
    ),
  );
  const canConfirm = computed(() => canStart.value && confirmation.value !== null);
  const percent = computed(() =>
    progress.value?.total
      ? Math.min(100, Math.floor((progress.value.completed / progress.value.total) * 100))
      : null,
  );
  let operationSequence = 0;
  let selectionVersion = 0;
  let metricsTimer: ReturnType<typeof setInterval> | undefined;

  function resetMetrics() {
    if (metricsTimer !== undefined) clearInterval(metricsTimer);
    metricsTimer = undefined;
    transfer.reset();
    metrics.value = transfer.snapshot(performance.now());
  }
  function updateMetrics(event: DiskEvent) {
    const now = performance.now();
    transfer.update(event.stage, event.completed, event.total ?? undefined, now);
    metrics.value = transfer.snapshot(now);
    if (["decompress", "hash_source", "check_source", "write", "verify"].includes(event.stage)) {
      metricsTimer ??= setInterval(() => {
        metrics.value = transfer.snapshot(performance.now());
      }, 500);
    } else if (metricsTimer !== undefined) {
      clearInterval(metricsTimer);
      metricsTimer = undefined;
    }
  }

  function invalidate() {
    selectionVersion++;
    confirmation.value = null;
    if (working.value) return;
    resetMetrics();
    plan.value = null;
    progress.value = null;
    error.value = "";
    phase.value = "idle";
  }
  function report(reason: unknown) {
    error.value =
      reason && typeof reason === "object" && "message" in reason
        ? String(reason.message)
        : String(reason);
    host.appendLog(error.value, "error");
  }
  function onProgress(event: DiskEvent) {
    if (disposed.value || !working.value) return;
    progress.value = event;
    if (cancelling.value) resetMetrics();
    else updateMetrics(event);
    const amount =
      event.total && event.total > 0
        ? ` (${Math.min(100, Math.floor((event.completed / event.total) * 100))}%)`
        : "";
    host.appendLog(
      `${event.message}${amount}`,
      "default",
      true,
      `disk-${operationSequence}-${event.stage}`,
    );
  }
  async function refresh() {
    if (disposed.value || locked.value) return;
    loading.value = true;
    invalidate();
    try {
      const listed = await client.list();
      if (disposed.value) return;
      disks.value = listed;
      if (!disks.value.some((disk) => disk.id === diskId.value)) diskId.value = "";
    } catch (reason) {
      if (disposed.value) return;
      // Never leave a stale disk selectable after enumeration fails.
      disks.value = [];
      diskId.value = "";
      report(reason);
    } finally {
      loading.value = false;
    }
  }
  function requestFlash() {
    if (!canStart.value || !currentDisk.value) return;
    confirmation.value = {
      source: imagePath.value,
      disk: { ...currentDisk.value, mountpoints: [...currentDisk.value.mountpoints] },
      selectionVersion,
    };
  }
  function dismissConfirmation() {
    confirmation.value = null;
  }
  function selectionMatches(consent: DiskConfirmation) {
    const disk = currentDisk.value;
    return (
      !disposed.value &&
      !cancelling.value &&
      consent.selectionVersion === selectionVersion &&
      consent.source === imagePath.value &&
      disk?.id === consent.disk.id &&
      disk.identity === consent.disk.identity &&
      disk.size === consent.disk.size &&
      disk.block_size === consent.disk.block_size &&
      !disk.system &&
      !disk.read_only
    );
  }
  async function flash() {
    if (!canConfirm.value || !confirmation.value) return;
    const consent = confirmation.value;
    // Consume consent before the first async call. A failed/cancelled job needs
    // a fresh user action; preparation never starts a second write by itself.
    confirmation.value = null;
    if (!selectionMatches(consent)) return;
    error.value = "";
    plan.value = null;
    progress.value = null;
    resetMetrics();
    phase.value = "preparing";
    cancelling.value = false;
    operationSequence++;
    host.setBusy(true);
    try {
      const prepared = await client.prepare(consent.source, consent.disk.id, onProgress);
      // Controls are locked, but callers can still mutate the reactive draft.
      // Changes away and back, cancellation, and unmount all invalidate consent.
      if (!selectionMatches(consent)) {
        phase.value = "idle";
        progress.value = null;
        return;
      }
      if (
        prepared.disk.id !== consent.disk.id ||
        prepared.disk.identity !== consent.disk.identity ||
        prepared.disk.size !== consent.disk.size ||
        prepared.disk.block_size !== consent.disk.block_size ||
        prepared.disk.system ||
        prepared.disk.read_only
      )
        throw new Error("The prepared disk does not match the confirmed target");
      plan.value = prepared;
      phase.value = "writing";
      await client.flash(prepared.plan_id, consent.disk.id, onProgress);
      if (disposed.value) return;
      phase.value = "done";
      host.appendLog(host.successMessage(), "success");
    } catch (reason) {
      if (disposed.value) return;
      if (
        cancelling.value ||
        (reason && typeof reason === "object" && "code" in reason && reason.code === "cancelled")
      ) {
        phase.value = "idle";
        progress.value = null;
      } else {
        phase.value = "failed";
        report(reason);
      }
    } finally {
      resetMetrics();
      plan.value = null;
      host.setBusy(false);
      cancelling.value = false;
    }
  }
  async function cancel() {
    if (!working.value || cancelling.value) return;
    cancelling.value = true;
    resetMetrics();
    try {
      await client.cancel();
    } catch (reason) {
      if (!disposed.value) report(reason);
      // Keep consent revoked even when the cancellation request itself fails.
    }
  }
  const stop = watch([imagePath, diskId], invalidate, { flush: "sync" });
  function dispose() {
    disposed.value = true;
    confirmation.value = null;
    resetMetrics();
    stop();
    if (working.value) void cancel();
  }
  return {
    imagePath,
    diskId,
    disks,
    plan,
    progress,
    metrics,
    confirmation,
    error,
    phase,
    loading,
    cancelling,
    currentDisk,
    working,
    locked,
    canStart,
    canConfirm,
    percent,
    refresh,
    requestFlash,
    dismissConfirmation,
    flash,
    cancel,
    report,
    dispose,
  };
}
