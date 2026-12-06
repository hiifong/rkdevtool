import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { effect, stop } from "vue";
const { createDesktopClient } = await import("../apps/desktop/src/client.ts");

function fixture() {
  let current = { revision: 1, selected_device_id: "a", devices: [], busy: false };
  const calls = [];
  const handlers = new Map();
  const client = createDesktopClient({
    async invoke(command, args) {
      calls.push({ command, args });
      if (command === "get_device_snapshot") return current;
      if (command === "native_run") return { loader_downloaded: true };
      throw { code: "io", message: "Firmware file is missing" };
    },
    async listen(event, handler) {
      handlers.set(event, handler);
      return () => handlers.delete(event);
    },
  });
  return {
    client,
    calls,
    change: (value) => {
      current = value;
    },
    emit: (value) => handlers.get("devices-updated")?.({ payload: value }),
  };
}

test("an unseen backend selection cannot redirect a desktop write", async () => {
  const f = fixture();
  await f.client.listDevices();
  f.change({ revision: 2, selected_device_id: "b", devices: [], busy: false });
  await assert.rejects(f.client.downloadBoot("Loader.bin"), { code: "target_changed" });
  assert.equal(f.calls.filter((call) => call.command === "native_run").length, 0);
});

test("stale selection events cannot replace a newer observed desktop target", async () => {
  const f = fixture();
  const stop = await f.client.onDevices(() => {});
  const newer = { revision: 5, selected_device_id: "b", devices: [], busy: false };
  f.change(newer);
  f.emit(newer);
  f.emit({ revision: 4, selected_device_id: "a", devices: [], busy: false });
  await f.client.downloadBoot("Loader.bin");
  assert.equal(f.calls.find((call) => call.command === "native_run").args.request.device_id, "b");
  stop();
});

test("native error objects become readable errors with their original code", async () => {
  const f = fixture();
  await assert.rejects(f.client.parseFirmware("missing.img"), {
    message: "Firmware file is missing",
    code: "io",
  });
});

function toolFixture(initial) {
  let info = initial;
  let error;
  const client = createDesktopClient({
    async invoke(command) {
      assert.equal(command, "get_tool_info");
      if (error) throw error;
      return info;
    },
    async listen() {
      throw new Error("Tool discovery must not subscribe to USB events");
    },
  });
  return {
    client,
    change(next) {
      info = next;
    },
    fail(next) {
      error = next;
    },
  };
}

const nativeToolInfo = {
  version: "RKDevTool test",
  platform_dir: "linux_arm64",
  tool_path: "/resources/bin/linux_arm64/upgrade_tool",
};

test("compatibility commands remain disabled until the native tool is confirmed available", async () => {
  const f = toolFixture({ ...nativeToolInfo, legacy_available: true });
  assert.equal(f.client.capabilities.legacyTools, false);
  const info = await f.client.getToolInfo();
  assert.equal(info.legacy_available, true);
  assert.equal(f.client.capabilities.legacyTools, true);
});

test("missing tools or an omitted availability field disable compatibility commands", async () => {
  const f = toolFixture({ ...nativeToolInfo, legacy_available: true });
  await f.client.getToolInfo();
  for (const info of [{ ...nativeToolInfo, legacy_available: false }, nativeToolInfo]) {
    f.change(info);
    await f.client.getToolInfo();
    assert.equal(f.client.capabilities.legacyTools, false);
  }
});

test("failed tool discovery never leaves compatibility commands enabled", async () => {
  for (const wasAvailable of [false, true]) {
    const f = toolFixture({ ...nativeToolInfo, legacy_available: true });
    if (wasAvailable) await f.client.getToolInfo();
    f.fail({ code: "io", message: "Tool metadata is unavailable" });
    await assert.rejects(f.client.getToolInfo(), {
      code: "io",
      message: "Tool metadata is unavailable",
    });
    assert.equal(f.client.capabilities.legacyTools, false);
  }
});

test("views holding the capability object react when tool availability changes", async () => {
  const f = toolFixture({ ...nativeToolInfo, legacy_available: true });
  const capabilities = f.client.capabilities;
  const enabled = [];
  const render = effect(() => enabled.push(capabilities.legacyTools));
  try {
    await f.client.getToolInfo();
    f.change({ ...nativeToolInfo, legacy_available: false });
    await f.client.getToolInfo();
    assert.equal(f.client.capabilities, capabilities);
    assert.deepEqual(enabled, [false, true, false]);
  } finally {
    stop(render);
  }
});
