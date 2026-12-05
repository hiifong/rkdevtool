import { createApp } from "vue";
import App from "@rkdevtool/ui";
import { createAppI18n } from "@rkdevtool/ui/i18n";
import "@rkdevtool/ui/styles";
import { configureRuntime } from "@rkdevtool/client";
import { createBrowserClient } from "./client";
import { canSaveBrowserFiles, createBrowserPlatform } from "./platform";
import { BrowserResources } from "./resources";
import packageInfo from "../package.json" with { type: "json" };

const resources = new BrowserResources();
const i18n = createAppI18n();
configureRuntime(
  createBrowserClient(resources, {
    exportImage: canSaveBrowserFiles(),
    version: packageInfo.version,
  }),
  createBrowserPlatform(resources, () => i18n.global.t("platform.chooseAgain")),
);
createApp(App).use(i18n).mount("#app");
