<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, ref } from "vue";
import { Terminal, type ITheme } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import type { AdbClient, AdbTerminalSession } from "@rkdevtool/client";
import { useAppState } from "../../composables/useAppState";
import { commandErrorLog } from "../../composables/useToolCommand";
import { useI18n } from "../../i18n";
import AppButton from "../ui/AppButton.vue";

const props = defineProps<{ client: AdbClient; deviceId: string | null }>();
const emit = defineEmits<{ runningChange: [running: boolean] }>();
const { busy, appendLog, adbDevice } = useAppState();
const { t } = useI18n();
const viewport = ref<HTMLElement | null>(null);
const container = ref<HTMLElement | null>(null);
const active = ref(false);
const opening = ref(false);
const stopping = ref(false);
let terminal: Terminal | undefined;
let fit: FitAddon | undefined;
let session: AdbTerminalSession | undefined;
let observer: ResizeObserver | undefined;
let themeObserver: MutationObserver | undefined;
let disposed = false;
let fitFrame: number | undefined;
let resizeQueue = Promise.resolve();

function syncSize(cols: number, rows: number): Promise<void> {
  const current = session;
  if (!current) return Promise.resolve();
  const pending = resizeQueue
    .catch(() => {})
    .then(async () => {
      if (session === current) await current.resize(cols, rows);
    });
  resizeQueue = pending;
  return pending;
}

function fitTerminal() {
  if (!viewport.value || !container.value || disposed) return;
  const bounds = viewport.value.getBoundingClientRect();
  const width = Math.floor(bounds.width);
  const height = Math.floor(bounds.height);
  if (width <= 0 || height <= 0) return;
  // FitAddon measures its parent as an undecorated content box. Whole CSS
  // pixels keep a fractional flex height from allocating a clipped last row.
  container.value.style.width = `${width}px`;
  container.value.style.height = `${height}px`;
  fit?.fit();
}
function scheduleFit() {
  if (fitFrame !== undefined || disposed) return;
  fitFrame = requestAnimationFrame(() => {
    fitFrame = undefined;
    fitTerminal();
  });
}
function terminalTheme(): ITheme {
  const style = getComputedStyle(container.value!);
  const color = (property: string, fallback: string) =>
    style.getPropertyValue(property).trim() || fallback;
  const background = color("--color-surface", "#ffffff");
  const selection = color("--color-primary-light", "#dbeafe");
  return {
    background,
    foreground: color("--color-text-primary", "#1f2937"),
    cursor: color("--color-primary", "#2563eb"),
    cursorAccent: background,
    selectionBackground: selection,
    selectionInactiveBackground: selection,
    scrollbarSliderBackground: color("--color-border-strong", "#cbd5e1"),
    scrollbarSliderHoverBackground: color("--color-text-muted", "#94a3b8"),
    scrollbarSliderActiveBackground: color("--color-primary", "#2563eb"),
  };
}
function updateTheme() {
  if (terminal && container.value) terminal.options.theme = terminalTheme();
}
function terminalError(error: unknown) {
  if (!disposed) terminal?.writeln(`\r\n${String(error)}`);
  appendLog(...commandErrorLog(error));
}
onMounted(() => {
  terminal = new Terminal({
    cursorBlink: true,
    convertEol: false,
    scrollback: 2000,
    fontSize: 13,
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace",
    allowProposedApi: false,
    disableStdin: true,
    theme: terminalTheme(),
  });
  fit = new FitAddon();
  terminal.loadAddon(fit);
  terminal.open(container.value!);
  terminal.textarea?.setAttribute("aria-label", t("adb.interactiveTerminal"));
  updateTheme();
  fitTerminal();
  observer = new ResizeObserver(scheduleFit);
  observer.observe(viewport.value!);
  window.addEventListener("resize", scheduleFit);
  themeObserver = new MutationObserver(updateTheme);
  themeObserver.observe(document.documentElement, {
    attributes: true,
    attributeFilter: ["data-theme", "style", "class"],
  });
  terminal.onResize(({ cols, rows }) => {
    if (session && active.value) void syncSize(cols, rows).catch(terminalError);
  });
});

async function open() {
  if (!props.deviceId || busy.value || !terminal || opening.value || active.value) return;
  const target = props.deviceId;
  try {
    await (async () => {
      opening.value = true;
      emit("runningChange", true);
      terminal!.reset();
      await nextTick();
      fitTerminal();
      let input: ReturnType<Terminal["onData"]> | undefined;
      let pendingInput = 0;
      let writes = Promise.resolve();
      try {
        session = await props.client.openTerminal(
          target,
          { cols: terminal!.cols, rows: terminal!.rows },
          (data) => {
            if (!disposed) terminal?.write(data);
          },
        );
        if (disposed) {
          await session.close();
          return;
        }
        active.value = true;
        opening.value = false;
        // The container may have changed while USB authorization/PTY setup awaited.
        await syncSize(terminal!.cols, terminal!.rows);
        terminal!.options.disableStdin = false;
        input = terminal!.onData((data) => {
          if (!session) return;
          if (pendingInput + data.length > 64 * 1024) {
            terminalError(new Error(t("adb.inputLimit")));
            return;
          }
          pendingInput += data.length;
          const current = session;
          writes = writes
            .then(() => current.write(data))
            .catch(async (error) => {
              terminalError(error);
              await current.close().catch(() => {});
            })
            .finally(() => {
              pendingInput -= data.length;
            });
        });
        terminal!.focus();
        await session.closed;
      } finally {
        // Setup can fail after obtaining a live session (for example on resize).
        // Release its worker before clearing the handle or the application busy state.
        if (session) await session.close().catch(() => {});
        input?.dispose();
        session = undefined;
        active.value = false;
        opening.value = false;
        stopping.value = false;
        emit("runningChange", false);
        if (!disposed && terminal) {
          terminal.options.disableStdin = true;
          terminal.writeln(`\r\n${t("adb.terminalClosed")}`);
        }
      }
    })();
  } catch (error) {
    if (
      error &&
      typeof error === "object" &&
      "code" in error &&
      ["adb_disconnected", "adb_not_connected", "adb_device_not_found"].includes(String(error.code))
    )
      adbDevice.value = null;
    terminalError(error);
  } finally {
    opening.value = false;
    emit("runningChange", false);
  }
}
async function close() {
  if (stopping.value) return;
  stopping.value = true;
  try {
    if (session) await session.close();
    else {
      await props.client.cancelTerminal();
    }
  } catch (error) {
    terminalError(error);
  } finally {
    stopping.value = false;
  }
}
onBeforeUnmount(() => {
  disposed = true;
  if (fitFrame !== undefined) cancelAnimationFrame(fitFrame);
  observer?.disconnect();
  window.removeEventListener("resize", scheduleFit);
  themeObserver?.disconnect();
  void (
    session ? session.close() : opening.value ? props.client.cancelTerminal() : Promise.resolve()
  ).catch(() => {});
  terminal?.dispose();
});
</script>

<template>
  <div class="adb-terminal-workspace">
    <div class="adb-terminal-toolbar" data-workspace-fixed>
      <AppButton
        v-if="!active && !opening"
        variant="primary"
        :disabled="busy || !deviceId"
        @click="open"
        >{{ t("adb.openTerminal") }}</AppButton
      >
      <AppButton v-else variant="destructive" :disabled="stopping" @click="close">{{
        t(stopping ? "adb.cancelling" : "adb.closeTerminal")
      }}</AppButton>
      <span>{{ t("adb.terminalHint") }}</span>
    </div>
    <div class="adb-terminal-frame">
      <div ref="viewport" class="adb-terminal-viewport">
        <div ref="container" class="adb-xterm" />
      </div>
    </div>
  </div>
</template>

<style scoped>
.adb-terminal-workspace {
  min-width: 0;
  min-height: 0;
  flex: 1 1 0;
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.adb-terminal-toolbar {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 12px;
  flex-shrink: 0;
}
.adb-terminal-toolbar span {
  color: var(--color-text-muted);
  font-size: 12px;
}
.adb-terminal-frame {
  flex: 1 1 0;
  display: flex;
  min-width: 0;
  min-height: 0;
  padding: 10px;
  overflow: hidden;
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-md);
  background: var(--color-surface);
}
.adb-terminal-viewport {
  flex: 1 1 0;
  min-width: 0;
  min-height: 0;
  overflow: hidden;
}
.adb-xterm {
  min-width: 0;
  min-height: 0;
  padding: 0;
  border: 0;
  overflow: hidden;
}
.adb-xterm :deep(.xterm) {
  height: 100%;
}
/* xterm's legacy viewport extends below its whole terminal rows and defaults
   to black. Keep that exposed remainder consistent with the themed renderer. */
.adb-xterm :deep(.xterm-viewport),
.adb-xterm :deep(.composition-view) {
  background-color: var(--color-surface);
}
.adb-xterm :deep(.composition-view) {
  color: var(--color-text-primary);
}
</style>
