// Import this module through the local Vite server and call
// runReleaseNotesBrowserChecks(). Uses real browser DOM, not a DOM substitute.
import { createApp, h, nextTick } from "vue";
import { configureRuntime } from "@rkdevtool/client";
import { createAppI18n } from "../packages/ui/src/i18n/index.ts";
import { createAppTheme } from "../packages/ui/src/composables/useTheme.ts";
import { renderReleaseNotes } from "../packages/ui/src/utils/releaseNotes.ts";
import UpdateDialog from "../packages/ui/src/components/ui/UpdateDialog.vue";
import Sidebar from "../packages/ui/src/components/layout/Sidebar.vue";
import "../packages/ui/src/styles/global.css";

function check(value, message) {
  if (!value) throw new Error(message);
}
const tick = async () => {
  await nextTick();
  await new Promise((resolve) => requestAnimationFrame(resolve));
};
async function until(predicate) {
  for (let index = 0; index < 100; index++) {
    if (predicate()) return;
    await tick();
  }
  throw new Error("The browser check did not settle");
}
function mount(component, props) {
  const host = document.createElement("div");
  document.body.append(host);
  const i18n = createAppI18n({ locale: "en", storage: null, document: null });
  const app = createApp(component, props)
    .use(i18n)
    .use(createAppTheme({ storage: null, document: null, media: null }));
  app.mount(host);
  return {
    host,
    close() {
      app.unmount();
      host.remove();
      i18n.dispose();
    },
  };
}

export async function runReleaseNotesBrowserChecks() {
  const results = [];
  const malicious = `# Notes

**Safe text** and [project](https://example.com/releases?q=a&b=2).

[unsafe](javascript:alert(1)) [data](data:text/html,test) [relative](/settings)

<script>window.__releaseNotesInjected = true</script>
<img src=x onerror="window.__releaseNotesInjected = true">
<svg onload="window.__releaseNotesInjected = true"></svg>

![remote](https://example.com/image.png)

- [x] Complete
- [ ] Pending

\`<img src=x onerror=alert(1)>\`
`;
  const content = document.createElement("div");
  content.innerHTML = renderReleaseNotes(malicious);
  check(
    !content.querySelector("script,img,svg,iframe,object,embed,style"),
    "Untrusted HTML or media survived sanitization",
  );
  check(
    [...content.querySelectorAll("*")].every((element) =>
      [...element.attributes].every((attribute) => !attribute.name.startsWith("on")),
    ),
    "An event handler survived sanitization",
  );
  const links = [...content.querySelectorAll("a")];
  check(
    links[0].href === "https://example.com/releases?q=a&b=2",
    "A valid Markdown destination was damaged",
  );
  check(
    links[0].target === "_blank" &&
      links[0].rel.includes("noopener") &&
      links[0].rel.includes("noreferrer"),
    "External links can retain the opener",
  );
  check(
    links.slice(1).every((link) => !link.hasAttribute("href")),
    "An unsafe or relative destination survived",
  );
  check(
    [...content.querySelectorAll("input")].every(
      (input) => input.disabled && input.type === "checkbox",
    ),
    "Task lists became editable controls",
  );
  check(
    content.querySelector("code").textContent.includes("<img"),
    "Code stopped rendering as literal text",
  );
  results.push("Markdown formatting, sanitization and external URL policy");

  const opened = [];
  configureRuntime(
    { capabilities: { appUpdates: false } },
    { openUrl: async (url) => opened.push(url) },
  );
  const trigger = document.createElement("button");
  trigger.textContent = "Return focus";
  document.body.append(trigger);
  trigger.focus();
  let cancelled = false;
  const longNotes = `${malicious}\n${Array.from({ length: 100 }, (_, index) => `## Change ${index}\n\nA long release note with **details**.\n`).join("\n")}`;
  let dialogApp;
  try {
    dialogApp = mount({
      render: () =>
        h(UpdateDialog, {
          version: "0.17.0",
          notes: longNotes,
          returnFocus: trigger,
          onCancel() {
            cancelled = true;
            dialogApp.close();
          },
        }),
    });
    await tick();
    const dialog = document.querySelector("dialog.update-dialog");
    const notes = dialog.querySelector(".update-dialog__notes");
    const footer = dialog.querySelector("footer");
    check(dialog.open, "The update dialog is not modal");
    check(
      document.activeElement.hasAttribute("data-update-cancel"),
      "The safe action did not receive initial focus",
    );
    const bounds = dialog.getBoundingClientRect();
    check(
      bounds.top >= 0 && bounds.bottom <= innerHeight && bounds.height <= innerHeight - 40,
      "Long release notes exceed the viewport",
    );
    check(
      notes.scrollHeight > notes.clientHeight,
      "Long release notes do not scroll independently",
    );
    const footerTop = footer.getBoundingClientRect().top;
    notes.scrollTop = notes.scrollHeight;
    check(
      footer.getBoundingClientRect().top === footerTop,
      "The action buttons scroll away with release notes",
    );
    const link = notes.querySelector("a[href]");
    link.click();
    await tick();
    check(
      opened.length === 1 && opened[0].startsWith("https://example.com/"),
      "Links bypass the host platform adapter",
    );
    const rightClick = new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 2 });
    link.dispatchEvent(rightClick);
    check(
      !rightClick.defaultPrevented && opened.length === 1,
      "Right-clicking opens or cancels a link",
    );
    dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
    await tick();
    check(
      cancelled && !document.querySelector("dialog.update-dialog"),
      "Escape cancellation left an open dialog",
    );
    check(document.activeElement === trigger, "Dismissal did not restore the previous focus");
    results.push("Bounded scrolling, fixed actions, platform links and modal focus");
  } finally {
    if (!cancelled) dialogApp?.close();
    trigger.remove();
  }

  let releaseClose;
  const closing = new Promise((resolve) => {
    releaseClose = resolve;
  });
  configureRuntime(
    { capabilities: { appUpdates: true } },
    {
      version: async () => "0.16.0",
      checkUpdate: async () => ({ version: "0.17.0", body: "## Fixes\n\nUpdates" }),
      closeUpdate: () => closing,
      openUrl: async () => {},
      message: async () => {},
    },
  );
  const sidebar = mount(Sidebar, { activePage: "download" });
  try {
    await until(() => document.querySelector("dialog.update-dialog"));
    const button = sidebar.host.querySelector(".sidebar__update");
    document.querySelector("[data-update-cancel]").click();
    await tick();
    check(button.disabled, "An update check became available before cleanup finished");
    releaseClose();
    await until(() => !button.disabled);
    check(
      document.activeElement === button,
      "Focus was not restored after deferred updater cleanup",
    );
    results.push("Sidebar restores focus after asynchronous updater cleanup");
  } finally {
    releaseClose();
    sidebar.close();
  }
  return results;
}
