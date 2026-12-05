import { watch, type App } from "vue";
import { createI18n, useI18n as useVueI18n } from "vue-i18n";
import type { Locale } from "../types/locale";
import zhCN from "./messages/zh-CN";
import en from "./messages/en";

const STORAGE_KEY = "rkdevtool-locale";
const SUPPORTED_LOCALES: readonly Locale[] = ["zh-CN", "en"];
type LocaleStorage = Pick<Storage, "getItem" | "setItem">;

export interface AppI18nOptions {
  locale?: Locale;
  storage?: LocaleStorage | null;
  languages?: readonly string[];
  document?: Pick<Document, "documentElement"> | null;
}

function browserStorage(): LocaleStorage | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

function browserLanguages(): readonly string[] {
  const navigator = globalThis.navigator;
  return navigator?.languages?.length
    ? navigator.languages
    : navigator?.language
      ? [navigator.language]
      : [];
}

function detectLocale(storage: LocaleStorage | null, languages: readonly string[]): Locale {
  try {
    const saved = storage?.getItem(STORAGE_KEY);
    if (SUPPORTED_LOCALES.includes(saved as Locale)) return saved as Locale;
  } catch {
    // Storage access is optional in restricted browsers and desktop webviews.
  }
  for (const tag of languages) {
    const language = tag.toLowerCase().replace(/_/g, "-").split("-")[0];
    if (language === "zh") return "zh-CN";
    if (language === "en") return "en";
  }
  return "en";
}

/** One vue-i18n instance per application; only locale preference belongs to the host. */
export function createAppI18n(options: AppI18nOptions = {}) {
  const storage = options.storage === undefined ? browserStorage() : options.storage;
  const document = options.document === undefined ? globalThis.document : options.document;
  const i18n = createI18n({
    legacy: false,
    locale: options.locale ?? detectLocale(storage, options.languages ?? browserLanguages()),
    fallbackLocale: "zh-CN",
    messages: { "zh-CN": zhCN, en },
    missingWarn: false,
    fallbackWarn: false,
    // Messages are rendered as Vue text nodes, never HTML. Keep named values
    // literal so file paths and device errors are not shown as HTML entities.
    escapeParameter: false,
  });
  const stop = watch(
    i18n.global.locale,
    (locale) => {
      if (document) document.documentElement.lang = locale;
      try {
        storage?.setItem(STORAGE_KEY, locale);
      } catch {
        /* The selected language still works when persistence is unavailable. */
      }
    },
    { immediate: true, flush: "sync" },
  );

  return {
    global: i18n.global,
    install(app: App) {
      app.use(i18n);
      app.onUnmount(stop);
    },
    dispose() {
      stop();
      i18n.dispose();
    },
  };
}

/** Typed presentation helpers; translation and interpolation are vue-i18n's. */
export function useI18n() {
  const composer = useVueI18n({ useScope: "global" });
  function setLocale(next: Locale) {
    composer.locale.value = next;
  }
  return { locale: composer.locale, t: composer.t, setLocale };
}
