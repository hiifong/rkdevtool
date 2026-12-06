import {
  computed,
  inject,
  readonly,
  ref,
  watch,
  type App,
  type ComputedRef,
  type InjectionKey,
  type Ref,
} from "vue";

export type ThemePreference = "light" | "dark" | "system";
const STORAGE_KEY = "rkdevtool-theme";
type ThemeStorage = Pick<Storage, "getItem" | "setItem">;
type ThemeMedia = Pick<MediaQueryList, "matches" | "addEventListener" | "removeEventListener">;
interface ThemeState {
  preference: Readonly<Ref<ThemePreference>>;
  resolvedTheme: ComputedRef<"light" | "dark">;
  setPreference(preference: ThemePreference): void;
}
const THEME_KEY: InjectionKey<ThemeState> = Symbol("rkdevtool-theme");

export interface AppThemeOptions {
  preference?: ThemePreference;
  storage?: ThemeStorage | null;
  document?: Pick<Document, "documentElement"> | null;
  media?: ThemeMedia | null;
}

function browserStorage(): ThemeStorage | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

function browserMedia(): ThemeMedia | null {
  try {
    return globalThis.matchMedia?.("(prefers-color-scheme: dark)") ?? null;
  } catch {
    return null;
  }
}

function savedPreference(storage: ThemeStorage | null): ThemePreference {
  try {
    const saved = storage?.getItem(STORAGE_KEY);
    if (saved === "light" || saved === "dark") return saved;
  } catch {
    // Theme selection must still work when the host blocks local storage.
  }
  return "system";
}

/** Each app owns its theme, browser listeners and persisted preference. */
export function createAppTheme(options: AppThemeOptions = {}) {
  const storage = options.storage === undefined ? browserStorage() : options.storage;
  const document = options.document === undefined ? globalThis.document : options.document;
  const media = options.media === undefined ? browserMedia() : options.media;
  const preference = ref<ThemePreference>(options.preference ?? savedPreference(storage));
  const systemDark = ref(media?.matches ?? false);
  const resolvedTheme = computed(() =>
    preference.value === "system" ? (systemDark.value ? "dark" : "light") : preference.value,
  );

  function systemChanged(event: MediaQueryListEvent) {
    systemDark.value = event.matches;
  }
  media?.addEventListener("change", systemChanged);

  const stopDocument = watch(
    resolvedTheme,
    (theme) => {
      if (document) document.documentElement.dataset.theme = theme;
    },
    { immediate: true, flush: "sync" },
  );
  const stopPersistence = watch(
    preference,
    (value) => {
      try {
        storage?.setItem(STORAGE_KEY, value);
      } catch {
        // The selected theme remains usable without persistence.
      }
    },
    { immediate: true, flush: "sync" },
  );
  function dispose() {
    stopDocument();
    stopPersistence();
    media?.removeEventListener("change", systemChanged);
  }
  const theme = {
    preference: readonly(preference),
    resolvedTheme,
    setPreference(value: ThemePreference) {
      preference.value = value;
    },
  };
  return {
    ...theme,
    install(app: App) {
      app.provide(THEME_KEY, theme);
      app.onUnmount(dispose);
    },
    dispose,
  };
}

export function useTheme() {
  const theme = inject(THEME_KEY);
  if (!theme) throw new Error("Application theme is not configured");
  return theme;
}
