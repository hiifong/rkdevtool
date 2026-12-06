import { computed, inject, provide, ref, type InjectionKey } from "vue";
import { useDownloadForm } from "./useDownloadForm";
import { useAdvancedForm } from "./useAdvancedForm";
import { useUpgradeForm } from "./useUpgradeForm";
import type { DeviceState, LogEntry, LogLevel, PageId } from "../types/app";
import type { DeviceSnapshot, RockusbDevice, ToolInfo } from "../types/tool";
import type { AdbDevice } from "@rkdevtool/client";

const APP_STATE_KEY: InjectionKey<ReturnType<typeof createAppState>> = Symbol("app-state");

const PROGRESS_RE = /\d+\s*%/;
const STEP_DONE_RE = /\b(success|fail(ed)?|成功|失败)\s*$/i;
const STEP_START_RE = /^(start to|begin)\b/i;

function isProgressLine(text: string): boolean {
  const t = text.trim();
  if (STEP_DONE_RE.test(t) || STEP_START_RE.test(t)) {
    return false;
  }
  return PROGRESS_RE.test(t) || t.endsWith("...") || /progress/i.test(t);
}

function shouldUpdateLastLine(last: LogEntry, next: string, update: boolean): boolean {
  if (last.progressId !== undefined) return false;
  if (!isProgressLine(next)) return false;
  if (last.kind !== "progress" && !isProgressLine(last.text)) return false;
  if (update) return true;

  const normalize = (value: string) => value.trim().replace(/\.+$/, "").toLowerCase();
  const lastBase = normalize(last.text);
  const nextBase = normalize(next);
  return lastBase.startsWith(nextBase) || nextBase.startsWith(lastBase);
}

let logId = 0;

export function createAppState() {
  const downloadForm = useDownloadForm();
  const advancedForm = useAdvancedForm();
  const upgradeForm = useUpgradeForm();
  const activePage = ref<PageId>("download");
  const adbDevice = ref<AdbDevice | null>(null);
  const deviceState = ref<DeviceState>("disconnected");
  const devices = ref<RockusbDevice[]>([]);
  const selectedDeviceId = ref<string | null>(null);
  const connectionRequest = ref<DeviceSnapshot["connection_request"]>();
  const toolInfo = ref<ToolInfo | null>(null);
  const logs = ref<LogEntry[]>([]);
  const progressLines = new Map<string, number>();
  const requestPending = ref(false);
  const backendBusy = ref(false);
  const selectingDevice = ref(false);
  const busy = computed(() => requestPending.value || backendBusy.value || selectingDevice.value);
  let deviceRevision = -1;

  const deviceSelector = ref("");

  function appendLog(
    text: string,
    level: LogLevel = "default",
    update = false,
    progressId?: string,
  ) {
    const trimmed = text.trim();
    if (!trimmed) return;

    if (progressId !== undefined) {
      const index = progressLines.get(progressId);
      const previous = index === undefined ? undefined : logs.value[index];
      if (index !== undefined && previous?.progressId === progressId) {
        logs.value[index] = { ...previous, text: trimmed, level, kind: "progress" };
      } else {
        progressLines.set(progressId, logs.value.length);
        logs.value.push({ id: ++logId, text: trimmed, level, kind: "progress", progressId });
      }
      return;
    }

    const last = logs.value[logs.value.length - 1];
    const progress = isProgressLine(trimmed);

    if (last && shouldUpdateLastLine(last, trimmed, update)) {
      logs.value[logs.value.length - 1] = {
        ...last,
        text: trimmed,
        level,
        kind: "progress",
      };
      return;
    }

    logs.value.push({
      id: ++logId,
      level,
      text: trimmed,
      kind: progress ? "progress" : "line",
    });
  }

  function clearLogs() {
    logs.value = [];
    progressLines.clear();
  }

  function setDevices(snapshot: DeviceSnapshot) {
    if (snapshot.revision <= deviceRevision) return false;
    deviceRevision = snapshot.revision;
    const previousLabel =
      selectedDeviceId.value === snapshot.selected_device_id ? deviceSelector.value : "";
    devices.value = snapshot.devices;
    selectedDeviceId.value = snapshot.selected_device_id;
    connectionRequest.value = snapshot.connection_request;
    backendBusy.value = snapshot.busy;
    const current = snapshot.devices.find((d) => d.location_id === snapshot.selected_device_id);
    deviceSelector.value = current?.label ?? previousLabel;
    deviceState.value = !current
      ? "disconnected"
      : current.mode.toUpperCase().includes("LOADER")
        ? "loader"
        : "connected";
    return true;
  }

  function setBusy(value: boolean) {
    requestPending.value = value;
  }

  return {
    downloadForm,
    advancedForm,
    upgradeForm,
    activePage,
    adbDevice,
    deviceState,
    devices,
    selectedDeviceId,
    connectionRequest,
    deviceSelector,
    toolInfo,
    logs,
    busy,
    selectingDevice,
    appendLog,
    clearLogs,
    setDevices,
    setBusy,
  };
}

export function provideAppState() {
  const state = createAppState();
  provide(APP_STATE_KEY, state);
  return state;
}

export function useAppState() {
  const state = inject(APP_STATE_KEY);
  if (!state) throw new Error("useAppState must be used within AppShell");
  return state;
}

export type AppState = ReturnType<typeof createAppState>;
