import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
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

test("tool metadata contains the application version without probing vendor binaries or USB", async () => {
  const client = createDesktopClient({
    async invoke(command) {
      assert.equal(command, "get_tool_info");
      return { version: "RKDevTool test · Rust / RockUSB" };
    },
    async listen() {
      throw new Error("Version metadata must not subscribe to USB events");
    },
  });
  assert.deepEqual(await client.getToolInfo(), { version: "RKDevTool test · Rust / RockUSB" });
  assert.equal("legacyTools" in client.capabilities, false);
});

const migratedActions = [
  ["clear-serial", {}, { operation: "clear_serial" }],
  ["detect-secure-mode", {}, { operation: "query", query: "secure_mode" }],
  [
    "export-serial-log",
    { output_path: "/tmp/serial.log" },
    { operation: "export_serial_log", path: "/tmp/serial.log" },
  ],
  ["switch-usb3", {}, { operation: "switch_usb3" }],
];

test("all migrated advanced actions bind the observed target through the native task service", async () => {
  for (const [action, params, request] of migratedActions) {
    const f = fixture();
    await f.client.listDevices();
    await f.client.runAction(action, params);
    assert.deepEqual(
      f.calls.filter((call) => call.command === "native_run"),
      [
        {
          command: "native_run",
          args: { request: { ...request, device_id: "a" } },
        },
      ],
    );
    assert.equal(
      f.calls.some((call) => call.command === "run_legacy"),
      false,
    );
  }
});

test("migrated advanced actions refuse an unseen changed device selection", async () => {
  for (const [action, params] of migratedActions) {
    const f = fixture();
    await f.client.listDevices();
    f.change({ revision: 2, selected_device_id: "b", devices: [], busy: false });
    await assert.rejects(f.client.runAction(action, params), { code: "target_changed" });
    assert.equal(
      f.calls.some((call) => call.command === "native_run"),
      false,
    );
  }
});

test("serial log export rejects missing output paths before accessing USB", async () => {
  for (const output_path of [undefined, "", "   "]) {
    const f = fixture();
    await assert.rejects(
      f.client.runAction("export-serial-log", { output_path }),
      /Output path is required/,
    );
    assert.deepEqual(f.calls, []);
  }
});
