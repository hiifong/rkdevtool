import "../../../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { BrowserResources } from "./resources.ts";
import { createBrowserPlatform } from "./platform.ts";

test("ADB file picking accepts empty files explicitly while firmware picking remains nonempty", async () => {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, "document");
  let selected = new File([], "empty.txt");
  let removed = 0;
  Object.defineProperty(globalThis, "document", {
    configurable: true,
    value: {
      body: { append() {} },
      createElement(name) {
        assert.equal(name, "input");
        const listeners = new Map();
        return {
          get files() {
            return selected ? [selected] : [];
          },
          addEventListener(name, listener) {
            listeners.set(name, listener);
          },
          remove() {
            removed++;
          },
          click() {
            listeners.get(selected ? "change" : "cancel")();
          },
        };
      },
    },
  });
  try {
    const resources = new BrowserResources();
    const platform = createBrowserPlatform(resources);
    const result = await platform.pickFile("ADB upload", { allowEmpty: true });
    assert.equal(result.size, 0);
    assert.equal(result.name, "empty.txt");
    assert.equal(resources.input(result.id), selected);
    await assert.rejects(platform.pickFile("Firmware"), /nonempty/);
    await assert.rejects(platform.open({ title: "Loader" }), /nonempty/);
    selected = new File(["data"], "firmware.img");
    assert.equal((await platform.pickFile("Firmware")).size, 4);
    selected = null;
    assert.equal(await platform.pickFile("ADB upload", { allowEmpty: true }), null);
    assert.equal(removed, 5);
  } finally {
    if (descriptor) Object.defineProperty(globalThis, "document", descriptor);
    else delete globalThis.document;
  }
});
