<script setup lang="ts">
import { computed, defineAsyncComponent, nextTick, ref, watch } from "vue";
import { getClient } from "@rkdevtool/client";
import { provideAppState } from "../../composables/useAppState";
import { useDevicePoll, useToolBusyPoll } from "../../composables/useDevicePoll";
import { useWorkspaceSplit } from "../../composables/useWorkspaceSplit";
import { provideAppDialog } from "../../composables/useAppDialog";
import Sidebar from "./Sidebar.vue";
import LogPanel from "./LogPanel.vue";
import StatusBar from "./StatusBar.vue";
import PageHeader from "./PageHeader.vue";
import WebUsbNotice from "./WebUsbNotice.vue";
import DownloadPage from "../pages/DownloadPage.vue";
import UpgradePage from "../pages/UpgradePage.vue";
import AdvancedPage from "../pages/AdvancedPage.vue";
import AppButton from "../ui/AppButton.vue";
import AppDialog from "../ui/AppDialog.vue";
import { useI18n } from "../../i18n";

defineProps<{ guideHref?: string }>();

const state = provideAppState();
const { currentMessage, close: closeDialog } = provideAppDialog();
const { activePage, connectionRequest, busy } = state;
const AdbPage = defineAsyncComponent(() => import("../pages/AdbPage.vue"));
const DiskPage = defineAsyncComponent(() => import("../pages/DiskPage.vue"));
const adbVisited = ref(false);
const diskVisited = ref(false);
watch(activePage, (page) => {
  if (page === "adb") adbVisited.value = true;
  if (page === "disk") diskVisited.value = true;
});
const canConnect = getClient().capabilities.connect;
const { onDeviceChange, connectDevice } = useDevicePoll(undefined, state);
useToolBusyPoll(state);
const { t } = useI18n();
const workspaceRef = ref<HTMLElement | null>(null);
const {
  split,
  splitStyle,
  resizing,
  refreshBounds,
  startResize,
  moveResize,
  stopResize,
  resizeWithKeyboard,
  resetSplit,
} = useWorkspaceSplit(workspaceRef);
watch(
  [activePage, connectionRequest],
  async () => {
    await nextTick();
    refreshBounds();
  },
  { flush: "post" },
);

const pageTitle = computed(() => {
  switch (activePage.value) {
    case "download":
      return t("page.download");
    case "upgrade":
      return t("page.upgrade");
    case "advanced":
      return t("page.advanced");
    case "adb":
      return t("page.adb");
    case "disk":
      return t("page.disk");
  }
});
</script>

<template>
  <div class="app-shell">
    <div class="app-body">
      <Sidebar :active-page="activePage" :guide-href="guideHref" @navigate="activePage = $event" />

      <div
        ref="workspaceRef"
        class="workspace"
        :class="{ 'workspace--resizing': resizing }"
        :style="splitStyle"
      >
        <div class="main-area">
          <PageHeader :title="pageTitle" data-workspace-fixed />
          <WebUsbNotice
            v-if="canConnect && activePage !== 'adb' && activePage !== 'disk'"
            data-workspace-fixed
          />
          <div
            class="page-content"
            :class="{
              'page-content--download': activePage === 'download',
              'page-content--adb': activePage === 'adb',
            }"
          >
            <div
              v-if="
                canConnect && connectionRequest && activePage !== 'adb' && activePage !== 'disk'
              "
              class="connection-notice"
              role="status"
              data-workspace-fixed
            >
              <span>{{ t("platform.loaderConnectionRequired") }}</span>
              <AppButton variant="primary" :disabled="busy" @click="connectDevice">
                {{ t("platform.connectLoader") }}
              </AppButton>
            </div>
            <DownloadPage v-if="activePage === 'download'" class="page-content__download" />
            <UpgradePage v-else-if="activePage === 'upgrade'" />
            <AdvancedPage v-else-if="activePage === 'advanced'" />
            <DiskPage v-if="diskVisited && getClient().disk" v-show="activePage === 'disk'" />
            <AdbPage
              v-if="adbVisited && getClient().adb"
              v-show="activePage === 'adb'"
              class="page-content__adb"
              @layout-change="refreshBounds"
            />
          </div>
        </div>
        <div
          class="workspace__splitter"
          role="separator"
          tabindex="0"
          aria-orientation="horizontal"
          aria-controls="output-log"
          :aria-label="t('log.resize')"
          :aria-valuemin="split.minLogHeight"
          :aria-valuemax="split.maxLogHeight"
          :aria-valuenow="split.logHeight"
          :aria-valuetext="t('log.resizeValue', { height: String(split.logHeight) })"
          :title="t('log.resizeHint')"
          @pointerdown="startResize"
          @pointermove="moveResize"
          @pointerup="(event) => stopResize(event)"
          @pointercancel="(event) => stopResize(event)"
          @lostpointercapture="(event) => stopResize(event)"
          @keydown="resizeWithKeyboard"
          @dblclick="resetSplit"
        />
        <LogPanel id="output-log" />
      </div>
    </div>
    <StatusBar @device-change="onDeviceChange" @connect="connectDevice" />
    <AppDialog :message="currentMessage" @close="closeDialog" />
  </div>
</template>

<style scoped>
.app-shell {
  display: flex;
  flex-direction: column;
  width: 100%;
  height: 100%;
  background: var(--color-bg);
}

.app-body {
  display: flex;
  flex: 1;
  min-width: 0;
  min-height: 0;
}

.workspace {
  flex: 1;
  display: grid;
  grid-template-rows: minmax(0, 2fr) 6px minmax(96px, 1fr);
  min-width: 0;
  min-height: 0;
}

.workspace__splitter {
  position: relative;
  z-index: 2;
  cursor: row-resize;
  touch-action: none;
  user-select: none;
  background: var(--color-bg);
}

.workspace__splitter::after {
  content: "";
  position: absolute;
  top: 2px;
  left: calc(50% - 24px);
  width: 48px;
  height: 2px;
  border-radius: 2px;
  background: var(--color-border-strong);
}

.workspace__splitter:hover,
.workspace__splitter:focus-visible,
.workspace--resizing .workspace__splitter {
  outline: none;
  background: var(--color-primary-light);
}

.workspace__splitter:hover::after,
.workspace__splitter:focus-visible::after,
.workspace--resizing .workspace__splitter::after {
  background: var(--color-primary);
}

.workspace--resizing,
.workspace--resizing * {
  cursor: row-resize !important;
  user-select: none !important;
}

.main-area {
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  overflow: hidden;
}

.page-content {
  flex: 1;
  min-width: 0;
  min-height: 0;
  padding: 8px 24px 16px;
  display: flex;
  flex-direction: column;
  gap: 16px;
  overflow: auto;
}

.page-content > * {
  flex-shrink: 0;
}

.page-content--download {
  padding: 0;
  gap: 0;
  overflow: hidden;
}

.page-content--download > .page-content__download {
  flex: 1 1 0;
}

.page-content--download > .connection-notice {
  width: auto;
  margin: 8px 24px 0;
}

.page-content--adb {
  padding-bottom: 0;
  gap: 0;
  overflow: hidden;
}

.page-content--adb > .page-content__adb {
  flex: 1 1 0;
  min-height: 0;
}

.connection-notice {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 12px;
  width: 100%;
  padding: 16px;
  border: 1px solid var(--color-primary);
  border-radius: var(--border-radius-lg);
  background: var(--color-primary-light);
  color: var(--color-text-primary);
  font-size: 13px;
}

.connection-notice > span {
  flex: 1 1 240px;
}
</style>
