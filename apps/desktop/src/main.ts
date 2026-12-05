import { createApp } from "vue";
import App from "@rkdevtool/ui";
import { createAppI18n } from "@rkdevtool/ui/i18n";
import "@rkdevtool/ui/styles";
import { configureRuntime } from "@rkdevtool/client";
import { createDesktopClient } from "./client";
import { createDesktopPlatform } from "./platform";

configureRuntime(createDesktopClient(), createDesktopPlatform());
createApp(App).use(createAppI18n()).mount("#app");
