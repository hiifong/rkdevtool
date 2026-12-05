import { createI18n } from "vue-i18n";
import en from "./messages/en";

const logs = createI18n({
  legacy: false,
  locale: "en",
  fallbackLocale: "en",
  messages: { en },
  missingWarn: false,
  fallbackWarn: false,
});

/** Device logs stay English for diagnostics and issue reports across UI locales. */
export function logText(key: string, params?: Record<string, string>): string {
  return params ? logs.global.t(key, params) : logs.global.t(key);
}
