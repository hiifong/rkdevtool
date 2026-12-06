import { createApp } from "vue";
import { createAppI18n } from "@rkdevtool/ui/i18n";
import { createAppTheme } from "@rkdevtool/ui/theme";
import "@rkdevtool/ui/styles";
import GuideApp from "./GuideApp.vue";

createApp(GuideApp).use(createAppI18n()).use(createAppTheme()).mount("#app");
