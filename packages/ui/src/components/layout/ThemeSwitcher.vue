<script setup lang="ts">
import { useTheme, type ThemePreference } from "../../composables/useTheme";
import { useI18n } from "../../i18n";

const { preference, setPreference } = useTheme();
const { t } = useI18n();
const themes: ThemePreference[] = ["system", "light", "dark"];
</script>

<template>
  <div class="theme-switcher" role="group" :aria-label="t('theme.label')">
    <span class="theme-switcher__label">{{ t("theme.label") }}</span>
    <button
      v-for="theme in themes"
      :key="theme"
      type="button"
      class="theme-switcher__button"
      :class="{ 'theme-switcher__button--active': preference === theme }"
      :aria-label="t(`theme.${theme}`)"
      :title="t(`theme.${theme}`)"
      :aria-pressed="preference === theme"
      @click="setPreference(theme)"
    >
      <svg
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="1.8"
        stroke-linecap="round"
        stroke-linejoin="round"
        aria-hidden="true"
      >
        <template v-if="theme === 'light'">
          <circle cx="12" cy="12" r="4" />
          <path
            d="M12 2v2m0 16v2M2 12h2m16 0h2M4.93 4.93l1.42 1.42m11.3 11.3 1.42 1.42M4.93 19.07l1.42-1.42m11.3-11.3 1.42-1.42"
          />
        </template>
        <path v-else-if="theme === 'dark'" d="M20.9 13A9 9 0 0 1 11 3.1 9 9 0 1 0 20.9 13Z" />
        <template v-else>
          <rect x="3" y="4" width="18" height="13" rx="2" />
          <path d="M8 21h8m-4-4v4" />
        </template>
      </svg>
    </button>
  </div>
</template>

<style scoped>
.theme-switcher {
  display: inline-flex;
  flex-shrink: 0;
  align-items: center;
  gap: 6px;
  white-space: nowrap;
}

.theme-switcher__label {
  margin-inline-end: 4px;
  color: var(--color-text-secondary);
  font-size: 12px;
}

.theme-switcher__button {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 32px;
  height: 28px;
  padding: 0;
  border: 1px solid var(--color-border-strong);
  border-radius: 6px;
  background: transparent;
  color: var(--color-text-secondary);
}

.theme-switcher__button:hover {
  background: var(--color-surface-hover);
  color: var(--color-text-primary);
}

.theme-switcher__button--active,
.theme-switcher__button--active:hover {
  border-color: var(--color-primary);
  background: var(--color-primary-light);
  color: var(--color-primary);
}

.theme-switcher__button:focus-visible {
  outline: 2px solid var(--color-primary);
  outline-offset: 2px;
}

.theme-switcher__button svg {
  width: 16px;
  height: 16px;
}
</style>
