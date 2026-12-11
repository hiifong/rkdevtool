<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, useId, useTemplateRef, watch } from "vue";
import { getClient, getPlatform } from "@rkdevtool/client";
import { useAppState } from "../../composables/useAppState";
import { createDiskWorkspace } from "../../composables/useDiskWorkspace";
import { useI18n } from "../../i18n";
import { logText } from "../../i18n/logText";
import AppButton from "../ui/AppButton.vue";

const client = getClient().disk!;
const { busy, setBusy, appendLog } = useAppState();
const { t } = useI18n();
const workspace = createDiskWorkspace(client, {
  busy,
  setBusy,
  appendLog,
  successMessage: () => logText("disk.success"),
});
const {
  imagePath,
  diskId,
  disks,
  plan,
  progress,
  metrics,
  confirmation,
  error,
  phase,
  loading,
  cancelling,
  currentDisk,
  working,
  locked,
  canStart,
  canConfirm,
  percent,
  refresh,
  requestFlash,
  dismissConfirmation,
  flash,
  cancel,
  report,
} = workspace;
const dialog = useTemplateRef<HTMLDialogElement>("confirmationDialog");
const dialogId = useId();
const imageName = computed(() => imagePath.value.split(/[\\/]/).pop() || imagePath.value);
const byteProgress = computed(
  () =>
    progress.value &&
    ["decompress", "hash_source", "check_source", "write", "verify", "completed"].includes(
      progress.value.stage,
    ),
);
const knownStages = new Set([
  "inspect",
  "decompress",
  "hash_source",
  "check_source",
  "ready",
  "authorize",
  "unmount",
  "sync",
  "write",
  "verify",
  "completed",
]);
const stageTitle = computed(() =>
  progress.value
    ? knownStages.has(progress.value.stage)
      ? t(`disk.stages.${progress.value.stage}`)
      : progress.value.message
    : phase.value === "preparing"
      ? t("disk.preparing")
      : "",
);
const showMetrics = computed(
  () =>
    working.value &&
    !cancelling.value &&
    progress.value &&
    ["decompress", "hash_source", "check_source", "write", "verify"].includes(progress.value.stage),
);
const completedAmount = computed(() => amount(progress.value?.completed ?? 0));
const totalAmount = computed(() => (progress.value?.total ? amount(progress.value.total) : null));
const speedAmount = computed(() =>
  metrics.value.bytesPerSecond === null ? null : amount(metrics.value.bytesPerSecond),
);
const remainingTime = computed(() => {
  if (metrics.value.remainingSeconds === null) return null;
  const seconds = Math.ceil(metrics.value.remainingSeconds);
  return [Math.floor(seconds / 3600), Math.floor((seconds % 3600) / 60), seconds % 60]
    .map((part) => String(part).padStart(2, "0"))
    .join(":");
});
let previousFocus: HTMLElement | null = null;

function amount(bytes: number) {
  for (const [scale, unit] of [
    [2 ** 40, "TiB"],
    [2 ** 30, "GiB"],
    [2 ** 20, "MiB"],
    [2 ** 10, "KiB"],
  ] as const)
    if (bytes >= scale) return { number: (bytes / scale).toFixed(2), unit };
  return { number: Math.round(bytes).toString(), unit: "B" };
}
function size(bytes: number) {
  const { number, unit } = amount(bytes);
  return `${number} ${unit}`;
}
async function browse() {
  if (locked.value) return;
  try {
    const selected = await getPlatform().pickFile(t("disk.chooseImage"));
    if (selected && !locked.value) imagePath.value = selected.id;
  } catch (reason) {
    report(reason);
  }
}
function restoreFocus() {
  if (previousFocus?.isConnected) previousFocus.focus({ preventScroll: true });
  previousFocus = null;
}
async function syncDialog() {
  const element = dialog.value;
  if (!element) return;
  const consent = confirmation.value;
  if (consent) {
    if (!element.open) {
      previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      element.showModal();
    }
    await nextTick();
    if (element.open && confirmation.value === consent)
      element
        .querySelector<HTMLButtonElement>("[data-dialog-cancel]")
        ?.focus({ preventScroll: true });
  } else {
    if (element.open) element.close();
    restoreFocus();
  }
}
watch(confirmation, syncDialog, { flush: "post" });
watch(imagePath, (path) => {
  if (!getClient().capabilities.nativePaths) return;
  try {
    localStorage.setItem("rkdevtool-disk-image", path);
  } catch {
    /* Optional persistence. */
  }
});
onMounted(() => {
  if (getClient().capabilities.nativePaths) {
    try {
      imagePath.value = localStorage.getItem("rkdevtool-disk-image") ?? "";
    } catch {
      /* Optional persistence. */
    }
  }
  void refresh();
});
onUnmounted(() => {
  if (dialog.value?.open) dialog.value.close();
  restoreFocus();
  workspace.dispose();
});
</script>

<template>
  <div class="disk-page">
    <p class="disk-page__intro">{{ t("disk.description") }}</p>
    <div class="disk-steps">
      <section
        class="disk-card disk-choice"
        :class="{ 'disk-choice--selected': imagePath }"
        :aria-label="t('disk.source')"
      >
        <div class="disk-card__heading">
          <h2><span class="disk-step">1</span>{{ t("disk.source") }}</h2>
        </div>
        <span class="disk-choice__icon" aria-hidden="true"
          ><svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.6"
            stroke-linecap="round"
            stroke-linejoin="round"
          >
            <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z" />
            <path d="M14 2v6h6M12 12v6m-3-3h6" /></svg
        ></span>
        <div class="disk-choice__details">
          <strong :title="imagePath">{{ imageName || t("disk.noImage") }}</strong>
          <span v-if="imagePath" class="disk-choice__path" :title="imagePath">{{ imagePath }}</span>
          <p v-else>{{ t("disk.imagePlaceholder") }}</p>
        </div>
        <AppButton
          :variant="imagePath ? 'secondary' : 'primary'"
          :disabled="locked"
          @click="browse"
          >{{ imagePath ? t("disk.changeImage") : t("disk.chooseImage") }}</AppButton
        >
      </section>
      <section
        class="disk-card disk-choice"
        :class="{ 'disk-choice--selected': currentDisk }"
        :aria-label="t('disk.target')"
      >
        <div class="disk-card__heading">
          <h2><span class="disk-step">2</span>{{ t("disk.target") }}</h2>
          <button
            type="button"
            class="disk-icon-button"
            :disabled="locked"
            :title="loading ? t('disk.refreshing') : t('disk.refresh')"
            :aria-label="t('disk.refresh')"
            @click="refresh"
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
              <path d="M20 7v5h-5M4 17v-5h5" />
              <path d="M6.1 6.1a8 8 0 0 1 13.2 3.3M17.9 17.9a8 8 0 0 1-13.2-3.3" />
            </svg>
          </button>
        </div>
        <span class="disk-choice__icon" aria-hidden="true"
          ><svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.6"
            stroke-linecap="round"
            stroke-linejoin="round"
          >
            <path d="m5 3-3 12v4a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-4L19 3zM2 15h20" />
            <path d="M17 18h.01M6 18h.01" /></svg
        ></span>
        <div class="disk-choice__details">
          <strong>{{ currentDisk?.name || t("disk.noTarget") }}</strong><span v-if="currentDisk"
            >{{ size(currentDisk.size) }} · <code>{{ currentDisk.id }}</code></span
          >
          <p v-else>{{ t("disk.targetPrompt") }}</p>
        </div>
        <label class="disk-sr-only" :for="`${dialogId}-target`">{{ t("disk.target") }}</label>
        <select :id="`${dialogId}-target`" v-model="diskId" :disabled="locked">
          <option value="">{{ t("disk.chooseTarget") }}</option>
          <option
            v-for="disk in disks"
            :key="disk.id"
            :value="disk.id"
            :disabled="disk.system || disk.read_only"
          >
            {{ disk.name }} · {{ size(disk.size) }} · {{ disk.id
            }}{{
              disk.system
                ? ` — ${t("disk.systemDisk")}`
                : disk.read_only
                  ? ` — ${t("disk.readOnly")}`
                  : ""
            }}
          </option>
        </select>
      </section>
      <section class="disk-card disk-choice disk-choice--flash" :aria-label="t('disk.start')">
        <div class="disk-card__heading">
          <h2><span class="disk-step">3</span>{{ t("disk.start") }}</h2>
        </div>
        <span class="disk-choice__icon" aria-hidden="true"
          ><svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.6"
            stroke-linecap="round"
            stroke-linejoin="round"
          >
            <path d="m13 2-9 12h7l-1 8 10-12h-7z" /></svg
        ></span>
        <div class="disk-choice__details">
          <strong>{{ t("disk.writeAndVerify") }}</strong>
          <p>{{ t("disk.startHint") }}</p>
        </div>
        <AppButton v-if="working" :disabled="cancelling" @click="cancel">{{
          cancelling ? t("disk.cancelling") : t("disk.cancel")
        }}</AppButton>
        <AppButton v-else variant="primary" :disabled="!canStart" @click="requestFlash">{{
          t("disk.start")
        }}</AppButton>
      </section>
    </div>
    <p class="disk-page__hint">{{ t("disk.formats") }} {{ t("disk.targetHint") }}</p>
    <section v-if="progress || working" class="disk-card disk-progress" aria-live="polite">
      <div class="disk-card__heading">
        <strong>{{ stageTitle }}</strong><span
          v-if="percent !== null"
          class="disk-progress__percent"
          >{{ percent }}%</span
        >
      </div>
      <progress :value="percent ?? undefined" max="100" :aria-label="stageTitle || undefined" />
      <div class="disk-progress__details">
        <div v-if="byteProgress && progress" class="disk-progress__bytes">
          <span class="disk-amount"
            ><span>{{ completedAmount.number }}</span
            ><span>{{ completedAmount.unit }}</span></span
          >
          <template v-if="totalAmount">
            <span>/</span>
            <span class="disk-amount"
              ><span>{{ totalAmount.number }}</span
              ><span>{{ totalAmount.unit }}</span></span
            >
          </template>
        </div>
        <div v-if="showMetrics" class="disk-progress__metrics">
          <span class="disk-progress__metric">
            <span>{{ t("disk.speed") }}</span>
            <span
              class="disk-amount disk-amount--rate"
              :aria-label="speedAmount ? undefined : t('disk.estimating')"
              ><span>{{ speedAmount?.number ?? "—" }}</span
              ><span>{{ speedAmount ? `${speedAmount.unit}/s` : "" }}</span></span
            >
          </span>
          <span class="disk-progress__metric" :title="t('disk.remainingHint')">
            <span>{{ t("disk.remaining") }}</span>
            <span
              class="disk-progress__remaining"
              :aria-label="remainingTime ? undefined : t('disk.estimating')"
              >{{ remainingTime ?? "--:--:--" }}</span
            >
          </span>
        </div>
        <span v-if="plan" class="disk-progress__format"
          >{{ plan.format }} · {{ size(plan.write_bytes) }}</span
        >
      </div>
      <ul v-if="plan?.warnings.length" class="disk-warnings">
        <li v-for="warning in plan.warnings" :key="warning">{{ warning }}</li>
      </ul>
    </section>
    <p v-if="phase === 'done'" class="disk-result disk-result--success" role="status">
      {{ t("disk.success") }}
    </p>
    <p v-if="error" class="disk-result disk-result--error" role="alert">{{ error }}</p>
    <Teleport to="body">
      <dialog
        ref="confirmationDialog"
        class="disk-dialog"
        aria-modal="true"
        :aria-labelledby="`${dialogId}-title`"
        :aria-describedby="`${dialogId}-warning`"
        @cancel.prevent="dismissConfirmation"
      >
        <template v-if="confirmation">
          <header class="disk-dialog__header">
            <span class="disk-dialog__icon" aria-hidden="true"
              ><svg
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                stroke-width="1.8"
                stroke-linecap="round"
                stroke-linejoin="round"
              >
                <path
                  d="m10.3 3.5-8 14A2 2 0 0 0 4 20h16a2 2 0 0 0 1.7-3L13.7 3.5a2 2 0 0 0-3.4 0ZM12 9v4m0 3h.01"
                /></svg
            ></span>
            <h2 :id="`${dialogId}-title`">{{ t("disk.confirmTitle") }}</h2>
          </header>
          <div class="disk-dialog__body">
            <p :id="`${dialogId}-warning`" class="disk-dialog__warning">
              {{ t("disk.eraseWarning") }}
            </p>
            <div class="disk-dialog__target">
              <strong>{{ confirmation.disk.name }}</strong><span>{{
                size(confirmation.disk.size)
              }}</span
              ><code>{{ confirmation.disk.id }}</code>
            </div>
            <dl>
              <dt>{{ t("disk.source") }}</dt>
              <dd>{{ confirmation.source }}</dd>
            </dl>
            <p>{{ t("disk.verifyHint") }}</p>
          </div>
          <footer class="disk-dialog__footer">
            <AppButton data-dialog-cancel @click="dismissConfirmation">{{
              t("disk.cancel")
            }}</AppButton><AppButton variant="destructive" :disabled="!canConfirm" @click="flash">{{
              t("disk.flash")
            }}</AppButton>
          </footer>
        </template>
      </dialog>
    </Teleport>
  </div>
</template>

<style scoped>
.disk-page {
  display: flex;
  flex-direction: column;
  gap: 18px;
  width: 100%;
  max-width: 1120px;
}
.disk-page__intro,
.disk-page__hint,
.disk-card p,
.disk-dialog__body p {
  margin: 0;
  color: var(--color-text-secondary);
  font-size: 13px;
  line-height: 1.6;
}
.disk-page__hint {
  font-size: 12px;
}
.disk-steps {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 16px;
}
.disk-card {
  display: flex;
  flex-direction: column;
  gap: 14px;
  min-width: 0;
  padding: 20px;
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-lg);
  background: var(--color-surface);
}
.disk-choice {
  align-items: stretch;
}
.disk-choice--selected {
  border-color: var(--color-primary-light);
}
.disk-card__heading,
.disk-card__heading h2 {
  display: flex;
  align-items: center;
  gap: 10px;
  margin: 0;
  min-width: 0;
}
.disk-card__heading {
  justify-content: space-between;
  min-height: 28px;
}
.disk-card__heading h2 {
  font-size: 14px;
  font-weight: 600;
}
.disk-step {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
  width: 24px;
  height: 24px;
  border-radius: 7px;
  background: var(--color-primary-light);
  color: var(--color-primary);
  font-size: 12px;
}
.disk-choice__icon {
  display: flex;
  align-items: center;
  justify-content: center;
  align-self: center;
  width: 68px;
  height: 68px;
  margin: 10px 0 0;
  color: var(--color-text-muted);
}
.disk-choice__icon svg {
  width: 42px;
  height: 42px;
}
.disk-choice--selected .disk-choice__icon,
.disk-choice--flash .disk-choice__icon {
  color: var(--color-primary);
}
.disk-choice__details {
  display: flex;
  flex: 1;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 6px;
  min-height: 60px;
  min-width: 0;
  text-align: center;
  font-size: 12px;
  color: var(--color-text-secondary);
}
.disk-choice__details strong {
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--color-text-primary);
  font-size: 13px;
  font-weight: 600;
}
.disk-choice__details > span {
  max-width: 100%;
  overflow-wrap: anywhere;
}
.disk-choice__details .disk-choice__path {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.disk-choice :deep(.app-btn) {
  width: 100%;
}
.disk-choice select {
  width: 100%;
  min-width: 0;
  height: 36px;
  padding: 0 10px;
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-md);
  background: var(--color-surface-hover);
  color: var(--color-text-primary);
  font: inherit;
  font-size: 12px;
  text-overflow: ellipsis;
}
.disk-choice select:disabled,
.disk-icon-button:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}
.disk-icon-button {
  display: inline-flex;
  flex-shrink: 0;
  align-items: center;
  justify-content: center;
  width: 28px;
  height: 28px;
  padding: 4px;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--color-text-secondary);
  cursor: pointer;
}
.disk-icon-button svg {
  width: 18px;
  height: 18px;
}
.disk-icon-button:hover:not(:disabled) {
  background: var(--color-surface-hover);
  color: var(--color-primary);
}
.disk-icon-button:focus-visible,
.disk-choice select:focus-visible,
.disk-dialog :deep(.app-btn:focus-visible) {
  outline: 2px solid var(--color-primary);
  outline-offset: 3px;
}
.disk-progress {
  color: var(--color-text-secondary);
  font-size: 13px;
}
.disk-progress strong {
  color: var(--color-text-primary);
  font-weight: 500;
}
.disk-progress progress {
  width: 100%;
  height: 8px;
  accent-color: var(--color-primary);
}
.disk-progress__details {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 10px 20px;
  font-size: 12px;
}
.disk-progress__bytes,
.disk-progress__metrics,
.disk-progress__metric {
  display: inline-flex;
  align-items: center;
  gap: 8px;
}
.disk-progress__bytes,
.disk-progress__metric,
.disk-progress__format {
  flex-shrink: 0;
  white-space: nowrap;
}
.disk-progress__metrics {
  flex-wrap: wrap;
  gap: 10px 20px;
  margin-inline-start: auto;
}
.disk-amount,
.disk-progress__remaining,
.disk-progress__percent {
  font-family: var(--font-mono, ui-monospace, SFMono-Regular, Menlo, Consolas, monospace);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}
.disk-amount {
  display: inline-grid;
  grid-template-columns: 7ch 3ch;
  column-gap: 0.65ch;
}
.disk-amount > :first-child {
  text-align: right;
}
.disk-progress__bytes {
  gap: 4px;
}
.disk-progress__bytes > .disk-amount {
  column-gap: 0.4ch;
}
.disk-progress__bytes > .disk-amount:not(:first-child) {
  grid-template-columns: max-content 3ch;
}
.disk-amount--rate {
  grid-template-columns: 7ch 5ch;
}
.disk-progress__remaining {
  display: inline-block;
  min-width: 8ch;
  text-align: right;
}
.disk-progress__percent {
  min-width: 4ch;
  text-align: right;
}
.disk-warnings {
  margin: 0;
  padding-left: 18px;
  color: var(--color-warning-text);
  font-size: 12px;
  line-height: 1.6;
}
.disk-result {
  margin: 0;
  padding: 12px 16px;
  border-radius: var(--border-radius-md);
  font-size: 13px;
  line-height: 1.6;
  overflow-wrap: anywhere;
}
.disk-result--success {
  color: var(--color-log-success);
  background: var(--color-success-light);
}
.disk-result--error {
  color: var(--color-danger-text);
  background: var(--color-danger-light);
}
.disk-dialog {
  position: fixed;
  inset: 0;
  width: min(480px, calc(100vw - 32px));
  height: fit-content;
  max-height: calc(100dvh - 32px);
  margin: auto;
  padding: 0;
  border: 1px solid var(--color-border);
  border-radius: 16px;
  background: var(--color-surface);
  color: var(--color-text-primary);
  box-shadow: 0 24px 72px var(--color-dialog-shadow);
}
.disk-dialog[open] {
  display: flex;
  flex-direction: column;
}
.disk-dialog::backdrop {
  background: var(--color-backdrop);
}
.disk-dialog__header {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 22px 24px 0;
}
.disk-dialog__header h2 {
  margin: 0;
  font-size: 18px;
  font-weight: 600;
}
.disk-dialog__icon {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 40px;
  height: 40px;
  flex-shrink: 0;
  border-radius: 12px;
  color: var(--color-warning-text);
  background: var(--color-warning-light);
}
.disk-dialog__icon svg {
  width: 22px;
  height: 22px;
}
.disk-dialog__body {
  display: flex;
  flex-direction: column;
  gap: 18px;
  min-height: 0;
  padding: 18px 24px 24px;
  overflow-y: auto;
}
.disk-dialog__body .disk-dialog__warning {
  color: var(--color-warning-text);
}
.disk-dialog__target {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  gap: 8px 16px;
  padding: 14px 16px;
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-md);
  background: var(--color-surface-hover);
  font-size: 13px;
}
.disk-dialog__target strong {
  overflow-wrap: anywhere;
}
.disk-dialog__target code {
  grid-column: 1 / -1;
  color: var(--color-text-secondary);
  overflow-wrap: anywhere;
}
.disk-dialog__body dl {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin: 0;
  font-size: 12px;
}
.disk-dialog__body dt {
  color: var(--color-text-secondary);
}
.disk-dialog__body dd {
  margin: 0;
  overflow-wrap: anywhere;
  line-height: 1.6;
}
.disk-dialog__footer {
  display: flex;
  justify-content: flex-end;
  flex-shrink: 0;
  gap: 12px;
  padding: 16px 24px;
  border-top: 1px solid var(--color-border);
  background: var(--color-surface-hover);
}
.disk-sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  padding: 0;
  margin: -1px;
  overflow: hidden;
  clip: rect(0, 0, 0, 0);
  white-space: nowrap;
  border: 0;
}
@media (max-width: 900px) {
  .disk-steps {
    grid-template-columns: minmax(0, 1fr);
    gap: 12px;
  }
  .disk-choice {
    display: grid;
    grid-template-columns: 42px minmax(0, 1fr) minmax(130px, 32%);
    align-items: center;
    gap: 10px 16px;
    padding: 16px;
  }
  .disk-card__heading {
    grid-column: 1 / -1;
  }
  .disk-choice__icon {
    width: 42px;
    height: 42px;
    margin: 0;
  }
  .disk-choice__icon svg {
    width: 32px;
    height: 32px;
  }
  .disk-choice__details {
    min-height: 52px;
    align-items: flex-start;
    text-align: left;
  }
}
@media (max-width: 560px) {
  .disk-choice {
    grid-template-columns: 36px minmax(0, 1fr);
    gap: 10px;
  }
  .disk-choice > :deep(.app-btn),
  .disk-choice > select {
    grid-column: 1 / -1;
  }
  .disk-card {
    padding: 16px;
  }
}
</style>
