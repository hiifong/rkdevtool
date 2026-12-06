import { createApp } from "vue";
import App from "@rkdevtool/ui";
import { createAppI18n } from "@rkdevtool/ui/i18n";
import { createAppTheme } from "@rkdevtool/ui/theme";
import "@rkdevtool/ui/styles";
import { configureRuntime } from "@rkdevtool/client";
import { createBrowserClient } from "./client";
import { createBrowserAdbClient } from "./adb";
import { canSaveBrowserFiles, createBrowserPlatform } from "./platform";
import { BrowserResources } from "./resources";
import packageInfo from "../package.json" with { type: "json" };

const resources = new BrowserResources();
const i18n = createAppI18n();
configureRuntime(
  {
    ...createBrowserClient(resources, {
      exportImage: canSaveBrowserFiles(),
      version: packageInfo.version,
    }),
    adb: createBrowserAdbClient(resources),
  },
  createBrowserPlatform(resources, () => i18n.global.t("platform.chooseAgain")),
);
createApp(App, { guideHref: "./guide/" }).use(i18n).use(createAppTheme()).mount("#app");
