<script setup lang="ts">
import type { AdbDevice } from "@rkdevtool/client";

withDefaults(
  defineProps<{
    id: string;
    devices: readonly AdbDevice[];
    label: string;
    placeholder: string;
    disabled?: boolean;
  }>(),
  { disabled: false },
);
const selected = defineModel<string>({ required: true });
const emit = defineEmits<{ change: [] }>();
</script>

<template>
  <div class="adb-device-select" :class="{ 'adb-device-select--disabled': disabled }">
    <label class="sr-only" :for="id">{{ label }}</label>
    <select :id="id" v-model="selected" :disabled="disabled" @change="emit('change')">
      <option value="">{{ placeholder }}</option>
      <option v-for="device in devices" :key="device.id" :value="device.id">
        {{ device.label
        }}{{ device.serial && !device.label.includes(device.serial) ? ` · ${device.serial}` : "" }}
      </option>
    </select>
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="1.8"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
    >
      <path d="m6 9 6 6 6-6" />
    </svg>
  </div>
</template>

<style scoped>
.adb-device-select {
  position: relative;
  flex: 0 1 280px;
  min-width: 160px;
  max-width: 280px;
}
.adb-device-select select {
  display: block;
  width: 100%;
  height: 36px;
  appearance: none;
  -webkit-appearance: none;
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-md);
  padding-block: 0;
  padding-inline: 12px 36px;
  background: var(--color-surface);
  color: var(--color-text-primary);
  font-size: 12px;
  text-overflow: ellipsis;
  cursor: pointer;
}
.adb-device-select select:focus-visible {
  outline: 2px solid var(--color-primary);
  outline-offset: 2px;
}
.adb-device-select svg {
  position: absolute;
  inset-inline-end: 12px;
  top: 50%;
  width: 16px;
  height: 16px;
  transform: translateY(-50%);
  color: var(--color-text-secondary);
  pointer-events: none;
}
.adb-device-select--disabled {
  opacity: 0.6;
}
.adb-device-select select:disabled {
  cursor: default;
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
</style>
