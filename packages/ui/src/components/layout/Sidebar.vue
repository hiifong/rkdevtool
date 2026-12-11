<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";
import { getClient, getPlatform } from "@rkdevtool/client";
import logoUrl from "@rkdevtool/ui/logo.svg";
import type { PageId } from "../../types/app";
import type { Locale } from "../../types/locale";
import { GITHUB_REPO_URL } from "../../constants/app";
import { useAppUpdater } from "../../composables/useAppUpdater";
import { useI18n } from "../../i18n";
import UpdateDialog from "../ui/UpdateDialog.vue";
import packageJson from "../../../package.json";

defineProps<{
  activePage: PageId;
  guideHref?: string;
}>();

const emit = defineEmits<{ navigate: [page: PageId] }>();

const { locale, setLocale, t } = useI18n();
const { checking, updating, progressText, updatePrompt, respondToUpdate, checkForUpdates } =
  useAppUpdater();
const appVersion = ref(`v${packageJson.version}`);
const updateButton = ref<HTMLButtonElement | null>(null);
let restoreUpdateFocus = false;

watch(
  [updatePrompt, checking, updating],
  ([prompt, isChecking, isUpdating], [previousPrompt]) => {
    if (!prompt && previousPrompt) restoreUpdateFocus = true;
    // Closing the native update handle can outlast the dialog's unmount. Wait
    // until the button is enabled and Vue has updated it before restoring focus.
    if (restoreUpdateFocus && !prompt && !isChecking && !isUpdating) {
      restoreUpdateFocus = false;
      updateButton.value?.focus();
    }
  },
  { flush: "post" },
);

const navItems = computed(() => [
  { id: "download" as const, label: t("nav.download") },
  { id: "upgrade" as const, label: t("nav.upgrade") },
  { id: "advanced" as const, label: t("nav.advanced") },
  ...(getClient().disk ? [{ id: "disk" as const, label: t("nav.disk") }] : []),
  ...(getClient().adb ? [{ id: "adb" as const, label: t("nav.adb") }] : []),
]);

const updateButtonLabel = computed(() => {
  if (updating.value && progressText.value) return progressText.value;
  if (checking.value || updating.value) return t("update.checking");
  return t("update.check");
});

function switchLocale(next: Locale) {
  setLocale(next);
}

async function openGithub() {
  try {
    await getPlatform().openUrl(GITHUB_REPO_URL);
  } catch {
    window.open(GITHUB_REPO_URL, "_blank", "noopener,noreferrer");
  }
}

onMounted(async () => {
  try {
    const version = await getPlatform().version();
    appVersion.value = `v${version}`;
  } catch {
    // Keep the shared package version if the host version is unavailable.
  }

  await checkForUpdates({ silent: true });
});
</script>

<template>
  <aside class="sidebar">
    <div class="sidebar__logo">
      <img class="sidebar__mark" :src="logoUrl" width="32" height="32" alt="" aria-hidden="true" />
      <div class="sidebar__identity">
        <span class="sidebar__title">RKDevTool</span>
        <span class="sidebar__subtitle">{{ t("app.subtitle") }}</span>
      </div>
    </div>

    <nav class="sidebar__nav">
      <button
        v-for="item in navItems"
        :key="item.id"
        type="button"
        class="sidebar__nav-item"
        :class="{ 'sidebar__nav-item--active': activePage === item.id }"
        :aria-current="activePage === item.id ? 'page' : undefined"
        @click="emit('navigate', item.id)"
      >
        <svg
          class="sidebar__nav-icon"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="1.8"
          stroke-linecap="round"
          stroke-linejoin="round"
          aria-hidden="true"
        >
          <path v-if="item.id === 'download'" d="M12 3v12m-4-4 4 4 4-4M4 16v4h16v-4" />
          <path
            v-else-if="item.id === 'upgrade'"
            d="M3 12a9 9 0 0 1 15.36-6.36L21 8M21 3v5h-5M21 12a9 9 0 0 1-15.36 6.36L3 16M3 21v-5h5"
          />
          <template v-else-if="item.id === 'disk'">
            <rect x="4" y="3" width="16" height="18" rx="3" />
            <path d="M4 15h16M8 18h.01M12 6v6m-2-2 2 2 2-2" />
          </template>
          <path v-else-if="item.id === 'adb'" d="m5 7 5 5-5 5m8 0h6M3 3h18v18H3Z" />
          <template v-else>
            <path d="M3 6h4m4 0h10M3 12h10m4 0h4M3 18h4m4 0h10" />
            <circle cx="9" cy="6" r="2" />
            <circle cx="15" cy="12" r="2" />
            <circle cx="9" cy="18" r="2" />
          </template>
        </svg>
        <span>{{ item.label }}</span>
      </button>
      <a
        v-if="guideHref"
        class="sidebar__nav-item sidebar__guide"
        :href="guideHref"
        target="_blank"
        rel="noopener noreferrer"
      >
        <svg
          class="sidebar__nav-icon"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="1.8"
          stroke-linecap="round"
          stroke-linejoin="round"
          aria-hidden="true"
        >
          <path
            d="M12 5.5C9 3.5 5.5 3.5 3 4.5v15c2.5-1 6-1 9 1 3-2 6.5-2 9-1v-15c-2.5-1-6-1-9 1Z"
          />
          <path d="M12 5.5v15" />
        </svg>
        <span>{{ t("nav.guide") }}</span>
      </a>
    </nav>

    <div class="sidebar__spacer" />
    <div class="sidebar__footer">
      <div class="sidebar__lang">
        <button
          type="button"
          class="sidebar__lang-btn"
          :class="{ 'sidebar__lang-btn--active': locale === 'zh-CN' }"
          @click="switchLocale('zh-CN')"
        >
          {{ t("lang.zh") }}
        </button>
        <button
          type="button"
          class="sidebar__lang-btn"
          :class="{ 'sidebar__lang-btn--active': locale === 'en' }"
          @click="switchLocale('en')"
        >
          {{ t("lang.en") }}
        </button>
      </div>
      <div class="sidebar__version">{{ appVersion }}</div>
      <button
        ref="updateButton"
        type="button"
        class="sidebar__update"
        v-if="getClient().capabilities.appUpdates"
        :disabled="checking || updating"
        @click="checkForUpdates()"
      >
        {{ updateButtonLabel }}
      </button>
      <a class="sidebar__github" :href="GITHUB_REPO_URL" @click.prevent="openGithub">
        <svg class="sidebar__github-icon" viewBox="0 0 24 24" aria-hidden="true">
          <path
            fill="currentColor"
            d="M12 0C5.37 0 0 5.37 0 12c0 5.31 3.435 9.795 8.205 11.385.6.105.825-.255.825-.57 0-.285-.015-1.23-.015-2.235-3.015.555-3.795-.735-4.035-1.41-.135-.345-.72-1.41-1.23-1.695-.42-.225-1.02-.78-.015-.795.945-.015 1.62.87 1.845 1.23 1.08 1.815 2.805 1.305 3.495.99.105-.78.42-1.305.765-1.605-2.67-.3-5.46-1.335-5.46-5.925 0-1.305.465-2.385 1.23-3.225-.12-.3-.54-1.53.12-3.18 0 0 1.005-.315 3.3 1.23.96-.27 1.98-.405 3-.405s2.04.135 3 .405c2.295-1.56 3.3-1.23 3.3-1.23.66 1.65.24 2.88.12 3.18.765.84 1.23 1.905 1.23 3.225 0 4.605-2.805 5.625-5.475 5.925.435.375.81 1.095.81 2.22 0 1.605-.015 2.895-.015 3.3 0 .315.225.69.825.57A12.02 12.02 0 0 0 24 12c0-6.63-5.37-12-12-12Z"
          />
        </svg>
        <span>GitHub</span>
      </a>
    </div>
  </aside>
  <UpdateDialog
    v-if="updatePrompt"
    :version="updatePrompt.version"
    :notes="updatePrompt.notes"
    :return-focus="updateButton"
    @confirm="respondToUpdate(true)"
    @cancel="respondToUpdate(false)"
  />
</template>

<style scoped>
.sidebar {
  width: var(--sidebar-width);
  height: 100%;
  background: var(--color-sidebar);
  border-right: 1px solid var(--color-border);
  display: flex;
  flex-direction: column;
  padding: 8px 16px 12px;
  flex-shrink: 0;
}

.sidebar__logo {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 20px 0 16px;
}

.sidebar__mark {
  display: block;
  flex-shrink: 0;
  width: 32px;
  height: 32px;
}

.sidebar__identity {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
}

.sidebar__title {
  font-size: 18px;
  font-weight: 700;
  color: var(--color-text-primary);
}

.sidebar__subtitle {
  font-size: 11px;
  color: var(--color-text-muted);
  white-space: nowrap;
}

.sidebar__nav {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.sidebar__nav-item {
  display: flex;
  align-items: center;
  gap: 12px;
  width: 100%;
  height: 40px;
  padding: 0 12px;
  border: none;
  border-radius: var(--border-radius-md);
  background: transparent;
  color: var(--color-text-secondary);
  font-size: 13px;
  text-align: left;
  transition:
    background 0.15s,
    color 0.15s;
}

.sidebar__nav-item:hover {
  background: var(--color-sidebar-hover);
}

.sidebar__guide {
  text-decoration: none;
}

.sidebar__guide:focus-visible {
  outline: 2px solid var(--color-primary);
  outline-offset: 2px;
}

.sidebar__nav-item--active {
  background: var(--color-sidebar-active);
  color: var(--color-primary);
  font-weight: 600;
}

.sidebar__nav-icon {
  width: 18px;
  height: 18px;
  flex-shrink: 0;
}

.sidebar__spacer {
  flex: 1;
}

.sidebar__footer {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
  width: 100%;
}

.sidebar__lang {
  display: flex;
  gap: 8px;
  justify-content: center;
}

.sidebar__lang-btn {
  min-width: 52px;
  height: 28px;
  padding: 0 10px;
  border-radius: 6px;
  border: 1px solid var(--color-border-strong);
  background: transparent;
  color: var(--color-text-secondary);
  font-size: 12px;
  font-weight: 600;
  transition:
    background 0.15s,
    color 0.15s,
    border-color 0.15s;
}

.sidebar__lang-btn:hover {
  background: var(--color-sidebar-hover);
  color: var(--color-text-primary);
}

.sidebar__lang-btn--active {
  background: var(--color-primary-light);
  border-color: var(--color-primary);
  color: var(--color-primary);
}

.sidebar__version {
  margin: 0;
  text-align: center;
  font-size: 12px;
  line-height: 1;
  color: var(--color-text-muted);
}

.sidebar__update {
  width: 100%;
  height: 28px;
  padding: 0 10px;
  border-radius: 6px;
  border: 1px solid var(--color-border-strong);
  background: transparent;
  color: var(--color-text-secondary);
  font-size: 12px;
  font-weight: 600;
  transition:
    background 0.15s,
    color 0.15s,
    border-color 0.15s;
}

.sidebar__update:hover:not(:disabled) {
  background: var(--color-sidebar-hover);
  color: var(--color-text-primary);
}

.sidebar__update:disabled {
  opacity: 0.7;
  cursor: default;
}

.sidebar__github {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  height: 24px;
  padding: 0 8px;
  border-radius: 6px;
  color: var(--color-text-muted);
  font-size: 12px;
  font-weight: 500;
  text-decoration: none;
  transition:
    color 0.15s,
    background 0.15s;
}

.sidebar__github:hover {
  color: var(--color-text-primary);
  background: var(--color-sidebar-hover);
}

.sidebar__github-icon {
  width: 16px;
  height: 16px;
  flex-shrink: 0;
}
</style>
