// Import through the local Vite server and run runLoaderProgressBrowserChecks().
import { createApp, h, nextTick } from "vue";
import LogPanel from "../packages/ui/src/components/layout/LogPanel.vue";
import { provideAppState } from "../packages/ui/src/composables/useAppState.ts";
import { createAppI18n } from "../packages/ui/src/i18n/index.ts";

function check(value, message) {
  if (!value) throw new Error(message);
}

export async function runLoaderProgressBrowserChecks() {
  const host = document.createElement("div");
  document.body.append(host);
  let state;
  const i18n = createAppI18n({ locale: "en", storage: null, document: null });
  const app = createApp({
    setup() {
      state = provideAppState();
      return () => h(LogPanel);
    },
  }).use(i18n);
  app.mount(host);
  const lines = () =>
    [...host.querySelectorAll(".log-line")].map((line) => line.textContent.trim());
  try {
    state.appendLog("Downloading DDR: 0 B / 24.00 KiB (0%)", "default", true, "op1:DDR");
    state.appendLog("DDR downloaded: 24.00 KiB / 24.00 KiB (100%)", "default", true, "op1:DDR");
    state.appendLog("Downloading UsbPlug: 0 B / 52.00 KiB (0%)", "default", true, "op1:UsbPlug");
    await nextTick();
    check(lines().length === 2, "DDR and UsbPlug need separate text lines");
    check(lines()[0].includes("24.00 KiB / 24.00 KiB (100%)"), "DDR must retain its byte progress");
    check(
      lines()[1].includes("UsbPlug: 0 B / 52.00 KiB (0%)"),
      "UsbPlug must show its own progress",
    );
    state.appendLog(
      "UsbPlug downloaded: 52.00 KiB / 52.00 KiB (100%)",
      "default",
      true,
      "op1:UsbPlug",
    );
    state.appendLog("Waiting for USB connection", "default", true, "op1:ready");
    await nextTick();
    check(
      lines().length === 3 && !lines()[2].includes("%"),
      "USB waiting must not claim completion",
    );
    state.appendLog("RAM Loader is ready (100%)", "default", true, "op1:ready");
    state.appendLog(
      "Calculating source SHA-256: 58.00 MiB / 119.37 MiB (48%)",
      "default",
      true,
      "op1:hash",
    );
    await nextTick();
    check(lines().length === 4, "Each phase must retain its own text progress");
    check(lines()[2] === "RAM Loader is ready (100%)", "Readiness must update its waiting line");
    check(
      lines()[3].includes("58.00 MiB / 119.37 MiB (48%)"),
      "Existing hash text progress must remain intact",
    );
    check(
      !host.querySelector("progress, [role=progressbar]"),
      "Logs must not contain graphical progress bars",
    );
    return [
      "Loader phases retain byte counts and percentages",
      "USB waiting updates to ready on its own line",
      "Text progress renders without graphical bars",
    ];
  } finally {
    app.unmount();
    i18n.dispose();
    host.remove();
  }
}
