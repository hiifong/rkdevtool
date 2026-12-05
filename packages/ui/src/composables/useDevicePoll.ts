import { onMounted, onUnmounted } from "vue";
import { getClient } from "@rkdevtool/client";
import { useAppState, type AppState } from "./useAppState";
import { playDeviceConnected, playDeviceDisconnected } from "../utils/deviceSounds";

/** Subscribe to the injected client's authoritative device snapshots. */
export function useDevicePoll(_intervalMs = 2000, appState?: AppState) {
  const state = appState ?? useAppState();
  const client = getClient();
  const unlisteners: Array<() => void> = [];
  let disposed = false;
  let previous = new Set<string>();
  let primed = false;
  async function refreshDevices() {
    try {
      apply(await client.listDevices(), false);
    } catch (error) {
      state.appendLog(String(error), "error");
    }
  }
  function apply(snapshot: Awaited<ReturnType<typeof client.listDevices>>, sound: boolean) {
    if (disposed || !state.setDevices(snapshot)) return;
    const next = new Set(snapshot.devices.map((d) => d.location_id));
    if (primed && sound) {
      if ([...next].some((id) => !previous.has(id))) playDeviceConnected();
      else if ([...previous].some((id) => !next.has(id))) playDeviceDisconnected();
    }
    previous = next;
    primed = true;
  }
  async function subscribe(dispose: Promise<() => void>) {
    const stop = await dispose;
    if (disposed) stop();
    else unlisteners.push(stop);
  }
  onMounted(async () => {
    try {
      const info = await client.getToolInfo();
      state.appendLog(info.version, "info");
      await subscribe(client.onDevices((snapshot) => apply(snapshot, true)));
      await subscribe(
        client.onLog((event) =>
          state.appendLog(event.text, event.level, event.update ?? false, event.progress_id),
        ),
      );
      await refreshDevices();
    } catch (error) {
      state.appendLog(String(error), "error");
    }
    if (!disposed) document.addEventListener("visibilitychange", onVisibilityChange);
  });
  function onVisibilityChange() {
    if (!document.hidden) void refreshDevices();
  }
  onUnmounted(() => {
    disposed = true;
    unlisteners.forEach((stop) => stop());
    document.removeEventListener("visibilitychange", onVisibilityChange);
  });
  async function onDeviceChange(id: string) {
    if (state.busy.value) return;
    state.selectingDevice.value = true;
    try {
      apply(await client.selectDevice(id), false);
    } catch (error) {
      state.appendLog(String(error), "error");
      await refreshDevices();
    } finally {
      state.selectingDevice.value = false;
    }
  }
  async function connectDevice() {
    if (state.busy.value) return;
    state.selectingDevice.value = true;
    try {
      await client.connect();
      await refreshDevices();
    } catch (error) {
      state.appendLog(String(error), "error");
    } finally {
      state.selectingDevice.value = false;
    }
  }
  return { refreshDevices, onDeviceChange, connectDevice };
}

// Backend busy state arrives with device/task snapshots; no second polling writer.
export function useToolBusyPoll(_appState?: AppState) {}
