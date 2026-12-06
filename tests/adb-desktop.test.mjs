import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { createDesktopAdbClient } from "../apps/desktop/src/adb.ts";

const board = {
  id: "usb-1-2-3",
  serial: "same",
  label: "Board A",
  state: "available",
  transport: "usb",
};
function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
function fixture(selectedBoard = board) {
  const calls = [];
  const handlers = new Map();
  const listeners = new Set();
  let execute = async (request) =>
    request.operation === "list_devices"
      ? [selectedBoard, { ...board, id: "usb-2-2-3", label: "Board B" }]
      : { properties: {}, home: "/root" };
  let waitListener;
  const client = createDesktopAdbClient({
    async invoke(command, args) {
      calls.push({ command, args });
      if (command === "adb_cancel" || command === "adb_terminal_input") return;
      if (command === "adb_save_screenshot") return;
      assert.ok(handlers.has("adb-event"), "events must subscribe before the worker starts");
      return execute(args.request, args.operationId);
    },
    async listen(name, handler) {
      if (waitListener) await waitListener.promise;
      listeners.add(handler);
      handlers.set(name, (event) => {
        for (const listener of listeners) listener(event);
      });
      return () => {
        listeners.delete(handler);
        if (!listeners.size) handlers.delete(name);
      };
    },
  });
  return {
    client,
    calls,
    handlers,
    execute(fn) {
      execute = fn;
    },
    blockListener(wait) {
      waitListener = wait;
    },
  };
}

test("desktop ADB keeps duplicate serial devices separate and never guesses a target", async () => {
  const f = fixture();
  await f.client.listDevices();
  await assert.rejects(f.client.connect(), { code: "adb_not_connected" });
  await f.client.connect(board.id);
  await assert.rejects(
    f.client.run({ operation: "shell", device_id: "usb-2-2-3", command: "id" }, () => {}),
    { code: "adb_target_mismatch" },
  );
  assert.equal(
    f.calls.some(({ args }) => args?.request?.operation === "shell"),
    false,
  );
});

test("desktop ADB filters operation events and releases listeners on structured failures", async () => {
  const f = fixture();
  await f.client.listDevices();
  await f.client.connect(board.id);
  const seen = [];
  f.execute(async (_request, id) => {
    const emit = f.handlers.get("adb-event");
    emit({ payload: { operation_id: "other", event: { kind: "stdout", text: "wrong" } } });
    emit({ payload: { operation_id: id, event: { kind: "stdout", text: "partial" } } });
    throw { code: "adb_disconnected", message: "Unplugged" };
  });
  await assert.rejects(
    f.client.run({ operation: "shell", device_id: board.id, command: "id" }, (event) =>
      seen.push(event.text),
    ),
    { code: "adb_disconnected", message: "Unplugged" },
  );
  assert.deepEqual(seen, ["partial"]);
  assert.equal(f.handlers.size, 0);
  await assert.rejects(
    f.client.run({ operation: "info", device_id: board.id }, () => {}),
    { code: "adb_not_connected" },
  );
});

test("desktop ADB cancellation waits for actual worker completion and retains exclusivity", async () => {
  const f = fixture();
  await f.client.listDevices();
  await f.client.connect(board.id);
  const worker = deferred();
  f.execute(() => worker.promise);
  const pending = f.client.run(
    { operation: "shell", device_id: board.id, command: "sleep 10" },
    () => {},
  );
  await Promise.resolve();
  let cancelled = false;
  const cancellation = f.client.cancel().then(() => {
    cancelled = true;
  });
  await Promise.resolve();
  assert.equal(cancelled, false);
  await assert.rejects(f.client.listDevices(), { code: "adb_busy" });
  worker.reject({ code: "adb_cancelled", message: "Cancelled" });
  await assert.rejects(pending, { code: "adb_cancelled" });
  await cancellation;
  assert.equal(cancelled, true);
  assert.equal(f.handlers.size, 0);
});

test("cancelling before event subscription prevents the worker from starting", async () => {
  const f = fixture();
  const listener = deferred();
  f.blockListener(listener);
  const pending = f.client.listDevices();
  const cancellation = f.client.cancel();
  listener.resolve();
  await assert.rejects(pending, { code: "adb_cancelled" });
  await cancellation;
  assert.equal(f.calls.length, 0);
  assert.equal(f.handlers.size, 0);
});

test("desktop terminal streams raw bytes and forwards input and resize to its exact session", async () => {
  const f = fixture();
  await f.client.listDevices();
  await f.client.connect(board.id);
  const worker = deferred();
  const received = [];
  f.execute(async (_request, id) => {
    f.handlers.get("adb-event")({
      payload: { operation_id: id, event: { kind: "log", phase: "terminal_ready" } },
    });
    f.handlers.get("adb-event")({
      payload: {
        operation_id: id,
        event: {
          kind: "terminal",
          data: Buffer.from([0x1b, 0x5b, 0x33, 0x32, 0x6d]).toString("base64"),
        },
      },
    });
    return worker.promise;
  });
  const terminal = await f.client.openTerminal(board.id, { cols: 80, rows: 24 }, (data) =>
    received.push([...data]),
  );
  assert.deepEqual(received, [[0x1b, 0x5b, 0x33, 0x32, 0x6d]]);
  await terminal.write("你好" + String.fromCharCode(3));
  await terminal.resize(100, 30);
  const controls = f.calls.filter(({ command }) => command === "adb_terminal_input");
  assert.equal(
    Buffer.from(controls[0].args.input.data, "base64").toString(),
    "你好" + String.fromCharCode(3),
  );
  assert.deepEqual(controls[1].args.input, { type: "resize", cols: 100, rows: 30 });
  assert.equal(controls[0].args.operationId, controls[1].args.operationId);
  await assert.rejects(
    f.client.run({ operation: "info", device_id: board.id }, () => {}),
    { code: "adb_busy" },
  );
  worker.resolve({ exit_code: null });
  await terminal.closed;
  await assert.rejects(terminal.write("stale"), { code: "adb_terminal_closed" });
  assert.equal(f.handlers.size, 0);
});

test("desktop terminal rejects early worker failure without resolving readiness", async () => {
  const f = fixture();
  await f.client.listDevices();
  await f.client.connect(board.id);
  f.execute(async () => {
    throw { code: "access_denied", message: "ADB interface is claimed" };
  });
  await assert.rejects(
    f.client.openTerminal(board.id, { cols: 80, rows: 24 }, () => {}),
    { code: "adb_permission_denied" },
  );
  assert.equal(f.handlers.size, 0);
});

test("server terminal remains usable while a file task runs and is cancelled", async () => {
  const target = { ...board, id: "adb-server:1:serial:usb", transport: "server" };
  const f = fixture(target);
  await f.client.listDevices();
  await f.client.connect(target.id);
  assert.equal(f.client.concurrentTerminal, true);
  const terminalWorker = deferred();
  const fileWorker = deferred();
  const received = [];
  let terminalId;
  f.execute(async (request, id) => {
    if (request.operation === "terminal") {
      terminalId = id;
      f.handlers.get("adb-event")({
        payload: { operation_id: id, event: { kind: "log", phase: "terminal_ready" } },
      });
      return terminalWorker.promise;
    }
    return fileWorker.promise;
  });
  const terminal = await f.client.openTerminal(target.id, { cols: 80, rows: 24 }, (data) =>
    received.push([...data]),
  );
  const transfer = f.client.run(
    { operation: "push", device_id: target.id, source: "local", destination: "/root/file" },
    () => {},
  );
  await Promise.resolve();
  await terminal.write("still active");
  const cancellation = f.client.cancel();
  fileWorker.reject({ code: "cancelled", message: "cancelled file" });
  await assert.rejects(transfer, { code: "adb_cancelled" });
  await cancellation;
  assert.equal(f.calls.filter((call) => call.command === "adb_cancel").length, 1);
  assert.notEqual(
    f.calls.find((call) => call.command === "adb_cancel").args.operationId,
    terminalId,
  );
  f.handlers.get("adb-event")({
    payload: { operation_id: terminalId, event: { kind: "terminal", data: btoa("ok") } },
  });
  assert.deepEqual(received, [[111, 107]]);
  await terminal.resize(90, 30);
  terminalWorker.resolve({ exit_code: null });
  await terminal.closed;
  assert.equal(f.handlers.size, 0);
});

test("saving a screenshot only uses local IPC and never starts a USB worker", async () => {
  const f = fixture();
  await f.client.saveScreenshot("data:image/png;base64,preview", "/chosen/screen.png");
  assert.deepEqual(f.calls, [
    {
      command: "adb_save_screenshot",
      args: { dataUrl: "data:image/png;base64,preview", destination: "/chosen/screen.png" },
    },
  ]);
});
