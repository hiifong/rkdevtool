<script setup lang="ts">
import { ref } from "vue";
import { getClient, getPlatform } from "@rkdevtool/client";
import AppButton from "../ui/AppButton.vue";
import PathField from "../ui/PathField.vue";
import { useAppState } from "../../composables/useAppState";
import { useAppDialog } from "../../composables/useAppDialog";
import { useToolCommand, toolApi, commandErrorLog } from "../../composables/useToolCommand";
import { pickFile } from "../../composables/useFilePicker";
import {
  buildExportImageFileName,
  buildExtractOutputDir,
  buildSerialLogPath,
} from "../../composables/useExtractPath";
import { ADVANCED_ACTIONS } from "../../constants/advancedActions";
import { useI18n } from "../../i18n";
import { logText } from "../../i18n/logText";

const { appendLog, busy, advancedForm } = useAppState();
const { bootPath, firmwarePath } = advancedForm;
const { run } = useToolCommand();
const { t } = useI18n();
const { open, save } = getPlatform();
const { message } = useAppDialog();
const capabilities = getClient().capabilities;
const legacyActions = new Set([
  "clear-serial",
  "detect-secure-mode",
  "export-serial-log",
  "switch-usb3",
]);

function supportedAction(command: string) {
  if (legacyActions.has(command)) return capabilities.legacyTools;
  if (command === "export-image") return capabilities.exportImage;
  return true;
}

const startSector = ref("");
const sectorCount = ref("");

const storageItems = [
  "FLASH",
  "EMMC",
  "SD",
  "SD1",
  "SPINOR",
  "SPINAND",
  "RAM",
  "USB",
  "SATA",
  "PCIE",
];
const selectedStorage = ref(0);

async function browseFile(target: "boot" | "firmware") {
  const title = target === "boot" ? t("advanced.pickBoot") : t("advanced.pickFirmware");
  const path = await pickFile(title);
  if (!path) return;
  if (target === "boot") bootPath.value = path;
  else firmwarePath.value = path;
}

function actionParams(command: string) {
  if (command === "switch-storage") {
    return { start_sector: String(selectedStorage.value + 1) };
  }
  if (command === "erase-sector") {
    return {
      start_sector: startSector.value || "0",
      sector_count: sectorCount.value || "1",
    };
  }
  return undefined;
}

async function exportSerialLog(labelKey: string) {
  const parentDir = await open({
    directory: true,
    multiple: false,
    title: t("advanced.pickSerialLogDir"),
  });

  if (!parentDir || Array.isArray(parentDir)) return;

  const outputPath = await buildSerialLogPath(parentDir);

  try {
    await run(
      () => toolApi.runAction("export-serial-log", { output_path: outputPath }),
      logText(labelKey),
    );
  } catch (err) {
    appendLog(...commandErrorLog(err));
  }
}

async function exportImage(labelKey: string) {
  const outputPath = await save({
    title: t("advanced.pickExportImage"),
    defaultPath: buildExportImageFileName(),
    filters: [{ name: "Image", extensions: ["img", "bin"] }],
  });
  if (!outputPath) return;

  try {
    await run(
      () =>
        toolApi.runAction("export-image", {
          start_sector: startSector.value || "0",
          sector_count: sectorCount.value.trim() || undefined,
          output_path: outputPath,
        }),
      logText(labelKey),
    );
    appendLog(t("advanced.exportImageSuccess", { path: outputPath }), "success");
  } catch (err) {
    appendLog(...commandErrorLog(err));
  }
}

async function getCurrentStorageAction(labelKey: string) {
  try {
    const result = await run(() => toolApi.getCurrentStorage(), logText(labelKey));
    if (!result) return;

    const index = storageItems.findIndex((name) => name === result.name);
    if (index >= 0) {
      selectedStorage.value = index;
    } else {
      const byNo = result.no - 1;
      if (byNo >= 0 && byNo < storageItems.length) {
        selectedStorage.value = byNo;
      }
    }

    await message(t("advanced.currentStorageMessage"), {
      title: t("advanced.currentStorageTitle"),
      highlight: result.name,
    });
  } catch (err) {
    appendLog(...commandErrorLog(err));
  }
}

async function runAction(command: string, labelKey: string) {
  if (!supportedAction(command)) {
    appendLog(t("platform.unsupported"), "error");
    return;
  }
  if (command === "export-image") {
    await exportImage(labelKey);
    return;
  }

  if (command === "export-serial-log") {
    await exportSerialLog(labelKey);
    return;
  }

  if (command === "get-current-storage") {
    await getCurrentStorageAction(labelKey);
    return;
  }

  try {
    await run(() => toolApi.runAction(command, actionParams(command)), logText(labelKey));
  } catch (err) {
    appendLog(...commandErrorLog(err));
  }
}

async function downloadBoot() {
  if (!bootPath.value.trim()) {
    appendLog(logText("advanced.selectBootFirst"), "error");
    return;
  }

  try {
    await run(() => toolApi.downloadBoot(bootPath.value), logText("task.downloadBoot"));
    appendLog(logText("advanced.downloadBootSuccess"), "success");
  } catch (err) {
    appendLog(...commandErrorLog(err));
  }
}

async function extractFirmware() {
  if (!firmwarePath.value.trim()) {
    appendLog(logText("advanced.selectFirmwareFirst"), "error");
    return;
  }

  const parentDir = await open({
    directory: true,
    multiple: false,
    title: t("advanced.pickExtractDir"),
  });

  if (!parentDir || Array.isArray(parentDir)) return;

  const outputDir = await buildExtractOutputDir(parentDir, firmwarePath.value);

  try {
    const extractLog = await run(
      () => toolApi.extractFirmware(firmwarePath.value, outputDir),
      logText("task.extractFirmware"),
    );
    if (extractLog) {
      for (const line of extractLog.split("\n")) {
        if (line.trim()) appendLog(line, "info");
      }
    }
    appendLog(logText("advanced.extractSuccess", { path: outputDir }), "success");
  } catch (err) {
    appendLog(...commandErrorLog(err));
  }
}
</script>

<template>
  <div class="advanced-page">
    <div class="file-section">
      <div class="file-row">
        <span class="file-row__label">{{ t("advanced.boot") }}</span>
        <PathField
          v-model="bootPath"
          browse-variant="inline"
          :placeholder="t('advanced.bootPlaceholder')"
          @browse="browseFile('boot')"
        />
        <AppButton variant="primary" :disabled="busy" @click="downloadBoot">{{
          t("advanced.download")
        }}</AppButton>
      </div>
      <div class="file-row">
        <span class="file-row__label">{{ t("advanced.firmware") }}</span>
        <PathField
          v-model="firmwarePath"
          browse-variant="inline"
          :placeholder="t('advanced.firmwarePlaceholder')"
          @browse="browseFile('firmware')"
        />
        <AppButton :disabled="busy || !capabilities.directoryExtraction" @click="extractFirmware">{{
          t("advanced.extract")
        }}</AppButton>
      </div>
    </div>

    <div class="grid-area">
      <div class="action-grid">
        <button
          v-for="action in ADVANCED_ACTIONS"
          :key="action.command"
          type="button"
          class="action-btn"
          :class="{ 'action-btn--destructive': action.destructive }"
          :disabled="busy || !supportedAction(action.command)"
          @click="runAction(action.command, action.labelKey)"
        >
          {{ t(action.labelKey) }}
        </button>
      </div>

      <label class="storage-field">
        <span>{{ t("advanced.storageType") }}</span>
        <select v-model.number="selectedStorage" class="storage-field__select" :disabled="busy">
          <option v-for="(item, index) in storageItems" :key="item" :value="index">
            {{ index + 1 }}. {{ item }}
          </option>
        </select>
      </label>
    </div>

    <div class="sector-card">
      <div class="sector-row">
        <span class="sector-row__label">{{ t("advanced.startSector") }}</span>
        <input v-model="startSector" class="sector-row__input" type="text" />
      </div>
      <div class="sector-row">
        <span class="sector-row__label">{{ t("advanced.sectorCount") }}</span>
        <input v-model="sectorCount" class="sector-row__input" type="text" />
      </div>
    </div>
  </div>
</template>

<style scoped>
.advanced-page {
  display: flex;
  flex-direction: column;
  gap: 16px;
  width: 100%;
  min-width: 0;
}

.file-section {
  display: grid;
  grid-template-columns: max-content minmax(0, 1fr) auto;
  column-gap: 12px;
  row-gap: 12px;
  align-items: center;
  padding: 20px;
  border-radius: var(--border-radius-lg);
  border: 1px solid var(--color-border);
  background: var(--color-surface);
}

.file-row {
  display: contents;
}

.file-row__label {
  flex-shrink: 0;
  font-size: 13px;
  color: var(--color-text-secondary);
  white-space: nowrap;
}

.file-row :deep(.path-field) {
  min-width: 0;
}

.grid-area {
  display: flex;
  flex-wrap: wrap;
  gap: 20px;
  padding: 20px;
  border-radius: var(--border-radius-lg);
  border: 1px solid var(--color-border);
  background: var(--color-surface);
}

.action-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(100px, 1fr));
  gap: 12px;
  align-content: start;
  align-self: center;
  flex: 1 1 440px;
  min-width: 0;
}

.action-btn {
  width: 100%;
  height: 40px;
  padding: 0 8px;
  border-radius: var(--border-radius-md);
  border: 1px solid var(--color-border);
  background: var(--color-surface);
  font-size: 12px;
  color: var(--color-text-primary);
  transition:
    background 0.15s,
    border-color 0.15s;
}

.action-btn:hover:not(:disabled) {
  background: var(--color-surface-hover);
  border-color: var(--color-border-strong);
}

.action-btn:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.action-btn--destructive {
  color: var(--color-danger);
}

.storage-field {
  flex: 0 1 160px;
  display: flex;
  flex-direction: column;
  gap: 8px;
  font-size: 12px;
  font-weight: 600;
  color: var(--color-text-secondary);
}

.storage-field__select {
  width: 100%;
  height: 36px;
  padding: 0 10px;
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-md);
  background: var(--color-surface);
  font-size: 13px;
  color: var(--color-text-primary);
}

.storage-field__select:disabled {
  opacity: 0.5;
}

.sector-card {
  display: flex;
  flex-wrap: wrap;
  gap: 24px;
  padding: 20px;
  border-radius: var(--border-radius-lg);
  border: 1px solid var(--color-border);
  background: var(--color-surface);
  align-items: center;
}

.sector-row {
  display: flex;
  align-items: center;
  gap: 12px;
}

.sector-row__label {
  font-size: 13px;
  color: var(--color-text-secondary);
  white-space: nowrap;
}

.sector-row__input {
  width: 120px;
  height: 36px;
  padding: 0 12px;
  border-radius: var(--border-radius-md);
  border: 1px solid var(--color-border);
  background: var(--color-surface-hover);
  font-size: 13px;
}
</style>
