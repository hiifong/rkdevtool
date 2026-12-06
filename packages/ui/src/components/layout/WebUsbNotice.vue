<script setup lang="ts">
import { useI18n } from "../../i18n";
import { GITHUB_REPO_URL } from "../../constants/app";

const { locale, t } = useI18n();
const isWindows = /\bWindows\b/i.test(globalThis.navigator?.userAgent ?? "");
</script>

<template>
  <aside v-if="isWindows" class="webusb-notice" :aria-label="t('platform.webSupportTitle')">
    <svg
      class="webusb-notice__icon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="1.8"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
    >
      <path d="M10.3 3.9 2.1 18a2 2 0 0 0 1.7 3h16.4a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0Z" />
      <path d="M12 9v4m0 4h.01" />
    </svg>
    <div class="webusb-notice__content">
      <strong>{{ t("platform.webSupportTitle") }}</strong>
      <p>
        {{ t("platform.webSupportDescription") }}
        <a
          :href="`${GITHUB_REPO_URL}#${locale === 'zh-CN' ? 'windows-webusb-zh' : 'windows-webusb-en'}`"
          target="_blank"
          rel="noopener noreferrer"
          >{{ t("platform.windowsWebUsbGuide") }}</a
        >
        <a :href="`${GITHUB_REPO_URL}/releases`" target="_blank" rel="noopener noreferrer">{{
          t("platform.downloadNative")
        }}</a>
      </p>
    </div>
  </aside>
</template>

<style scoped>
.webusb-notice {
  display: flex;
  flex-shrink: 0;
  gap: 10px;
  margin: 0 24px 8px;
  padding: 8px 12px;
  border-left: 3px solid var(--color-warning);
  border-radius: var(--border-radius-sm);
  background: var(--color-warning-light);
  color: var(--color-text-primary);
  font-size: 12px;
  line-height: 1.5;
}

.webusb-notice__icon {
  flex: 0 0 18px;
  width: 18px;
  height: 18px;
  color: var(--color-warning-text);
}

.webusb-notice__content {
  min-width: 0;
}

.webusb-notice p {
  margin: 2px 0 0;
  overflow-wrap: anywhere;
}

.webusb-notice a {
  display: inline-block;
  margin-inline-start: 8px;
  color: var(--color-primary);
  text-underline-offset: 2px;
}

.webusb-notice a:focus-visible {
  outline: 2px solid var(--color-primary);
  outline-offset: 2px;
}
</style>
