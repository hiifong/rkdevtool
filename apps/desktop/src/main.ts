import { createApp, watch } from "vue";
import { setTheme as setNativeTheme } from "@tauri-apps/api/app";
import App from "@rkdevtool/ui";
import { createAppI18n } from "@rkdevtool/ui/i18n";
import { createAppTheme } from "@rkdevtool/ui/theme";
import "@rkdevtool/ui/styles";
import { configureRuntime } from "@rkdevtool/client";
import { createDesktopClient } from "./client";
import { createDesktopPlatform } from "./platform";

configureRuntime(createDesktopClient(), createDesktopPlatform());
const theme = createAppTheme();
const app = createApp(App).use(createAppI18n()).use(theme);
const stopNativeTheme = watch(
  theme.preference,
  (preference) => {
    // Preserve the native system setting instead of forcing its resolved color.
    void setNativeTheme(preference === "system" ? null : preference).catch((error) => {
      console.warn("Unable to update the native application theme", error);
    });
  },
  { immediate: true, flush: "post" },
);
app.onUnmount(stopNativeTheme);
app.mount("#app");
