<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { getClient, getPlatform, type AdbFile } from "@rkdevtool/client";
import AppButton from "../ui/AppButton.vue";
import AdbTerminal from "../adb/AdbTerminal.vue";
import AdbDeviceSelect from "../adb/AdbDeviceSelect.vue";
import AdbScreenshotPreview from "../adb/AdbScreenshotPreview.vue";
import { useAppState } from "../../composables/useAppState";
import { createAdbWorkspace, parentAdbPath } from "../../composables/useAdbWorkspace";
import { commandErrorLog } from "../../composables/useToolCommand";
import { useI18n } from "../../i18n";

const client = getClient().adb!;
const emit = defineEmits<{ layoutChange: [] }>();
const state = useAppState();
const { busy, appendLog } = state;
const { t } = useI18n();
const workspace = createAdbWorkspace(client, state);
const {
  devices,
  selected,
  connected,
  info,
  running,
  cancelling,
  files,
  directory,
  uploadPath: remotePath,
  preview,
  progress,
  ready,
} = workspace;
const tab = ref<"shell" | "files" | "screen">("shell");
const terminalRunning = ref(false);
const taskBusy = computed(
  () => busy.value || (terminalRunning.value && !client.concurrentTerminal),
);
const targetBusy = computed(() => busy.value || terminalRunning.value);
const model = computed(
  () => info.value?.properties["ro.product.model"] ?? connected.value?.label ?? "",
);
const androidVersion = computed(() => info.value?.properties["ro.build.version.release"] ?? "");
const percent = computed(() =>
  progress.value?.total === undefined
    ? null
    : progress.value.total === 0
      ? 100
      : Math.min(100, Math.floor(((progress.value.completed ?? 0) / progress.value.total) * 100)),
);
const progressLabel = computed(() => {
  const phase = progress.value?.phase;
  return t(
    phase === "pull"
      ? "adb.downloading"
      : phase === "push"
        ? "adb.uploading"
        : phase === "screenshot"
          ? "adb.capturing"
          : "adb.transferring",
  );
});
const progressSize = computed(() => {
  if (progress.value?.completed === undefined) return "";
  const completed = displaySize(progress.value.completed);
  return progress.value.total === undefined
    ? completed
    : `${completed} / ${displaySize(progress.value.total)}`;
});

onBeforeUnmount(workspace.dispose);
onMounted(() => emit("layoutChange"));
watch([ready, info, tab], async () => {
  await nextTick();
  emit("layoutChange");
});

function selectDevice() {
  // Selection changes require a new connection, never silently redirect a command.
  connected.value = null;
  info.value = null;
  files.value = [];
}
function displaySize(bytes: number) {
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(1)} GiB`;
  if (bytes >= 1024 ** 2) return `${(bytes / 1024 ** 2).toFixed(1)} MiB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${bytes} B`;
}
async function chooseUpload() {
  try {
    const file = await getPlatform().pickFile(t("adb.chooseUpload"), { allowEmpty: true });
    if (!file) return;
    const destination = remotePath.value.endsWith("/")
      ? remotePath.value + file.name
      : remotePath.value;
    if (!destination.startsWith("/")) throw new Error(t("adb.absolutePath"));
    const result = await workspace.transfer("push", file.id, destination);
    if (result)
      appendLog(
        t("adb.uploadComplete", { name: file.name, size: displaySize(result.bytes) }),
        "success",
      );
  } catch (error) {
    appendLog(...commandErrorLog(error));
  }
}
async function download(file: AdbFile) {
  try {
    const destination = await getPlatform().save({
      title: t("adb.chooseDownload"),
      defaultPath: file.name,
    });
    if (destination) {
      const result = await workspace.transfer("pull", file.path, destination);
      if (result)
        appendLog(
          t("adb.downloadComplete", { name: file.name, size: displaySize(result.bytes) }),
          "success",
        );
    }
  } catch (error) {
    appendLog(...commandErrorLog(error));
  }
}
async function saveScreenshot(image: { dataUrl: string; suggestedName: string }) {
  try {
    const destination = await getPlatform().save({
      title: t("adb.chooseScreenshot"),
      defaultPath: image.suggestedName,
      filters: [{ name: "PNG", extensions: ["png"] }],
    });
    if (destination && (await workspace.saveScreenshot(image.dataUrl, destination)))
      appendLog(t("adb.screenshotSaved"), "success");
  } catch (error) {
    appendLog(...commandErrorLog(error));
  }
}
</script>

<template>
  <section class="adb-page" :aria-label="t('page.adb')">
    <Teleport to="#adb-device-controls" defer>
      <div class="adb-connect">
        <AdbDeviceSelect
          id="adb-device"
          v-model="selected"
          :devices="devices"
          :label="t('adb.device')"
          :placeholder="t('adb.chooseDevice')"
          :disabled="targetBusy"
          @change="selectDevice"
        />
        <AppButton :disabled="targetBusy" @click="workspace.refresh">{{
          t("adb.refresh")
        }}</AppButton>
        <AppButton
          v-if="!ready"
          variant="primary"
          :disabled="targetBusy"
          @click="workspace.connect"
          >{{ t("adb.connect") }}</AppButton
        >
        <AppButton v-else :disabled="busy" @click="workspace.disconnect">{{
          t("adb.disconnect")
        }}</AppButton>
        <AppButton
          v-if="running"
          variant="destructive"
          :disabled="cancelling"
          @click="workspace.cancel"
          >{{ t(cancelling ? "adb.cancelling" : "adb.cancel") }}</AppButton
        >
      </div>
    </Teleport>
    <p class="adb-hint" data-workspace-fixed>{{ t("adb.setup") }}</p>
    <div v-if="ready" class="adb-summary" data-workspace-fixed>
      <span class="adb-summary__model">{{ model }}</span>
      <span v-if="androidVersion">Android {{ androidVersion }}</span>
      <span>{{ connected?.serial }}</span>
      <span class="adb-summary__spacer" />
      <AppButton size="sm" :disabled="targetBusy" @click="workspace.reboot('system')">{{
        t("adb.rebootSystem")
      }}</AppButton>
      <AppButton size="sm" :disabled="targetBusy" @click="workspace.reboot('recovery')"
        >Recovery</AppButton
      >
      <AppButton
        size="sm"
        :disabled="targetBusy"
        :title="t('adb.bootloaderHint')"
        @click="workspace.reboot('bootloader')"
        >Bootloader</AppButton
      >
    </div>
    <div class="adb-tabs" role="tablist" :aria-label="t('page.adb')" data-workspace-fixed>
      <button
        v-for="item in ['shell', 'files', 'screen'] as const"
        :id="`adb-tab-${item}`"
        :key="item"
        type="button"
        role="tab"
        :disabled="busy && tab !== item"
        :aria-selected="tab === item"
        :aria-controls="`adb-panel-${item}`"
        :class="{ active: tab === item }"
        @click="tab = item"
      >
        {{ t(`adb.${item}`) }}
      </button>
    </div>
    <p v-if="terminalRunning && !client.concurrentTerminal" class="adb-hint" data-workspace-fixed>
      {{ t("adb.directUsbExclusive") }}
    </p>
    <div
      v-show="tab === 'shell'"
      id="adb-panel-shell"
      role="tabpanel"
      aria-labelledby="adb-tab-shell"
      class="adb-panel"
      :class="{ 'adb-panel--terminal': tab === 'shell' }"
    >
      <AdbTerminal
        :client="client"
        :device-id="connected?.id ?? null"
        @running-change="terminalRunning = $event"
      />
    </div>
    <div
      v-show="tab === 'files'"
      id="adb-panel-files"
      role="tabpanel"
      aria-labelledby="adb-tab-files"
      class="adb-panel"
    >
      <form class="adb-toolbar" @submit.prevent="workspace.browse()">
        <AppButton
          :disabled="taskBusy || !ready || directory === '/'"
          :aria-label="t('adb.parent')"
          @click="workspace.browse(parentAdbPath(directory))"
          >↑</AppButton
        >
        <label class="sr-only" for="adb-directory">{{ t("adb.directory") }}</label>
        <input id="adb-directory" v-model="directory" :disabled="taskBusy" spellcheck="false" />
        <AppButton type="submit" :disabled="taskBusy || !ready">{{ t("adb.browse") }}</AppButton>
      </form>
      <div class="adb-file-list">
        <table>
          <thead>
            <tr>
              <th>{{ t("download.name") }}</th>
              <th>{{ t("adb.size") }}</th>
              <th>{{ t("adb.actions") }}</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="file in files" :key="file.path">
              <td>
                <button
                  v-if="file.kind === 'directory'"
                  type="button"
                  class="adb-directory"
                  :disabled="taskBusy"
                  @click="workspace.browse(file.path)"
                >
                  <span aria-hidden="true">▸</span> {{ file.name }}/</button
                ><span v-else>{{ file.name }}</span>
              </td>
              <td>{{ file.kind === "directory" ? "—" : displaySize(file.size) }}</td>
              <td>
                <AppButton
                  v-if="file.kind === 'file'"
                  size="sm"
                  :disabled="taskBusy || !ready || !client.fileTransfer"
                  @click="download(file)"
                  >{{ t("adb.download") }}</AppButton
                >
              </td>
            </tr>
            <tr v-if="!files.length">
              <td colspan="3" class="adb-empty">{{ t("adb.filesHint") }}</td>
            </tr>
          </tbody>
        </table>
      </div>
      <div class="adb-toolbar">
        <label for="adb-upload-path">{{ t("adb.destination") }}</label>
        <input id="adb-upload-path" v-model="remotePath" :disabled="taskBusy" spellcheck="false" />
        <AppButton :disabled="taskBusy || !ready || !remotePath.trim()" @click="chooseUpload">{{
          t("adb.upload")
        }}</AppButton>
      </div>
      <p v-if="!client.fileTransfer" class="adb-hint">{{ t("adb.saveUnavailable") }}</p>
    </div>
    <div
      v-show="tab === 'screen'"
      id="adb-panel-screen"
      role="tabpanel"
      aria-labelledby="adb-tab-screen"
      class="adb-panel"
    >
      <div class="adb-toolbar">
        <AppButton variant="primary" :disabled="taskBusy || !ready" @click="workspace.screenshot">{{
          t("adb.screenshot")
        }}</AppButton><span class="adb-hint">{{ t("adb.screenshotHint") }}</span>
      </div>
      <AdbScreenshotPreview
        v-if="preview"
        :source="preview"
        :disabled="busy"
        @save="saveScreenshot"
        @discard="workspace.discardScreenshot"
        @error="appendLog(...commandErrorLog($event))"
      />
    </div>
    <div v-if="running && progress" class="adb-progress" role="status">
      <span>{{ progressLabel }}</span><progress
        :value="percent ?? undefined"
        max="100"
        :aria-label="progressLabel"
      /><span v-if="progressSize" class="adb-progress__size">{{ progressSize }}</span
      ><span v-if="percent !== null">{{ percent }}%</span>
    </div>
  </section>
</template>

<style scoped>
.adb-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-width: 0;
  min-height: 0;
}
.adb-page > :not(.adb-panel) {
  flex-shrink: 0;
}
.adb-connect {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}
.adb-toolbar,
.adb-summary {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.adb-page input {
  min-height: 36px;
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-md);
  padding: 6px 10px;
  background: var(--color-surface);
  color: var(--color-text-primary);
  font-size: 13px;
}
.adb-toolbar input {
  flex: 1;
  min-width: 140px;
}
.adb-command {
  font-family: var(--font-mono);
}
.adb-hint {
  margin: 0;
  color: var(--color-text-muted);
  font-size: 12px;
  line-height: 1.6;
}
.adb-summary {
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-md);
  padding: 10px 12px;
  background: var(--color-surface);
  font-size: 12px;
  color: var(--color-text-secondary);
}
.adb-summary__model {
  font-weight: 600;
  color: var(--color-text-primary);
}
.adb-summary__spacer {
  flex: 1;
}
.adb-tabs {
  display: flex;
  gap: 16px;
  border-bottom: 1px solid var(--color-border);
}
.adb-tabs button {
  border: 0;
  border-bottom: 2px solid transparent;
  background: none;
  padding: 8px 2px;
  color: var(--color-text-secondary);
  font-size: 13px;
}
.adb-tabs button.active {
  border-color: var(--color-primary);
  color: var(--color-primary);
  font-weight: 600;
}
.adb-panel {
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-width: 0;
  flex: 1 1 0;
  min-height: 0;
  overflow: auto;
}
.adb-panel--terminal {
  overflow: hidden;
}
.adb-terminal {
  margin: 0;
  padding: 12px;
  min-height: 160px;
  max-height: 360px;
  overflow: auto;
  white-space: pre;
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-md);
  background: var(--color-surface);
  color: var(--color-text-primary);
  font: 12px/1.7 var(--font-mono, monospace);
}
.adb-result {
  display: flex;
  gap: 16px;
  color: var(--color-text-muted);
  font-size: 12px;
}
.adb-result--error {
  color: var(--color-danger);
}
.adb-file-list {
  overflow: auto;
  max-height: 320px;
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-md);
}
table {
  width: 100%;
  border-collapse: collapse;
  font-size: 12px;
  text-align: left;
}
th {
  position: sticky;
  top: 0;
  background: var(--color-surface);
  color: var(--color-text-secondary);
}
th,
td {
  padding: 8px 12px;
  border-bottom: 1px solid var(--color-border);
}
td:first-child {
  overflow-wrap: anywhere;
}
.adb-directory {
  border: 0;
  background: none;
  padding: 0;
  color: var(--color-primary);
  text-align: left;
}
.adb-empty {
  color: var(--color-text-muted);
}
.adb-preview {
  align-self: center;
  max-width: 100%;
  max-height: 420px;
  object-fit: contain;
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-md);
}
.adb-progress {
  display: flex;
  align-items: center;
  gap: 12px;
  font-size: 12px;
  color: var(--color-text-secondary);
}
.adb-progress progress {
  flex: 1;
  min-width: 100px;
  accent-color: var(--color-primary);
}
.adb-progress__size {
  white-space: nowrap;
  font-variant-numeric: tabular-nums;
}
.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  padding: 0;
  margin: -1px;
  overflow: hidden;
  clip-path: inset(50%);
  white-space: nowrap;
  border: 0;
}
@media (max-width: 640px) {
  .adb-device-label {
    width: 100%;
  }
  .adb-summary__spacer {
    display: none;
  }
}
</style>
