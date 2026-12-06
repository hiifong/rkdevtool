import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { ref } from "vue";
const { ADB_OUTPUT_LIMIT, createAdbWorkspace, parentAdbPath } =
  await import("../packages/ui/src/composables/useAdbWorkspace.ts");

const board = { id: "a", serial: "a", label: "ADB A", state: "connected", transport: "usb" };
function fixture({ connectionEvents = false } = {}) {
  const busy = ref(false);
  const logs = [];
  const requests = [];
  const previews = [];
  const saved = [];
  const listeners = new Set();
  let currentConnection = null;
  function notifyConnection(device) {
    currentConnection = device;
    for (const listener of listeners) listener(device);
  }
  const client = {
    fileTransfer: true,
    listDevices: async () => [board],
    connect: async () => {
      if (connectionEvents) notifyConnection(board);
      return board;
    },
    disconnect: async () => {
      if (connectionEvents) notifyConnection(null);
    },
    run: async (request, receive) => {
      requests.push(request);
      if (request.operation === "info")
        return { properties: { "ro.product.model": "Board" }, home: "/root" };
      if (request.operation === "shell") {
        receive({ kind: "stdout", text: "a".repeat(ADB_OUTPUT_LIMIT) });
        receive({ kind: "stderr", text: "tail" });
        return {
          stdout: "a".repeat(ADB_OUTPUT_LIMIT),
          stderr: "tail",
          exit_code: null,
          truncated: true,
        };
      }
      if (request.operation === "list")
        return { files: [{ name: "hello", path: "/sdcard/hello", kind: "file", size: 1 }] };
      if (request.operation === "capture_screenshot")
        return { bytes: 1, preview_url: "blob:screen" };
      return {};
    },
    cancel: async () => {},
    saveScreenshot: async (...args) => saved.push(args),
    releasePreview: (url) => previews.push(url),
  };
  if (connectionEvents) {
    client.onConnectionChanged = (listener) => {
      listeners.add(listener);
      listener(currentConnection);
      return () => listeners.delete(listener);
    };
  }
  const workspace = createAdbWorkspace(client, {
    busy,
    setBusy: (value) => {
      busy.value = value;
    },
    appendLog: (...entry) => logs.push(entry),
  });
  return { workspace, client, busy, logs, requests, previews, saved, notifyConnection, listeners };
}

test("ADB workspace never queries USB just by mounting and binds every request to the connected target", async () => {
  const f = fixture();
  assert.equal(f.requests.length, 0);
  await f.workspace.connect();
  await f.workspace.browse();
  assert.equal(f.workspace.directory.value, "/root");
  assert.equal(f.workspace.uploadPath.value, "/root/");
  assert.equal(f.workspace.files.value[0].name, "hello");
  assert.ok(f.requests.every((request) => request.device_id === "a"));
});

test("an idle disconnect immediately clears device readiness but preserves the screenshot for offline saving", async () => {
  const f = fixture({ connectionEvents: true });
  await f.workspace.connect();
  await f.workspace.browse();
  await f.workspace.screenshot();
  f.notifyConnection(null);
  assert.equal(f.workspace.ready.value, false);
  assert.equal(f.workspace.connected.value, null);
  assert.equal(f.workspace.info.value, null);
  assert.deepEqual(f.workspace.files.value, []);
  assert.equal(f.workspace.preview.value, "blob:screen");
  assert.deepEqual(f.previews, []);
  assert.equal(await f.workspace.saveScreenshot("edited-png", "local-output"), true);
  assert.deepEqual(f.saved, [["edited-png", "local-output"]]);
});

test("a transport switch invalidates the old workspace without accepting an uninitialized new target", async () => {
  const f = fixture({ connectionEvents: true });
  await f.workspace.connect();
  await f.workspace.browse();
  const next = { ...board, id: "b" };
  f.notifyConnection(next);
  assert.equal(f.workspace.ready.value, false);
  assert.equal(f.workspace.info.value, null);
  assert.deepEqual(f.workspace.files.value, []);
  const details = deferred();
  f.client.connectFromPicker = async () => next;
  f.client.run = () => details.promise;
  const connecting = f.workspace.refresh();
  await Promise.resolve();
  assert.equal(f.workspace.ready.value, false);
  details.resolve({ properties: {}, home: "/home/b" });
  await connecting;
  assert.equal(f.workspace.ready.value, true);
  assert.equal(f.workspace.connected.value.id, "b");
});

test("a disconnect during info initialization cannot be revived by its late response", async () => {
  const f = fixture({ connectionEvents: true });
  const details = deferred();
  f.client.run = () => details.promise;
  const work = f.workspace.connect();
  await Promise.resolve();
  f.notifyConnection(null);
  details.resolve({ properties: {}, home: "/stale" });
  await work;
  assert.equal(f.workspace.ready.value, false);
  assert.equal(f.workspace.info.value, null);
  assert.equal(f.workspace.directory.value, "/");
  assert.match(f.logs.at(-1)[0], /connection changed/);
});

test("a disconnect between request resolution and directory rendering cannot restore stale files", async () => {
  const f = fixture({ connectionEvents: true });
  await f.workspace.connect();
  const result = deferred();
  f.client.run = () => result.promise;
  const browsing = f.workspace.browse("/stale");
  result.resolve({ files: [{ name: "old", path: "/stale/old", kind: "file", size: 1 }] });
  queueMicrotask(() => f.notifyConnection(null));
  await browsing;
  assert.equal(f.workspace.ready.value, false);
  assert.deepEqual(f.workspace.files.value, []);
  assert.equal(f.workspace.directory.value, "/root");
});

test("disposing a workspace unregisters connection notifications and ignores already queued callbacks", async () => {
  const f = fixture({ connectionEvents: true });
  await f.workspace.connect();
  const listener = [...f.listeners][0];
  assert.equal(f.listeners.size, 1);
  f.workspace.dispose();
  assert.equal(f.listeners.size, 0);
  f.notifyConnection(null);
  listener(null);
  assert.equal(f.workspace.connected.value.id, board.id);
});

function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

test("completed or failed transfers remove progress and ignore their late events", async () => {
  for (const fails of [false, true]) {
    const f = fixture();
    await f.workspace.connect();
    let receive;
    const pending = deferred();
    f.client.run = async (_request, event) => {
      receive = event;
      event({ kind: "progress", phase: "pull", completed: 50, total: 100 });
      return pending.promise;
    };
    const task = f.workspace.transfer("pull", "/root/photo.jpg", "local-output");
    assert.equal(f.workspace.running.value, true);
    assert.equal(f.workspace.progress.value.completed, 50);
    if (fails) pending.reject(new Error("Disk full"));
    else pending.resolve({ bytes: 100, path: "local-output" });
    await task;
    assert.equal(f.workspace.running.value, false);
    assert.equal(f.busy.value, false);
    assert.equal(f.workspace.progress.value, null);
    receive({ kind: "progress", phase: "pull", completed: 100, total: 100 });
    assert.equal(f.workspace.progress.value, null);
  }
});

test("cancelled download clears progress without disconnecting its terminal or leaving a busy state", async () => {
  const f = fixture();
  await f.workspace.connect();
  const pending = deferred();
  f.client.run = async (_request, receive) => {
    receive({ kind: "progress", phase: "pull", completed: 50 });
    return pending.promise;
  };
  f.client.cancel = async () =>
    pending.reject(Object.assign(new Error("Cancelled"), { code: "adb_cancelled" }));
  const task = f.workspace.transfer("pull", "/root/photo.jpg", "local-output");
  await f.workspace.cancel();
  await task;
  assert.equal(f.workspace.progress.value, null);
  assert.equal(f.workspace.running.value, false);
  assert.equal(f.workspace.cancelling.value, false);
  assert.equal(f.workspace.connected.value.id, "a");
});

test("a previous transfer cannot overwrite the next operation's progress", async () => {
  const f = fixture();
  await f.workspace.connect();
  let oldReceive;
  f.client.run = async (_request, receive) => {
    oldReceive = receive;
    return { bytes: 0, path: "first" };
  };
  await f.workspace.transfer("pull", "/root/first", "first");
  const next = deferred();
  f.client.run = async (_request, receive) => {
    receive({ kind: "progress", phase: "push", completed: 10, total: 20 });
    return next.promise;
  };
  const second = f.workspace.transfer("push", "second", "/root/second");
  oldReceive({ kind: "progress", phase: "pull", completed: 999 });
  assert.equal(f.workspace.progress.value.phase, "push");
  assert.equal(f.workspace.progress.value.completed, 10);
  next.resolve({ bytes: 20, path: "/root/second" });
  await second;
});

test("discarding a screenshot releases only the preview and never saves a file", async () => {
  const f = fixture();
  await f.workspace.connect();
  await f.workspace.screenshot();
  const count = f.requests.length;
  f.workspace.discardScreenshot();
  assert.equal(f.workspace.preview.value, null);
  assert.deepEqual(f.previews, ["blob:screen"]);
  assert.deepEqual(f.saved, []);
  assert.equal(f.requests.length, count);
  f.workspace.discardScreenshot();
  assert.deepEqual(f.previews, ["blob:screen"]);
  await f.workspace.screenshot();
  assert.equal(f.workspace.preview.value, "blob:screen");
});

test("native refresh only enumerates and selects a unique discovered target without connecting", async () => {
  const f = fixture();
  let options;
  f.client.listDevices = async (value) => {
    options = value;
    return [board];
  };
  await f.workspace.refresh();
  assert.equal(options, undefined);
  assert.equal(f.workspace.selected.value, "a");
  assert.equal(f.workspace.connected.value, null);
  assert.equal(f.requests.length, 0);
  f.workspace.selected.value = "";
  f.client.listDevices = async () => [board, { ...board, id: "b" }];
  await f.workspace.refresh();
  assert.equal(f.workspace.selected.value, "");
});

test("Web refresh connects the exact picker target in one click and initializes its home", async () => {
  const f = fixture();
  const picked = { ...board, id: "picked-board", serial: "same" };
  let pickCalls = 0;
  f.client.connectFromPicker = () => {
    pickCalls++;
    return Promise.resolve(picked);
  };
  f.client.connect = async () => assert.fail("Refresh must not require another connect call");
  f.client.listDevices = async () => assert.fail("Refresh must use the user's exact picker result");
  f.workspace.selected.value = "old-selection";
  const work = f.workspace.refresh();
  assert.equal(pickCalls, 1, "picker opens in the original click stack");
  await work;
  assert.equal(f.workspace.selected.value, picked.id);
  assert.equal(f.workspace.connected.value.id, picked.id);
  assert.equal(f.workspace.directory.value, "/root");
  assert.equal(f.workspace.uploadPath.value, "/root/");
  assert.deepEqual(f.requests, [{ operation: "info", device_id: picked.id }]);
  assert.equal(f.workspace.running.value, false);
  assert.equal(f.busy.value, false);
});

test("cancelling the browser picker preserves the entire existing workspace", async () => {
  const f = fixture();
  await f.workspace.connect();
  await f.workspace.browse("/home/working");
  await f.workspace.screenshot();
  f.workspace.uploadPath.value = "/custom/upload/";
  const info = f.workspace.info.value;
  const files = f.workspace.files.value;
  const devices = f.workspace.devices.value;
  const count = f.requests.length;
  f.client.connectFromPicker = async () => null;
  await f.workspace.refresh();
  assert.equal(f.workspace.connected.value.id, board.id);
  assert.equal(f.workspace.selected.value, board.id);
  assert.equal(f.workspace.info.value, info);
  assert.equal(f.workspace.files.value, files);
  assert.equal(f.workspace.devices.value, devices);
  assert.equal(f.workspace.directory.value, "/home/working");
  assert.equal(f.workspace.uploadPath.value, "/custom/upload/");
  assert.equal(f.workspace.preview.value, "blob:screen");
  assert.deepEqual(f.previews, []);
  assert.equal(f.requests.length, count);
  assert.deepEqual(f.logs, []);
});

test("refresh switching boards clears the previous board's files and preview and reuses initialization", async () => {
  const f = fixture();
  await f.workspace.connect();
  await f.workspace.browse();
  await f.workspace.screenshot();
  const picked = { ...board, id: "b" };
  f.client.connectFromPicker = async () => picked;
  f.client.run = async (request) => {
    assert.equal(request.device_id, "b");
    if (request.operation === "list") return { files: [] };
    return { properties: { "ro.product.model": "B" }, home: "/home/b" };
  };
  await f.workspace.refresh();
  assert.equal(f.workspace.connected.value.id, "b");
  assert.equal(f.workspace.selected.value, "b");
  assert.equal(f.workspace.info.value.properties["ro.product.model"], "B");
  assert.equal(f.workspace.directory.value, "/home/b");
  assert.equal(f.workspace.uploadPath.value, "/home/b/");
  assert.deepEqual(f.workspace.files.value, []);
  assert.equal(f.workspace.preview.value, null);
  assert.deepEqual(f.previews, ["blob:screen"]);
  await f.workspace.browse("/home/b/subfolder");
  f.workspace.uploadPath.value = "/custom/b/";
  await f.workspace.refresh();
  assert.equal(f.workspace.directory.value, "/home/b/subfolder");
  assert.equal(f.workspace.uploadPath.value, "/custom/b/");
});

test("picker connection or info failures never claim the new device is ready", async () => {
  for (const phase of ["connect", "info"]) {
    const f = fixture();
    await f.workspace.connect();
    f.client.connectFromPicker = async () => {
      if (phase === "connect") throw new Error("Authentication failed");
      return { ...board, id: "b" };
    };
    f.client.run = async () => {
      throw new Error("Device info failed");
    };
    await f.workspace.refresh();
    assert.equal(f.workspace.ready.value, false);
    assert.equal(f.workspace.info.value, null);
    assert.equal(f.workspace.running.value, false);
    assert.equal(f.busy.value, false);
    assert.equal(f.logs.length, 1);
  }
});

test("a failed info initialization closes the acquired transport before releasing busy and retains the original error", async () => {
  for (const cleanupFails of [false, true]) {
    const f = fixture();
    let transportOpen = false;
    const cleanupStarted = deferred();
    const cleanup = deferred();
    f.client.connectFromPicker = async () => {
      transportOpen = true;
      return board;
    };
    f.client.run = async () => {
      throw Object.assign(new Error("Original device info error"), { code: "adb_info_failed" });
    };
    f.client.disconnect = async () => {
      cleanupStarted.resolve();
      await cleanup.promise;
      if (cleanupFails) throw new Error("Cleanup interface error");
      transportOpen = false;
    };
    const work = f.workspace.refresh();
    await cleanupStarted.promise;
    assert.equal(f.busy.value, true);
    assert.equal(f.workspace.running.value, true);
    assert.equal(transportOpen, true);
    cleanup.resolve();
    await work;
    assert.equal(f.busy.value, false);
    assert.equal(f.workspace.ready.value, false);
    assert.equal(f.workspace.info.value, null);
    assert.match(f.logs.at(-1)[0], /Original device info error/);
    if (cleanupFails) assert.match(f.logs[0][0], /Cleanup interface error/);
    else assert.equal(transportOpen, false);
  }
});

test("cancel or dispose prevents late picker and info results from reviving a connection", async () => {
  for (const stop of ["cancel", "dispose"]) {
    for (const phase of ["connect", "info"]) {
      const f = fixture();
      const pending = deferred();
      let infoCalls = 0;
      let disconnects = 0;
      f.client.disconnect = async () => {
        disconnects++;
      };
      f.client.connectFromPicker = () =>
        phase === "connect" ? pending.promise : Promise.resolve(board);
      f.client.run = async () => {
        infoCalls++;
        return pending.promise;
      };
      const work = f.workspace.refresh();
      // Let an immediate picker result advance as far as the pending info call.
      await Promise.resolve();
      if (stop === "cancel") await f.workspace.cancel();
      else f.workspace.dispose();
      assert.equal(f.busy.value, true, "busy remains until the stale attempt is cleaned up");
      pending.resolve(phase === "connect" ? board : { properties: {}, home: "/late" });
      await work;
      assert.equal(infoCalls, phase === "connect" ? 0 : 1);
      assert.equal(f.workspace.connected.value, null);
      assert.equal(f.workspace.info.value, null);
      assert.equal(f.workspace.directory.value, "/");
      assert.equal(f.workspace.running.value, false);
      assert.equal(f.busy.value, false);
      assert.equal(disconnects, 1);
    }
  }
});

test("shell output is streamed, bounded, and retains an unknown remote exit status", async () => {
  const f = fixture();
  await f.workspace.connect();
  await f.workspace.shell("id");
  assert.equal(f.workspace.output.value.length, ADB_OUTPUT_LIMIT);
  assert.ok(f.workspace.output.value.endsWith("tail"));
  assert.equal(f.workspace.outputTruncated.value, true);
  assert.equal(f.workspace.exitCode.value, null);
  assert.equal(f.busy.value, false);
});

test("other tasks exclude ADB commands and authentication failures clear connected state", async () => {
  const f = fixture();
  f.busy.value = true;
  await f.workspace.shell("id");
  assert.equal(f.requests.length, 0);
  assert.equal(f.logs.length, 1);
  assert.equal(f.busy.value, true);
  f.busy.value = false;
  f.client.run = async () => {
    throw new Error("Authorization failed");
  };
  await f.workspace.connect();
  assert.equal(f.workspace.ready.value, false);
});

test("screenshot previews are released when replaced and on disposal", async () => {
  const f = fixture();
  await f.workspace.connect();
  await f.workspace.screenshot();
  await f.workspace.screenshot();
  assert.deepEqual(
    f.requests.filter((request) => request.operation === "capture_screenshot"),
    [
      { operation: "capture_screenshot", device_id: "a" },
      { operation: "capture_screenshot", device_id: "a" },
    ],
  );
  assert.deepEqual(f.previews, ["blob:screen"]);
  f.workspace.dispose();
  assert.deepEqual(f.previews, ["blob:screen", "blob:screen"]);
  assert.equal(parentAdbPath("/sdcard/a/b/"), "/sdcard/a");
  assert.equal(parentAdbPath("/"), "/");
});

test("invalid or unavailable remote home falls back to root without guessing /root or /sdcard", async () => {
  for (const home of [undefined, "relative", "/root\n/injected", "/", "/home/user"]) {
    const f = fixture();
    f.client.run = async () => ({ properties: {}, home });
    await f.workspace.connect();
    const expected = home === "/home/user" ? home : "/";
    assert.equal(f.workspace.directory.value, expected);
    assert.equal(f.workspace.uploadPath.value, expected === "/" ? "/" : `${expected}/`);
  }
});
