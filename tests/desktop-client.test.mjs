import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { createDesktopClient } from "../apps/desktop/src/client.ts";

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
