import { ref } from "vue";
import { getClient, getPlatform } from "@rkdevtool/client";
import { useI18n } from "../i18n";

export function useAppUpdater() {
  const { t } = useI18n();
  const checking = ref(false);
  const updating = ref(false);
  const progressText = ref("");
  async function checkForUpdates({ silent = false }: { silent?: boolean } = {}) {
    if (!getClient().capabilities.appUpdates || checking.value || updating.value) return;
    const platform = getPlatform();
    checking.value = true;
    progressText.value = "";
    try {
      const update = await platform.checkUpdate();
      if (!update) {
        if (!silent)
          await platform.message(t("update.upToDate"), { title: t("update.title"), kind: "info" });
        return;
      }
      const detail =
        t("update.available", { version: update.version }) +
        (update.body ? "\n\n" + update.body : "");
      if (
        !(await platform.ask(detail, {
          title: t("update.title"),
          okLabel: t("update.install"),
          cancelLabel: t("update.later"),
        }))
      )
        return;
      updating.value = true;
      await platform.installUpdate((downloaded, total) => {
        progressText.value =
          total > 0
            ? t("update.downloading", {
                percent: String(Math.min(100, Math.round((downloaded / total) * 100))),
              })
            : t("update.downloadingBytes", { bytes: String(downloaded) });
      });
      await platform.relaunch();
    } catch (error) {
      if (!silent)
        await platform.message(t("update.failed", { error: String(error) }), {
          title: t("update.title"),
          kind: "error",
        });
    } finally {
      checking.value = false;
      updating.value = false;
    }
  }
  return { checking, updating, progressText, checkForUpdates };
}
