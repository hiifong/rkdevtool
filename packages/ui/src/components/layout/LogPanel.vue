<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from "vue";
import { useAppState } from "../../composables/useAppState";
import { useI18n } from "../../i18n";

const { logs, clearLogs } = useAppState();
const { t } = useI18n();

const contentRef = ref<HTMLElement | null>(null);
const stickToBottom = ref(true);
const copyState = ref<"idle" | "copying" | "copied" | "failed">("idle");
let copyFeedbackTimer: ReturnType<typeof setTimeout> | undefined;

const copyFeedback = computed(() => {
  if (copyState.value === "copying") return t("log.copying");
  if (copyState.value === "copied") return t("log.copied");
  if (copyState.value === "failed") return t("log.copyFailed");
  return "";
});

const levelClass = computed(() => (level: string) => `log-line--${level}`);

function onScroll() {
  const el = contentRef.value;
  if (!el) return;
  stickToBottom.value = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
}

async function scrollToBottom() {
  await nextTick();
  const el = contentRef.value;
  if (!el || !stickToBottom.value) return;
  el.scrollTop = el.scrollHeight;
}

watch(
  () => [logs.value.length, logs.value[logs.value.length - 1]?.text],
  () => {
    scrollToBottom();
  },
);

function handleClear() {
  clearLogs();
  stickToBottom.value = true;
  scrollToBottom();
}

function copyUsingSelection(text: string) {
  const previousFocus = document.activeElement;
  const textarea = document.createElement("textarea");
  textarea.value = text;
  textarea.readOnly = true;
  textarea.style.cssText = "position:fixed;top:0;left:0;opacity:0;pointer-events:none";
  document.body.appendChild(textarea);
  try {
    textarea.select();
    return document.execCommand("copy");
  } finally {
    textarea.remove();
    if (previousFocus instanceof HTMLElement) previousFocus.focus({ preventScroll: true });
  }
}

async function copyLogs() {
  if (!logs.value.length || copyState.value === "copying") return;
  clearTimeout(copyFeedbackTimer);
  copyState.value = "copying";
  const text = logs.value.map((entry) => entry.text).join("\n");
  try {
    let copied = false;
    if (navigator.clipboard?.writeText) {
      try {
        await navigator.clipboard.writeText(text);
        copied = true;
      } catch {
        // Some desktop webviews expose Clipboard without granting write access.
      }
    }
    if (!copied && !copyUsingSelection(text)) throw new Error("Clipboard write failed");
    copyState.value = "copied";
  } catch {
    copyState.value = "failed";
  }
  copyFeedbackTimer = setTimeout(() => {
    copyState.value = "idle";
  }, 4000);
}

onUnmounted(() => clearTimeout(copyFeedbackTimer));
</script>

<template>
  <aside class="log-panel">
    <header class="log-panel__header">
      <span>{{ t("log.title") }}</span>
      <div class="log-panel__actions">
        <span
          class="log-panel__feedback"
          :class="{ 'log-panel__feedback--error': copyState === 'failed' }"
          role="status"
          aria-live="polite"
          >{{ copyFeedback }}</span
        >
        <button
          type="button"
          class="log-panel__copy"
          :title="t('log.copy')"
          :aria-label="t('log.copy')"
          :disabled="!logs.length || copyState === 'copying'"
          @click="copyLogs"
        >
          <svg
            width="15"
            height="15"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <path v-if="copyState === 'copied'" d="m5 12 4 4L19 6" />
            <template v-else>
              <rect x="8" y="8" width="12" height="13" rx="2" />
              <path d="M16 8V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h3" />
            </template>
          </svg>
        </button>
        <button
          type="button"
          class="log-panel__clear"
          :title="t('log.clear')"
          :aria-label="t('log.clear')"
          :disabled="!logs.length"
          @click="handleClear"
        >
          <svg
            width="15"
            height="15"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <path d="M3 6h18M9 6V4h6v2M5 6l1 14h12l1-14M10 10v6M14 10v6" />
          </svg>
        </button>
      </div>
    </header>
    <div ref="contentRef" class="log-panel__content" @scroll="onScroll">
      <p
        v-for="entry in logs"
        :key="entry.id"
        class="log-line"
        :class="[levelClass(entry.level), entry.kind === 'progress' && 'log-line--progress']"
      >
        {{ entry.text }}
      </p>
    </div>
  </aside>
</template>

<style scoped>
.log-panel {
  width: 100%;
  min-width: 0;
  min-height: 0;
  border-top: 1px solid var(--color-border);
  background: var(--color-log-bg);
  display: flex;
  flex-direction: column;
}

.log-panel__header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  height: 32px;
  padding: 0 12px 0 16px;
  border-bottom: 1px solid var(--color-border);
  background: var(--color-surface-hover);
  color: var(--color-text-secondary);
  font-size: 12px;
  font-weight: 600;
  flex-shrink: 0;
}

.log-panel__actions {
  display: flex;
  align-items: center;
  gap: 6px;
}

.log-panel__feedback {
  color: var(--color-log-success);
  font-size: 11px;
  font-weight: 400;
}

.log-panel__feedback--error {
  color: var(--color-danger-text);
}

.log-panel__clear,
.log-panel__copy {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 28px;
  height: 28px;
  border: none;
  background: transparent;
  color: var(--color-text-secondary);
  font-size: 12px;
  padding: 0;
  border-radius: 4px;
}

.log-panel__clear:hover:not(:disabled),
.log-panel__copy:hover:not(:disabled) {
  color: var(--color-text-primary);
  background: var(--color-sidebar-hover);
}

.log-panel__copy:disabled,
.log-panel__clear:disabled {
  opacity: 0.4;
  cursor: default;
}

.log-panel__copy:focus-visible,
.log-panel__clear:focus-visible {
  outline: 2px solid var(--color-primary);
  outline-offset: 1px;
}

.log-panel__content {
  flex: 1;
  min-width: 0;
  min-height: 0;
  overflow-y: auto;
  overflow-x: scroll;
  padding: 8px 16px;
  display: flex;
  flex-direction: column;
  gap: 4px;
  scrollbar-gutter: stable;
}

.log-panel__content::-webkit-scrollbar {
  width: 8px;
  height: 8px;
}

.log-panel__content::-webkit-scrollbar-track {
  background: var(--color-surface-hover);
}

.log-panel__content::-webkit-scrollbar-thumb {
  background: var(--color-scrollbar);
  border-radius: 4px;
}

.log-panel__content::-webkit-scrollbar-thumb:hover {
  background: var(--color-scrollbar-hover);
}

.log-line {
  margin: 0;
  max-width: 100%;
  font-family: var(--font-family-mono);
  font-size: 12px;
  line-height: 18px;
  color: var(--color-log-text);
  white-space: pre;
  overflow-wrap: normal;
  word-break: normal;
  flex-shrink: 0;
}

.log-line--progress {
  color: var(--color-warning-text);
  white-space: pre;
  overflow-wrap: normal;
  word-break: normal;
}

.log-line--success {
  color: var(--color-log-success);
  font-weight: 600;
}

.log-line--info {
  color: var(--color-log-info);
}

.log-line--error {
  color: var(--color-danger-text);
}
</style>
