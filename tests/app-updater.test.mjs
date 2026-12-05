import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { createRenderer, h, nextTick } from "vue";

const { configureRuntime } = await import("../packages/client/src/index.ts");
const { createAppI18n } = await import("../packages/ui/src/i18n/index.ts");
const { useAppUpdater } = await import("../packages/ui/src/composables/useAppUpdater.ts");

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

function fixture(t, overrides = {}, appUpdates = true) {
  const events = [];
  const messages = [];
  const platform = {
    async checkUpdate() {
      events.push("check");
      return { version: "1.0.0", body: "  ## Fixes\n\n- USB recovery  " };
    },
    async installUpdate() {
      events.push("install");
    },
    async closeUpdate() {
      events.push("close");
    },
    async relaunch() {
      events.push("relaunch");
    },
    async message(text, options) {
      messages.push({ text, options });
    },
    async ask() {
      throw new Error("Update confirmation must use the shared UI dialog");
    },
    ...overrides,
  };
  configureRuntime({ capabilities: { appUpdates } }, platform);
  const renderer = createRenderer({
    createElement: (tag) => ({ tag, children: [] }),
    createText: (text) => ({ text }),
    createComment: (text) => ({ text }),
    setText(node, text) {
      node.text = text;
    },
    setElementText(node, text) {
      node.text = text;
    },
    parentNode: (node) => node.parent,
    nextSibling: () => null,
    insert(node, parent) {
      node.parent = parent;
      parent.children.push(node);
    },
    remove(node) {
      node.parent.children = node.parent.children.filter((child) => child !== node);
    },
    patchProp() {},
  });
  let updater;
  const app = renderer.createApp({
    setup() {
      updater = useAppUpdater();
      return () => h("div");
    },
  });
  const i18n = createAppI18n({ locale: "en", storage: null, document: null });
  app.use(i18n).mount({ children: [] });
  let mounted = true;
  function unmount() {
    if (mounted) {
      mounted = false;
      app.unmount();
    }
  }
  t.after(unmount);
  return { updater, platform, events, messages, unmount };
}

test("update confirmation exposes release notes, blocks duplicate checks and reports each installation stage", async (t) => {
  const install = deferred();
  let progress;
  const f = fixture(t, {
    async installUpdate(callback) {
      f.events.push("install");
      progress = callback;
      await install.promise;
    },
  });
  const operation = f.updater.checkForUpdates();
  await nextTick();
  assert.deepEqual(f.updater.updatePrompt.value, {
    version: "1.0.0",
    notes: "## Fixes\n\n- USB recovery",
  });
  assert.deepEqual(f.events, ["check"]);
  await f.updater.checkForUpdates();
  assert.deepEqual(f.events, ["check"]);
  f.updater.respondToUpdate(true);
  await nextTick();
  assert.equal(f.updater.updatePrompt.value, null);
  assert.equal(f.updater.updating.value, true);
  progress({ stage: "downloading", downloaded: 0, total: 100 });
  assert.equal(f.updater.progressText.value, "Downloading 0%");
  progress({ stage: "downloading", downloaded: 150, total: 100 });
  assert.equal(f.updater.progressText.value, "Downloading 100%");
  progress({ stage: "downloading", downloaded: 1024, total: 0 });
  assert.equal(f.updater.progressText.value, "Downloaded 1024 bytes");
  progress({ stage: "installing", downloaded: 100, total: 100 });
  assert.equal(f.updater.progressText.value, "Installing…");
  await f.updater.checkForUpdates();
  install.resolve();
  await operation;
  assert.deepEqual(f.events, ["check", "install", "relaunch", "close"]);
  assert.equal(f.updater.checking.value, false);
  assert.equal(f.updater.updating.value, false);
});

test("declining the update releases its resource and a duplicate response cannot install it", async (t) => {
  const f = fixture(t);
  const operation = f.updater.checkForUpdates();
  await nextTick();
  f.updater.respondToUpdate(false);
  f.updater.respondToUpdate(true);
  await operation;
  assert.deepEqual(f.events, ["check", "close"]);
  assert.equal(f.updater.updatePrompt.value, null);
});

test("unsupported hosts skip update checks and silent no-update checks do not open messages", async (t) => {
  const unsupported = fixture(t, {}, false);
  await unsupported.updater.checkForUpdates();
  assert.deepEqual(unsupported.events, []);
  unsupported.unmount();
  const f = fixture(t, {
    async checkUpdate() {
      return null;
    },
  });
  await f.updater.checkForUpdates({ silent: true });
  assert.deepEqual(f.messages, []);
  await f.updater.checkForUpdates();
  assert.equal(f.messages.length, 1);
  assert.equal(f.messages[0].options.kind, "info");
});

test("silent check errors stay quiet but explicit checks report the original error message", async (t) => {
  const f = fixture(t, {
    async checkUpdate() {
      throw new Error("Update service unavailable");
    },
  });
  await f.updater.checkForUpdates({ silent: true });
  assert.deepEqual(f.messages, []);
  await f.updater.checkForUpdates();
  assert.equal(f.messages.length, 1);
  assert.equal(f.messages[0].text, "Update failed: Update service unavailable");
  assert.equal(f.messages[0].options.kind, "error");
});

test("a user-confirmed silent update reports installation errors even when resource cleanup also fails", async (t) => {
  const f = fixture(t, {
    async installUpdate() {
      throw new Error("Signature mismatch");
    },
    async closeUpdate() {
      throw new Error("Close failed");
    },
  });
  const operation = f.updater.checkForUpdates({ silent: true });
  await nextTick();
  f.updater.respondToUpdate(true);
  await operation;
  assert.equal(f.messages.length, 1);
  assert.equal(f.messages[0].text, "Update failed: Signature mismatch");
  assert.equal(f.updater.checking.value, false);
  assert.equal(f.updater.updating.value, false);
});

test("unmounting during an update check releases its late result without prompting or installing", async (t) => {
  const checked = deferred();
  let active = false;
  let released = 0;
  const f = fixture(t, {
    async checkUpdate() {
      const update = await checked.promise;
      active = true;
      return update;
    },
    async closeUpdate() {
      if (active) {
        active = false;
        released += 1;
      }
    },
  });
  const operation = f.updater.checkForUpdates();
  f.unmount();
  checked.resolve({ version: "1.0.0" });
  await operation;
  assert.equal(released, 1);
  assert.equal(f.updater.updatePrompt.value, null);
  assert.deepEqual(f.events, []);
  assert.deepEqual(f.messages, []);
  await f.updater.checkForUpdates();
  assert.equal(released, 1);
});

test("unmounting settles a pending confirmation and ignores later dialog responses", async (t) => {
  const f = fixture(t);
  const operation = f.updater.checkForUpdates();
  await nextTick();
  f.unmount();
  f.updater.respondToUpdate(true);
  await operation;
  assert.equal(f.updater.updatePrompt.value, null);
  assert.equal(f.updater.checking.value, false);
  assert.ok(!f.events.includes("install"));
  assert.ok(f.events.includes("close"));
});

test("unmounted update installs cannot mutate progress, show errors or relaunch", async (t) => {
  const installed = deferred();
  let progress;
  const f = fixture(t, {
    async installUpdate(callback) {
      progress = callback;
      await installed.promise;
    },
  });
  const operation = f.updater.checkForUpdates();
  await nextTick();
  f.updater.respondToUpdate(true);
  await nextTick();
  progress({ stage: "downloading", downloaded: 10, total: 100 });
  f.unmount();
  progress({ stage: "installing", downloaded: 100, total: 100 });
  installed.reject(new Error("Handle closed"));
  await operation;
  assert.equal(f.updater.progressText.value, "Downloading 10%");
  assert.deepEqual(f.messages, []);
  assert.ok(!f.events.includes("relaunch"));
});

test("resource cleanup finishes before another update check can start", async (t) => {
  const closed = deferred();
  const f = fixture(t, {
    async closeUpdate() {
      await closed.promise;
    },
  });
  const operation = f.updater.checkForUpdates();
  await nextTick();
  f.updater.respondToUpdate(false);
  await nextTick();
  assert.equal(f.updater.checking.value, true);
  await f.updater.checkForUpdates();
  assert.deepEqual(f.events, ["check"]);
  closed.resolve();
  await operation;
  assert.equal(f.updater.checking.value, false);
});
