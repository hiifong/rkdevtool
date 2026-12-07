import "../scripts/register-typescript.mjs";
import { test, beforeEach } from "node:test";
import assert from "node:assert/strict";

const stored = new Map();
globalThis.localStorage = {
  getItem: (key) => stored.get(key) ?? null,
  setItem: (key, value) => stored.set(key, value),
};
const { createAppState } = await import("../packages/ui/src/composables/useAppState.ts");
const { createToolCommand, commandErrorLog } =
  await import("../packages/ui/src/composables/useToolCommand.ts");
const board = (id) => ({ location_id: id, label: `Board ${id}`, mode: "Loader" });
const snapshot = (revision, selected, devices, busy = false) => ({
  revision,
  selected_device_id: selected,
  devices,
  busy,
});

beforeEach(() => stored.clear());

test("older snapshots cannot overwrite selection or busy state", () => {
  const state = createAppState();
  assert.equal(state.setDevices(snapshot(4, "b", [board("a"), board("b")], true)), true);
  assert.equal(state.setDevices(snapshot(3, "a", [board("a")])), false);
  assert.equal(state.selectedDeviceId.value, "b");
  assert.equal(state.busy.value, true);
});

test("a missing selected target remains selected when another board appears", () => {
  const state = createAppState();
  state.setDevices(snapshot(1, "a", [board("a")]));
  state.setDevices(snapshot(2, "a", [board("b")]));
  assert.equal(state.selectedDeviceId.value, "a");
  assert.equal(state.deviceSelector.value, "Board a");
  assert.equal(state.deviceState.value, "disconnected");
});

test("connection requests follow device revisions and clear for a connected or native snapshot", () => {
  const state = createAppState();
  const request = { device_id: "a", mode: "Loader", reason: "loader_download" };
  state.setDevices({ ...snapshot(2, "a", []), connection_request: request });
  assert.deepEqual(state.connectionRequest.value, request);
  assert.equal(
    state.busy.value,
    false,
    "waiting for user permission must allow the Connect button",
  );
  assert.equal(state.setDevices(snapshot(1, "a", [])), false);
  assert.deepEqual(
    state.connectionRequest.value,
    request,
    "an older scan cannot hide the pending action",
  );
  state.setDevices(snapshot(3, "a", [board("a")]));
  assert.equal(state.connectionRequest.value, undefined);
  assert.equal(state.setDevices({ ...snapshot(2, "a", []), connection_request: request }), false);
  assert.equal(
    state.connectionRequest.value,
    undefined,
    "a stale scan cannot restore an already completed prompt",
  );
});

test("backend refresh cannot release an in-flight local request", async () => {
  const state = createAppState();
  const command = createToolCommand(state);
  let finish;
  const first = command.run(
    () =>
      new Promise((resolve) => {
        finish = resolve;
      }),
  );
  state.setDevices(snapshot(1, "a", [board("a")], false));
  assert.equal(state.busy.value, true);
  let executed = false;
  await assert.rejects(
    command.run(async () => {
      executed = true;
    }),
    /already running/,
  );
  assert.equal(executed, false);
  finish("completed");
  assert.equal(await first, "completed");
  assert.equal(state.busy.value, false);
});

test("a failed command releases local state and cannot appear as a success", async () => {
  const state = createAppState();
  const command = createToolCommand(state);
  await assert.rejects(
    command.run(async () => {
      throw new Error("disconnected");
    }, "Write"),
    /Write: disconnected/,
  );
  assert.equal(state.busy.value, false);
});

test("a connection-required command preserves its cause and stays informational without reporting success", async () => {
  const state = createAppState();
  const command = createToolCommand(state);
  const cause = new Error("The new USB identity requires permission");
  const waiting = Object.assign(new Error("Select the same board to confirm Loader readiness"), {
    code: "reconnect_required",
    cause,
  });
  let succeeded = false;
  await assert.rejects(
    command
      .run(async () => {
        throw waiting;
      }, "Download Boot")
      .then(() => {
        succeeded = true;
      }),
    (error) => {
      assert.equal(error.code, "reconnect_required");
      assert.equal(error.cause, waiting);
      assert.equal(error.cause.cause, cause);
      assert.deepEqual(commandErrorLog(error), [
        "Download Boot: Select the same board to confirm Loader readiness",
        "info",
      ]);
      return true;
    },
  );
  assert.equal(succeeded, false, "a paused command cannot append its normal success message");
  assert.equal(state.busy.value, false);
});

test("ordinary command failures keep their code and error presentation", async () => {
  const command = createToolCommand(createAppState());
  await assert.rejects(
    command.run(async () => {
      throw { code: "transport", message: "USB write stalled" };
    }, "Write"),
    (error) => {
      assert.equal(error.code, "transport");
      assert.deepEqual(commandErrorLog(error), ["Error: Write: USB write stalled", "error"]);
      return true;
    },
  );
});

test("download, advanced and upgrade paths persist across state instances", () => {
  const first = createAppState();
  first.advancedForm.bootPath.value = "/images/Loader.bin";
  first.upgradeForm.firmwarePath.value = "/images/update.img";
  first.downloadForm.rows.value[0].path = "/images/boot.img";
  const second = createAppState();
  assert.equal(second.advancedForm.bootPath.value, "/images/Loader.bin");
  assert.equal(second.upgradeForm.firmwarePath.value, "/images/update.img");
  assert.equal(second.downloadForm.rows.value[0].path, "/images/boot.img");
});

test("firmware progress retains separate stages, partitions and operations", () => {
  const state = createAppState();
  state.appendLog("Downloading Loader (100%)", "default", true, "op1:download-loader");
  state.appendLog("Writing IDBlock (100%)", "default", true, "op1:write-idblock");
  state.appendLog("Writing rootfs (10%)", "default", true, "op1:write:rootfs");
  state.appendLog("Writing boot (20%)", "default", true, "op1:write:boot");
  state.appendLog("Writing rootfs (100%)", "default", true, "op1:write:rootfs");
  state.appendLog("Writing rootfs (5%)", "default", true, "op2:write:rootfs");
  assert.deepEqual(
    state.logs.value.map((entry) => entry.text),
    [
      "Downloading Loader (100%)",
      "Writing IDBlock (100%)",
      "Writing rootfs (100%)",
      "Writing boot (20%)",
      "Writing rootfs (5%)",
    ],
  );
  assert.equal(state.logs.value[2].progressId, "op1:write:rootfs");
  assert.equal(state.logs.value[4].progressId, "op2:write:rootfs");
});

test("Loader text progress retains each transfer and updates USB readiness on its own line", () => {
  const state = createAppState();
  state.appendLog("Downloading DDR: 0 B / 4.00 KiB (0%)", "default", true, "op1:DDR");
  const ddrId = state.logs.value[0].id;
  state.appendLog("DDR downloaded: 4.00 KiB / 4.00 KiB (100%)", "default", true, "op1:DDR");
  state.appendLog("Downloading UsbPlug: 0 B / 8.00 KiB (0%)", "default", true, "op1:UsbPlug");
  assert.equal(state.logs.value[0].id, ddrId);
  state.appendLog("UsbPlug downloaded: 8.00 KiB / 8.00 KiB (100%)", "default", true, "op1:UsbPlug");
  state.appendLog("Waiting for USB connection", "default", true, "op1:ready");
  assert.deepEqual(
    state.logs.value.map((log) => log.text),
    [
      "DDR downloaded: 4.00 KiB / 4.00 KiB (100%)",
      "UsbPlug downloaded: 8.00 KiB / 8.00 KiB (100%)",
      "Waiting for USB connection",
    ],
  );
  const readyId = state.logs.value[2].id;
  state.appendLog("RAM Loader is ready (100%)", "default", true, "op1:ready");
  assert.equal(state.logs.value.length, 3);
  assert.equal(state.logs.value[2].id, readyId);
  assert.equal(state.logs.value[2].text, "RAM Loader is ready (100%)");
});

test("interleaved write and verify progress updates its own row around ordinary logs", () => {
  const state = createAppState();
  state.appendLog("Writing rootfs (10%)", "default", true, "op1:write:rootfs");
  state.appendLog("Verifying rootfs (10%)", "default", true, "op1:verify:rootfs");
  state.appendLog("Readback is slower on this storage", "info");
  const ids = state.logs.value.map((entry) => entry.id);
  state.appendLog("Writing rootfs (80%)", "default", true, "op1:write:rootfs");
  state.appendLog("Verifying rootfs (70%)", "default", true, "op1:verify:rootfs");
  assert.deepEqual(
    state.logs.value.map((entry) => entry.id),
    ids,
    "progress replaces its row without moving or recreating it",
  );
  assert.deepEqual(
    state.logs.value.map((entry) => entry.text),
    ["Writing rootfs (80%)", "Verifying rootfs (70%)", "Readback is slower on this storage"],
  );
  assert.equal(state.logs.value[2].kind, "line");
});

test("summaries and legacy progress cannot replace keyed progress lines", () => {
  const state = createAppState();
  state.appendLog("Writing rootfs (100%)", "default", true, "op1:write:rootfs");
  state.appendLog("Firmware upgrade succeeded", "success");
  state.appendLog("Verifying rootfs (100%)", "default", true, "op1:verify:rootfs");
  state.appendLog("Erase progress (10%)", "default", true);
  state.appendLog("Erase progress (50%)", "default", true);
  assert.deepEqual(
    state.logs.value.map((entry) => entry.text),
    [
      "Writing rootfs (100%)",
      "Firmware upgrade succeeded",
      "Verifying rootfs (100%)",
      "Erase progress (50%)",
    ],
  );
  assert.equal(state.logs.value[1].level, "success");
  assert.equal(state.logs.value[1].progressId, undefined);
  assert.equal(state.logs.value[3].progressId, undefined);
});

test("clearing logs resets keyed progress lookup without reviving old rows", () => {
  const state = createAppState();
  state.appendLog("Old log", "info");
  state.appendLog("Old Loader progress (100%)", "default", true, "op1:loader");
  state.appendLog("Old image progress (100%)", "default", true, "op1:image");
  const oldIds = new Set(state.logs.value.map((entry) => entry.id));
  state.clearLogs();
  assert.deepEqual(state.logs.value, []);
  state.appendLog("New image progress (10%)", "default", true, "op1:image");
  state.appendLog("New ordinary log", "info");
  state.appendLog("New image progress (100%)", "default", true, "op1:image");
  assert.deepEqual(
    state.logs.value.map((entry) => entry.text),
    ["New image progress (100%)", "New ordinary log"],
  );
  assert.ok(state.logs.value.every((entry) => !oldIds.has(entry.id)));
});
