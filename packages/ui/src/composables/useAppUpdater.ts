import { onUnmounted, ref } from "vue";
import { getClient, getPlatform } from "@rkdevtool/client";
import { useI18n } from "../i18n/index";

export function useAppUpdater() {
  const { t } = useI18n();
  const checking = ref(false);
  const updating = ref(false);
  const progressText = ref("");
  const updatePrompt = ref<{ version: string; notes: string } | null>(null);
  const platform = getPlatform();
  let pendingConfirmation: ((confirmed: boolean) => void) | null = null;
  let disposed = false;

  function respondToUpdate(confirmed: boolean) {
    const resolve = pendingConfirmation;
    pendingConfirmation = null;
    updatePrompt.value = null;
    resolve?.(confirmed);
  }

  async function closeUpdate() {
    try {
      await platform.closeUpdate();
    } catch {
      // Cleanup must not replace the original check or installation error.
    }
  }

  onUnmounted(() => {
    disposed = true;
    respondToUpdate(false);
    void closeUpdate();
  });

  async function checkForUpdates({ silent = false }: { silent?: boolean } = {}) {
    if (disposed || !getClient().capabilities.appUpdates || checking.value || updating.value)
      return;
    checking.value = true;
    progressText.value = "";
    let userConfirmed = false;
    try {
      const update = await platform.checkUpdate();
      if (disposed) return;
      if (!update) {
        if (!silent)
          await platform.message(t("update.upToDate"), { title: t("update.title"), kind: "info" });
        return;
      }
      userConfirmed = await new Promise<boolean>((resolve) => {
        pendingConfirmation = resolve;
        updatePrompt.value = { version: update.version, notes: update.body?.trim() ?? "" };
      });
      if (!userConfirmed || disposed) return;
      updating.value = true;
      await platform.installUpdate(({ stage, downloaded, total }) => {
        if (disposed) return;
        progressText.value =
          stage === "installing"
            ? t("update.installing")
            : total > 0
              ? t("update.downloading", {
                  percent: String(Math.min(100, Math.round((downloaded / total) * 100))),
                })
              : t("update.downloadingBytes", { bytes: String(downloaded) });
      });
      if (!disposed) await platform.relaunch();
    } catch (error) {
      if (!disposed && (!silent || userConfirmed))
        await platform.message(
          t("update.failed", { error: error instanceof Error ? error.message : String(error) }),
          {
            title: t("update.title"),
            kind: "error",
          },
        );
    } finally {
      respondToUpdate(false);
      await closeUpdate();
      checking.value = false;
      updating.value = false;
    }
  }
  return { checking, updating, progressText, updatePrompt, respondToUpdate, checkForUpdates };
}
