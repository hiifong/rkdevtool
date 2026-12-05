import { getVersion } from "@tauri-apps/api/app";
import { join } from "@tauri-apps/api/path";
import { open, save, message, ask } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";
import type { PlatformServices } from "@rkdevtool/client";

export function createDesktopPlatform(): PlatformServices {
  let update: Update | null = null;
  async function closeUpdate() {
    const current = update;
    update = null;
    await current?.close();
  }
  return {
    version: () => getVersion(),
    openUrl: (url) => openUrl(url),
    pickFile: async (title) => {
      const path = await open({ multiple: false, directory: false, title });
      return typeof path === "string"
        ? { id: path, name: path.split(/[/\\]/).pop() ?? path, size: 0 }
        : null;
    },
    displayPath: (id) => id,
    open: (options) => open({ ...options, multiple: false }),
    save: (options) => save(options),
    message: async (text, options) => {
      await message(text, options as Parameters<typeof message>[1]);
    },
    ask: (text, options) => ask(text, options as Parameters<typeof ask>[1]),
    join: (parent, child) => join(parent, child),
    checkUpdate: async () => {
      await closeUpdate();
      update = await check();
      return update ? { version: update.version, body: update.body } : null;
    },
    installUpdate: async (progress) => {
      const current = update;
      if (!current) throw new Error("No update selected");
      let downloaded = 0;
      let total = 0;
      await current.downloadAndInstall((event) => {
        if (event.event === "Started") total = event.data.contentLength ?? 0;
        if (event.event === "Progress") downloaded += event.data.chunkLength;
        progress({
          stage: event.event === "Finished" ? "installing" : "downloading",
          downloaded,
          total,
        });
      });
    },
    closeUpdate,
    relaunch: () => relaunch(),
  };
}
