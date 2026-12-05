import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { createRenderer, h, nextTick } from "vue";
const { createAppI18n, useI18n } = await import("../packages/ui/src/i18n/index.ts");
const { logText } = await import("../packages/ui/src/i18n/logText.ts");

function storage(initial) {
  const values = new Map(initial ? [["rkdevtool-locale", initial]] : []);
  return {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, value),
  };
}

function i18n(options = {}) {
  return createAppI18n({ storage: null, document: null, languages: [], ...options });
}

test("saved locale wins over the browser language and survives a new app instance", () => {
  const saved = storage("en");
  const first = i18n({ storage: saved, languages: ["zh-CN"] });
  assert.equal(first.global.locale.value, "en");
  first.global.locale.value = "zh-CN";
  first.dispose();
  const second = i18n({ storage: saved, languages: ["en-US"] });
  assert.equal(second.global.locale.value, "zh-CN");
  second.dispose();
});

test("invalid saved locales fall back to a supported browser language or English", () => {
  for (const [languages, expected] of [
    [["fr-FR", "zh-TW"], "zh-CN"],
    [["en_GB", "zh-CN"], "en"],
    [["fr-FR"], "en"],
    [[], "en"],
  ]) {
    const app = i18n({ storage: storage("unsupported"), languages });
    assert.equal(app.global.locale.value, expected);
    app.dispose();
  }
});

test("blocked storage does not prevent locale selection or translation", () => {
  const unavailable = {
    getItem() {
      throw new Error("Storage is blocked");
    },
    setItem() {
      throw new Error("Storage is blocked");
    },
  };
  const app = i18n({ storage: unavailable, languages: ["zh-Hans"] });
  assert.equal(app.global.t("nav.download"), "下载镜像");
  app.global.locale.value = "en";
  assert.equal(app.global.t("nav.download"), "Download Image");
  app.dispose();
});

test("locale changes update the document and preserve interpolation values as text", () => {
  const saved = storage();
  const document = { documentElement: { lang: "" } };
  const app = i18n({ locale: "en", storage: saved, document });
  assert.equal(document.documentElement.lang, "en");
  assert.equal(
    app.global.t("download.partitionsLoaded", { count: 8 }),
    "Loaded 8 device partitions into the download form",
  );
  const error = "<device>@usb /images/{update}.img & storage";
  assert.equal(app.global.t("update.failed", { error }), `Update failed: ${error}`);
  app.global.locale.value = "zh-CN";
  assert.equal(saved.getItem("rkdevtool-locale"), "zh-CN");
  assert.equal(document.documentElement.lang, "zh-CN");
  assert.equal(app.global.t("nav.download"), "下载镜像");
  app.dispose();
});

test("vue-i18n resolves fallback messages and keeps unknown keys inspectable", () => {
  const app = i18n({ locale: "en" });
  app.global.mergeLocaleMessage("zh-CN", { fallbackOnly: "后备翻译" });
  assert.equal(app.global.t("fallbackOnly"), "后备翻译");
  assert.equal(app.global.t("unknown.message"), "unknown.message");
  app.dispose();
});

test("separate apps have independent composers while device logs stay English", () => {
  const first = i18n({ locale: "zh-CN" });
  const second = i18n({ locale: "en" });
  assert.equal(first.global.t("nav.download"), "下载镜像");
  assert.equal(second.global.t("nav.download"), "Download Image");
  assert.equal(logText("upgrade.upgradeSuccess"), "Firmware upgrade succeeded");
  assert.equal(
    logText("advanced.extractSuccess", { path: "/images/update" }),
    "Firmware extracted: /images/update",
  );
  first.global.locale.value = "en";
  assert.equal(second.global.locale.value, "en");
  first.dispose();
  second.dispose();
});

test("the Vue plugin provides a reactive composer and cleans up locale persistence", async () => {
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
  const plugin = i18n({ locale: "en", storage: saved });
  let composer;
  const app = renderer.createApp({
    setup() {
      composer = useI18n();
      return () => h("p", composer.t("nav.download"));
    },
  });
  const root = { children: [] };
  app.use(plugin).mount(root);
  assert.equal(root.children[0].text, "Download Image");
  composer.setLocale("zh-CN");
  await nextTick();
  assert.equal(root.children[0].text, "下载镜像");
  app.unmount();
  plugin.global.locale.value = "en";
  assert.equal(
    saved.getItem("rkdevtool-locale"),
    "zh-CN",
    "an unmounted app must stop persisting locale changes",
  );
});
