import { onScopeDispose, ref, watch, type Ref } from "vue";
import type { FirmwareInfo } from "@rkdevtool/client";

/** Firmware metadata is file-backed; this view model has no device dependency. */
export function useFirmwareInfo(
  firmwarePath: Ref<string>,
  parseFirmware: (path: string) => Promise<FirmwareInfo>,
  reportError: (error: unknown) => void,
) {
  const firmwareVersion = ref("");
  const loaderVersion = ref("");
  const chipInfo = ref("");
  let requestRevision = 0;
  let disposed = false;

  async function refreshFirmwareInfo(reportErrors = true) {
    if (disposed) return;
    const revision = ++requestRevision;
    const path = firmwarePath.value.trim();
    firmwareVersion.value = "";
    loaderVersion.value = "";
    chipInfo.value = "";
    if (!path) return;

    const isCurrent = () =>
      !disposed && revision === requestRevision && path === firmwarePath.value.trim();
    try {
      const info = await parseFirmware(path);
      if (!isCurrent()) return;
      firmwareVersion.value = info.firmware_version || "";
      loaderVersion.value = info.loader_version || "";
      chipInfo.value = info.chip_family || "";
    } catch (error) {
      if (isCurrent() && reportErrors) reportError(error);
    }
  }

  watch(
    firmwarePath,
    (_path, _previous, onCleanup) => {
      onCleanup(() => {
        ++requestRevision;
      });
      void refreshFirmwareInfo(false);
    },
    { immediate: true, flush: "sync" },
  );

  onScopeDispose(() => {
    disposed = true;
    ++requestRevision;
  });

  return { firmwareVersion, loaderVersion, chipInfo, refreshFirmwareInfo };
}
