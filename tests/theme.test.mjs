import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { Script } from "node:vm";
import { createRenderer, h, nextTick } from "vue";
const { createAppTheme, useTheme } = await import("../packages/ui/src/composables/useTheme.ts");

function storage(initial) {
  const values = new Map(initial == null ? [] : [["rkdevtool-theme", initial]]);
  return {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, value),
  };
}

function mediaQuery(initial = false) {
  const listeners = new Set();
  return {
    matches: initial,
    addEventListener(type, listener) {
      assert.equal(type, "change");
      listeners.add(listener);
    },
    removeEventListener(type, listener) {
      assert.equal(type, "change");
      listeners.delete(listener);
    },
    change(matches) {
      this.matches = matches;
      for (const listener of listeners) listener({ matches });
    },
    get listenerCount() {
      return listeners.size;
    },
  };
}

function theme(options = {}) {
  return createAppTheme({ storage: null, document: null, media: null, ...options });
}

test("all HTML bootstraps resolve the same initial theme as the app controller", async () => {
  const entries = [
    "../apps/web/index.html",
    "../apps/web/guide/index.html",
    "../apps/desktop/index.html",
  ];
  const sources = await Promise.all(
    entries.map(async (entry) => [entry, await readFile(new URL(entry, import.meta.url), "utf8")]),
  );
  const scenarios = ["light", "dark", "system", "unsupported", null].flatMap((saved) =>
    [false, true].map((matches) => ({ saved, matches, blocked: false })),
  );
  scenarios.push(
    { saved: null, matches: false, blocked: true },
    { saved: null, matches: true, blocked: true },
  );
  for (const [entry, source] of sources) {
    const match = source.match(/<script id="theme-init">([\s\S]*?)<\/script>/);
    assert.ok(match, `${entry} must set the theme before the app loads`);
    const bootstrap = new Script(match[1], { filename: `${entry}:theme-init` });
    for (const { saved, matches, blocked } of scenarios) {
      const savedStorage = blocked
        ? {
            getItem() {
              throw new Error("Storage is blocked");
            },
            setItem() {
              throw new Error("Storage is blocked");
            },
          }
        : storage(saved);
      const bootstrapDocument = { documentElement: { dataset: {} } };
      bootstrap.runInNewContext({
        document: bootstrapDocument,
        localStorage: savedStorage,
        matchMedia(query) {
          assert.equal(query, "(prefers-color-scheme: dark)");
          return { matches };
        },
      });
      const appDocument = { documentElement: { dataset: {} } };
      const app = theme({
        document: appDocument,
        storage: savedStorage,
        media: mediaQuery(matches),
      });
      assert.equal(
        bootstrapDocument.documentElement.dataset.theme,
        appDocument.documentElement.dataset.theme,
        `${entry}: saved=${saved}, systemDark=${matches}, blockedStorage=${blocked}`,
      );
      app.dispose();
    }
  }
});

test("saved theme preferences survive a new app instance", async () => {
  const saved = storage("dark");
  const first = theme({ storage: saved, media: mediaQuery(false) });
  assert.equal(first.preference.value, "dark");
  assert.equal(first.resolvedTheme.value, "dark");
  first.setPreference("light");
  await nextTick();
  assert.equal(saved.getItem("rkdevtool-theme"), "light");
  first.dispose();
  const second = theme({ storage: saved, media: mediaQuery(true) });
  assert.equal(second.preference.value, "light");
  assert.equal(second.resolvedTheme.value, "light");
  second.dispose();
});

test("missing or invalid saved themes follow the system with a light fallback", () => {
  for (const savedPreference of [null, "", "unsupported", "DARK", "system"]) {
    for (const [media, expected] of [
      [null, "light"],
      [mediaQuery(false), "light"],
      [mediaQuery(true), "dark"],
    ]) {
      const app = theme({ storage: storage(savedPreference), media });
      assert.equal(app.preference.value, "system");
      assert.equal(app.resolvedTheme.value, expected);
      app.dispose();
    }
  }
});

test("an explicit preference takes priority over a saved preference", () => {
  for (const [preference, matches, expected] of [
    ["light", true, "light"],
    ["dark", false, "dark"],
    ["system", false, "light"],
  ]) {
    const document = { documentElement: { dataset: {} } };
    const app = theme({
      preference,
      storage: storage(preference === "dark" ? "light" : "dark"),
      media: mediaQuery(matches),
      document,
    });
    assert.equal(app.preference.value, preference);
    assert.equal(app.resolvedTheme.value, expected);
    assert.equal(document.documentElement.dataset.theme, expected);
    app.dispose();
  }
});

test("system changes update the document while explicit themes remain selected", async () => {
  const media = mediaQuery(false);
  const document = { documentElement: { dataset: {} } };
  const saved = storage();
  const app = theme({ media, document, storage: saved });
  assert.equal(document.documentElement.dataset.theme, "light");
  media.change(true);
  await nextTick();
  assert.equal(app.preference.value, "system");
  assert.equal(app.resolvedTheme.value, "dark");
  assert.equal(document.documentElement.dataset.theme, "dark");

  app.setPreference("light");
  media.change(false);
  media.change(true);
  await nextTick();
  assert.equal(app.resolvedTheme.value, "light");
  assert.equal(document.documentElement.dataset.theme, "light");
  assert.equal(saved.getItem("rkdevtool-theme"), "light");

  app.setPreference("dark");
  media.change(false);
  await nextTick();
  assert.equal(app.resolvedTheme.value, "dark");
  assert.equal(document.documentElement.dataset.theme, "dark");

  app.setPreference("system");
  await nextTick();
  assert.equal(app.resolvedTheme.value, "light");
  assert.equal(document.documentElement.dataset.theme, "light");
  assert.equal(saved.getItem("rkdevtool-theme"), "system");
  app.dispose();
});

test("blocked storage does not prevent theme selection or system updates", async () => {
  const unavailable = {
    getItem() {
      throw new Error("Storage is blocked");
    },
    setItem() {
      throw new Error("Storage is blocked");
    },
  };
  const media = mediaQuery(true);
  const document = { documentElement: { dataset: {} } };
  const app = theme({ storage: unavailable, media, document });
  assert.equal(app.preference.value, "system");
  assert.equal(app.resolvedTheme.value, "dark");
  app.setPreference("light");
  await nextTick();
  assert.equal(app.resolvedTheme.value, "light");
  assert.equal(document.documentElement.dataset.theme, "light");
  app.setPreference("system");
  media.change(false);
  await nextTick();
  assert.equal(app.preference.value, "system");
  assert.equal(app.resolvedTheme.value, "light");
  app.dispose();
});

test("themes work without browser APIs and separate instances remain independent", async () => {
  const first = theme();
  const second = theme({ preference: "dark" });
  assert.equal(first.preference.value, "system");
  assert.equal(first.resolvedTheme.value, "light");
  assert.equal(second.resolvedTheme.value, "dark");
  first.setPreference("light");
  await nextTick();
  assert.equal(second.preference.value, "dark");
  assert.equal(second.resolvedTheme.value, "dark");
  first.dispose();
  second.dispose();
});

test("disposing a theme stops media listeners, document updates, and persistence", async () => {
  const saved = storage();
  const media = mediaQuery(false);
  const document = { documentElement: { dataset: {} } };
  const app = theme({ storage: saved, media, document });
  app.setPreference("dark");
  await nextTick();
  assert.equal(saved.getItem("rkdevtool-theme"), "dark");
  assert.equal(document.documentElement.dataset.theme, "dark");
  app.dispose();
  assert.equal(media.listenerCount, 0);
  app.setPreference("light");
  media.change(true);
  await nextTick();
  assert.equal(saved.getItem("rkdevtool-theme"), "dark");
  assert.equal(document.documentElement.dataset.theme, "dark");
});

test("the Vue plugin provides reactive theme state and cleans up on unmount", async () => {
  const renderer = createRenderer({
    createElement: (tag) => ({ tag, children: [] }),
    createText: (text) => ({ text }),
    createComment: (text) => ({ text }),
    setText: (node, text) => {
      node.text = text;
    },
    setElementText: (node, text) => {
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
  const saved = storage();
  const media = mediaQuery(false);
  const document = { documentElement: { dataset: {} } };
  const plugin = theme({ storage: saved, media, document });
  let injected;
  const app = renderer.createApp({
    setup() {
      injected = useTheme();
      return () => h("p", `${injected.preference.value}:${injected.resolvedTheme.value}`);
    },
  });
  const root = { children: [] };
  app.use(plugin).mount(root);
  assert.equal(root.children[0].text, "system:light");
  injected.setPreference("dark");
  await nextTick();
  assert.equal(plugin.preference.value, "dark");
  assert.equal(root.children[0].text, "dark:dark");
  injected.setPreference("system");
  media.change(true);
  await nextTick();
  assert.equal(root.children[0].text, "system:dark");
  assert.ok(media.listenerCount > 0);
  app.unmount();
  assert.equal(media.listenerCount, 0);
  plugin.setPreference("light");
  media.change(false);
  await nextTick();
  assert.equal(saved.getItem("rkdevtool-theme"), "system");
  assert.equal(document.documentElement.dataset.theme, "dark");
});
