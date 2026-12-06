<script setup lang="ts">
import { nextTick, onMounted, onUnmounted, ref, useId, watch } from "vue";
import type { AppMessage } from "../../composables/useAppDialog";
import { useI18n } from "../../i18n";
import AppButton from "./AppButton.vue";

const props = defineProps<{ message: AppMessage | null }>();
const emit = defineEmits<{ close: [] }>();
const { t } = useI18n();
const dialogRef = ref<HTMLDialogElement | null>(null);
const id = useId();
let previousFocus: HTMLElement | null = null;

function restoreFocus() {
  if (previousFocus?.isConnected) previousFocus.focus({ preventScroll: true });
  previousFocus = null;
}

async function syncDialog() {
  const dialog = dialogRef.value;
  if (!dialog) return;
  const message = props.message;
  if (message) {
    if (!dialog.open) {
      previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      dialog.showModal();
    }
    await nextTick();
    if (dialog.open && props.message === message) {
      dialog
        .querySelector<HTMLButtonElement>("[data-dialog-confirm]")
        ?.focus({ preventScroll: true });
    }
  } else {
    if (dialog.open) dialog.close();
    restoreFocus();
  }
}

watch(() => props.message, syncDialog, { flush: "post" });
onMounted(syncDialog);
onUnmounted(() => {
  if (dialogRef.value?.open) dialogRef.value.close();
  restoreFocus();
});
</script>

<template>
  <Teleport to="body">
    <dialog
      ref="dialogRef"
      class="app-dialog"
      aria-modal="true"
      :aria-labelledby="`${id}-title`"
      :aria-describedby="`${id}-body`"
      @cancel.prevent="emit('close')"
    >
      <template v-if="message">
        <header class="app-dialog__header">
          <span class="app-dialog__icon" aria-hidden="true">
            <svg
              width="22"
              height="22"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="1.8"
              stroke-linecap="round"
            >
              <circle cx="12" cy="12" r="9" />
              <path d="M12 11v6M12 7v.01" />
            </svg>
          </span>
          <h2 :id="`${id}-title`" class="app-dialog__title">{{ message.title }}</h2>
          <button
            type="button"
            class="app-dialog__close"
            :title="t('dialog.close')"
            :aria-label="t('dialog.close')"
            @click="emit('close')"
          >
            <svg
              width="18"
              height="18"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="1.8"
              stroke-linecap="round"
              aria-hidden="true"
            >
              <path d="m6 6 12 12M18 6 6 18" />
            </svg>
          </button>
        </header>
        <div :id="`${id}-body`" class="app-dialog__body">
          <p class="app-dialog__message">{{ message.text }}</p>
          <span v-if="message.highlight" class="app-dialog__highlight">{{
            message.highlight
          }}</span>
        </div>
        <footer class="app-dialog__footer">
          <AppButton variant="primary" data-dialog-confirm autofocus @click="emit('close')">
            {{ message.confirmLabel || t("dialog.confirm") }}
          </AppButton>
        </footer>
      </template>
    </dialog>
  </Teleport>
</template>

<style scoped>
.app-dialog {
  position: fixed;
  inset: 0;
  width: min(440px, calc(100vw - 32px));
  height: fit-content;
  max-height: calc(100vh - 32px);
  max-height: calc(100dvh - 32px);
  margin: auto;
  padding: 0;
  border: 1px solid var(--color-border);
  border-radius: 16px;
  background: var(--color-surface);
  color: var(--color-text-primary);
  box-shadow: 0 24px 72px var(--color-dialog-shadow);
  overflow: hidden;
}

.app-dialog[open] {
  display: flex;
  flex-direction: column;
}

.app-dialog::backdrop {
  background: var(--color-backdrop);
}

.app-dialog__header {
  position: relative;
  display: flex;
  align-items: center;
  gap: 12px;
  flex-shrink: 0;
  padding: 24px 56px 0 24px;
}

.app-dialog__icon {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 40px;
  height: 40px;
  flex-shrink: 0;
  border-radius: 12px;
  background: var(--color-primary-light);
  color: var(--color-primary);
}

.app-dialog__title {
  margin: 0;
  font-size: 18px;
  font-weight: 600;
  line-height: 1.4;
  overflow-wrap: anywhere;
}

.app-dialog__close {
  position: absolute;
  top: 16px;
  right: 16px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 28px;
  height: 28px;
  padding: 0;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--color-text-secondary);
}

.app-dialog__close:hover {
  color: var(--color-text-primary);
  background: var(--color-sidebar-hover);
}

.app-dialog__close:focus-visible,
.app-dialog :deep(.app-btn:focus-visible) {
  outline: 2px solid var(--color-primary);
  outline-offset: 3px;
}

.app-dialog__body {
  flex: 1 1 auto;
  min-height: 0;
  padding: 16px 24px 24px;
  overflow-y: auto;
  overflow-wrap: anywhere;
}

.app-dialog__message {
  margin: 0;
  color: var(--color-text-secondary);
  font-size: 13px;
  line-height: 1.7;
  white-space: pre-wrap;
}

.app-dialog__highlight {
  display: inline-block;
  max-width: 100%;
  margin-top: 16px;
  padding: 8px 16px;
  border: 1px solid var(--color-primary-light);
  border-radius: var(--border-radius-md);
  background: var(--color-surface-hover);
  color: var(--color-primary);
  font-family: var(--font-family-mono);
  font-size: 20px;
  font-weight: 600;
  line-height: 1.4;
}

.app-dialog__footer {
  display: flex;
  justify-content: flex-end;
  flex-shrink: 0;
  padding: 16px 24px;
  border-top: 1px solid var(--color-border);
  background: var(--color-surface-hover);
}
</style>
