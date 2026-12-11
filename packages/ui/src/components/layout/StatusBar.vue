<script setup lang="ts">
import { computed } from "vue";
import { getClient } from "@rkdevtool/client";
import AppButton from "../ui/AppButton.vue";
import ThemeSwitcher from "./ThemeSwitcher.vue";
import { useAppState } from "../../composables/useAppState";
import { useI18n } from "../../i18n";

const emit = defineEmits<{
  deviceChange: [locationId: string];
  connect: [];
}>();

const { deviceState, devices, selectedDeviceId, deviceSelector, busy, activePage, adbDevice } =
  useAppState();
const isAdb = computed(() => activePage.value === "adb");
const isDisk = computed(() => activePage.value === "disk");
const selectedMissing = computed(
  () =>
    selectedDeviceId.value !== null &&
    !devices.value.some((d) => d.location_id === selectedDeviceId.value),
);
const canConnect = getClient().capabilities.connect;
const needsReselection = computed(() => canConnect && selectedMissing.value && !busy.value);
const { t } = useI18n();

const statusLabel = computed(() => {
  if (isDisk.value) return t("disk.hostStatus");
  if (isAdb.value) return t(adbDevice.value ? "adb.connected" : "adb.disconnected");
  if (needsReselection.value) return t("platform.reselectDevice");
  switch (deviceState.value) {
    case "connected":
      return t("status.maskrom");
    case "loader":
      return t("status.loader");
    default:
      return t("status.disconnected");
  }
});

const dotColor = computed(() => {
  if (isAdb.value) return adbDevice.value ? "var(--color-success)" : "var(--color-danger)";
  switch (deviceState.value) {
    case "connected":
      return "var(--color-success)";
    case "loader":
      return "var(--color-primary)";
    default:
      return "var(--color-danger)";
  }
});

function onSelect(event: Event) {
  const select = event.target as HTMLSelectElement;
  const value = select.value;
  select.value = selectedDeviceId.value ?? "";
  if (value && !busy.value) emit("deviceChange", value);
}
</script>

<template>
  <footer class="status-bar">
    <div class="status-bar__left">
      <svg
        v-if="isDisk"
        class="status-bar__disk-icon"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="1.8"
        stroke-linecap="round"
        aria-hidden="true"
      >
        <rect x="4" y="3" width="16" height="18" rx="3" />
        <path d="M4 15h16M8 18h.01M12 6v6m-2-2 2 2 2-2" />
      </svg>
      <span v-else class="status-bar__dot" :style="{ background: dotColor }" />
      <span class="status-bar__text" :title="statusLabel">{{ statusLabel }}</span>
      <span v-if="busy" class="status-bar__busy">{{ t("status.busy") }}</span>
    </div>
    <ThemeSwitcher class="status-bar__theme" />
    <AppButton
      v-if="canConnect && !isAdb && !isDisk"
      class="status-bar__connect"
      size="sm"
      :disabled="busy"
      @click="emit('connect')"
    >
      {{ t(needsReselection ? "platform.reconnect" : "platform.connect") }}
    </AppButton>
    <select
      v-if="!isAdb && !isDisk"
      class="status-bar__select"
      :value="selectedDeviceId ?? ''"
      :disabled="busy || devices.length === 0"
      @change="onSelect"
    >
      <option v-if="selectedMissing" :value="selectedDeviceId ?? ''" disabled>
        {{ deviceSelector || selectedDeviceId }} ·
        {{ t(needsReselection ? "platform.reselectDevice" : "platform.reconnecting") }}
      </option>
      <option v-else-if="selectedDeviceId === null" value="">{{ t("status.noDevice") }}</option>
      <option v-for="device in devices" :key="device.location_id" :value="device.location_id">
        {{ device.label }}
      </option>
    </select>
    <div id="adb-device-controls" v-show="isAdb" class="status-bar__adb-controls" />
  </footer>
</template>

<style scoped>
.status-bar {
  height: var(--status-bar-height);
  background: var(--color-surface);
  border-top: 1px solid var(--color-border);
  display: flex;
  align-items: center;
  gap: 16px;
  padding: 0 16px 0 0;
  flex-shrink: 0;
}

.status-bar__left {
  display: flex;
  flex: 0 0 var(--sidebar-width);
  min-width: 0;
  height: 100%;
  align-items: center;
  gap: 10px;
  padding: 0 16px;
  border-inline-end: 1px solid var(--color-border);
}

.status-bar__dot {
  width: 10px;
  height: 10px;
  border-radius: 50%;
  flex-shrink: 0;
}

.status-bar__disk-icon {
  width: 18px;
  height: 18px;
  color: var(--color-primary);
  flex-shrink: 0;
}

.status-bar__text {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 14px;
  font-weight: 600;
  color: var(--color-text-primary);
}

.status-bar__busy {
  flex-shrink: 0;
  white-space: nowrap;
  font-size: 12px;
  color: var(--color-primary);
}

.status-bar__theme {
  margin-inline-end: auto;
}

.status-bar__select {
  flex: 0 1 280px;
  min-width: 160px;
  max-width: 280px;
  height: 36px;
  padding: 0 10px;
  border-radius: var(--border-radius-md);
  border: 1px solid var(--color-border);
  background: var(--color-surface);
  color: var(--color-text-primary);
  font-size: 12px;
}

.status-bar__select:disabled {
  opacity: 0.6;
}

.status-bar__connect {
  flex-shrink: 0;
}

.status-bar__adb-controls {
  display: flex;
  align-items: center;
  min-width: 0;
}
</style>
