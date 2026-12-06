import "../../../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { AdbSync } from "@yume-chan/adb";
import { Consumable } from "@yume-chan/stream-extra";
import { ref } from "vue";
const { createBrowserAdbClient } = await import("./adb.ts");
const { BrowserResources } = await import("./resources.ts");
const { createAdbWorkspace } =
  await import("../../../packages/ui/src/composables/useAdbWorkspace.ts");

const encode = (text) => new TextEncoder().encode(text);
const tick = () => new Promise((resolve) => setImmediate(resolve));
function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
function channel(chunks = [], error) {
  let controller;
  let index = 0;
  const stream = new ReadableStream(
    {
      start(value) {
        controller = value;
      },
      pull(value) {
        if (index < chunks.length) value.enqueue(chunks[index++]);
        else if (error) value.error(error);
        else value.close();
      },
    },
    { highWaterMark: 0 },
  );
  return {
    stream,
    end() {
      try {
        controller.close();
      } catch {}
    },
  };
}
function waitingChannel() {
  let controller;
  return {
    stream: new ReadableStream(
      {
        start(value) {
          controller = value;
        },
      },
      { highWaterMark: 0 },
    ),
    send(bytes) {
      controller.enqueue(bytes);
    },
    end() {
      try {
        controller.close();
      } catch {}
    },
  };
}
function device(name = "Board", serial = "duplicate", adb = true) {
  const raw = {
    productName: name,
    serialNumber: serial,
    vendorId: 0x2207,
    productId: 0x0011,
    closes: 0,
    configurations: [
      {
        interfaces: [
          {
            alternates: [
              {
                interfaceClass: 0xff,
                interfaceSubclass: adb ? 0x42 : 0,
                interfaceProtocol: adb ? 1 : 0,
                endpoints: [
                  { type: "bulk", direction: "in" },
                  { type: "bulk", direction: "out" },
                ],
              },
            ],
          },
        ],
      },
    ],
    async close() {
      this.closes += 1;
    },
  };
  return { raw, serial, name };
}
function terminalProcess({ legacy = false, write, kill } = {}) {
  const output = waitingChannel();
  const exited = deferred();
  const writes = [];
  const sizes = [];
  const process = {
    input: new WritableStream({
      async write(data) {
        writes.push([...data]);
        await write?.(data);
      },
    }),
    output: output.stream,
    exited: exited.promise,
    async kill() {
      await kill?.();
      output.end();
      exited.resolve(legacy ? undefined : 0);
    },
    ...(!legacy
      ? {
          async resize(rows, cols) {
            sizes.push([rows, cols]);
          },
        }
      : {}),
  };
  return {
    process,
    writes,
    sizes,
    send: output.send,
    finish(code) {
      output.end();
      exited.resolve(code);
    },
  };
}
function fixture(options = {}) {
  const first = device("Board A");
  const second = device("Board B");
  const controls = {
    devices: [first, second],
    chosen: first,
    picker: null,
    pickerError: null,
    authenticate: null,
    shell: null,
    terminal: null,
    legacy: options.legacy ?? false,
    stdout: [encode("hello")],
    stderr: [],
    exit: 0,
    exitError: null,
    home: "/root\n",
    homeExit: 0,
    homeError: null,
    entries: [],
    pull: null,
    statSupported: options.statSupported ?? true,
    metadata: { type: 8, size: 3n },
    metadataError: null,
    write: null,
    reboot: "",
  };
  const calls = [];
  const sessions = [];
  const outputs = [];
  const previews = [];
  const revoked = [];
  const resources = new BrowserResources();
  const manager = {
    getDevices(options) {
      calls.push(["scan", options]);
      return Promise.resolve(controls.devices);
    },
    requestDevice(options) {
      calls.push(["picker", options]);
      if (controls.pickerError) throw controls.pickerError;
      return controls.picker?.promise ?? Promise.resolve(controls.chosen);
    },
  };
  const authenticate = async (selected, signal) => {
    calls.push(["authenticate", selected]);
    if (controls.authenticate) return controls.authenticate(selected, signal);
    const disconnected = deferred();
    const processes = [];
    const reads = [];
    const session = {
      selected,
      disconnected: disconnected.promise,
      disconnectedControl: disconnected,
      closes: 0,
      subprocess: {
        shellProtocol: controls.legacy
          ? undefined
          : { spawn: (command) => spawn(command, false), pty: (options) => pty(options, false) },
        noneProtocol: { spawn: (command) => spawn(command, true), pty: () => pty(undefined, true) },
      },
      async sync() {
        const sync = {
          disposes: 0,
          supportsStat: controls.statSupported,
          async stat(path) {
            calls.push(["stat", path]);
            if (controls.metadataError) throw controls.metadataError;
            return controls.metadata;
          },
          async lstat(path) {
            calls.push(["lstat", path]);
            if (controls.metadataError) throw controls.metadataError;
            return controls.metadata;
          },
          async *opendir(path) {
            calls.push(["list", path]);
            for (const entry of controls.entries) yield entry;
          },
          read(path) {
            calls.push(["pull", path]);
            const value = controls.pull ?? channel([new Uint8Array([1, 2]), new Uint8Array([3])]);
            reads.push(value);
            return value.stream;
          },
          async write(value) {
            calls.push(["push", value.filename, value.permission]);
            if (controls.write) return await controls.write(value, session);
            const reader = value.file.getReader();
            try {
              while (true) {
                const next = await reader.read();
                if (next.done) break;
                calls.push(["push-bytes", [...next.value]]);
              }
            } finally {
              reader.releaseLock();
            }
          },
          async dispose() {
            this.disposes += 1;
            calls.push(["sync-dispose"]);
          },
        };
        return sync;
      },
      power: {
        async reboot(target) {
          calls.push(["reboot", target]);
          return controls.reboot;
        },
      },
      async close() {
        this.closes += 1;
        for (const process of processes) await process.kill();
        for (const read of reads) read.end?.();
        disconnected.resolve();
      },
    };
    async function spawn(command, legacy) {
      calls.push([legacy ? "exec-raw" : "shell-v2-raw", command]);
      const home = command[0].endsWith("pwd -P");
      if (home && controls.homeError) throw controls.homeError;
      if (!home && controls.shell) {
        const process = await controls.shell(command, legacy);
        processes.push(process);
        return process;
      }
      const stdout = channel(home ? [encode(controls.home)] : controls.stdout);
      const stderr = channel(home ? [] : controls.stderr);
      const process = {
        ...(legacy ? { output: stdout.stream } : { stdout: stdout.stream, stderr: stderr.stream }),
        exited:
          !home && controls.exitError
            ? Promise.reject(controls.exitError)
            : Promise.resolve(legacy ? undefined : home ? controls.homeExit : controls.exit),
        async kill() {
          stdout.end();
          stderr.end();
          calls.push(["kill"]);
        },
      };
      processes.push(process);
      return process;
    }
    async function pty(options, legacy) {
      calls.push([legacy ? "legacy-pty" : "shell-v2-pty", options]);
      const process = await controls.terminal(options, legacy);
      processes.push(process);
      return process;
    }
    sessions.push(session);
    return session;
  };
  const client = createBrowserAdbClient(resources, {
    manager,
    authenticate,
    fileTransfer: true,
    createPreview(blob) {
      previews.push(blob);
      return `blob:test-${previews.length}`;
    },
    revokePreview(url) {
      revoked.push(url);
    },
    ...options,
  });
  function output(hooks = {}) {
    const saved = { chunks: [], writes: 0, closes: 0, aborts: 0, creates: 0 };
    const writable = {
      async write(bytes) {
        saved.writes += 1;
        await hooks.write?.(bytes);
        saved.chunks.push(bytes.slice());
      },
      async close() {
        saved.closes += 1;
        await hooks.close?.();
      },
      async abort(reason) {
        saved.aborts += 1;
        await hooks.abort?.(reason);
      },
    };
    const id = resources.addOutput({
      name: "saved.bin",
      async createWritable() {
        saved.creates += 1;
        return writable;
      },
    });
    outputs.push(saved);
    return {
      ...saved,
      get saved() {
        return saved;
      },
      id,
    };
  }
  async function connect(selected = first) {
    controls.chosen = selected;
    return await client.connect();
  }
  return {
    client,
    resources,
    controls,
    calls,
    sessions,
    first,
    second,
    outputs,
    previews,
    revoked,
    output,
    connect,
  };
}

test("ADB permission picker is synchronous, uses only ff/42/01, and never selects RockUSB", async () => {
  const f = fixture();
  f.controls.devices.push(device("RockUSB", "", false));
  const connected = f.client.connect();
  assert.equal(
    f.calls[0][0],
    "picker",
    "permission must be requested before yielding the click handler",
  );
  assert.deepEqual(f.calls[0][1], {
    filters: [{ classCode: 255, subclassCode: 66, protocolCode: 1 }],
  });
  await connected;
  const devices = await f.client.listDevices();
  assert.equal(devices.length, 2);
  assert.notEqual(
    devices[0].id,
    devices[1].id,
    "duplicate serials must not merge exact device identities",
  );
  f.controls.chosen = device("RockUSB", "", false);
  await assert.rejects(f.client.connect(), { code: "adb_invalid_device" });
  assert.equal(f.calls.filter(([call]) => call === "authenticate").length, 1);
  await f.client.disconnect();
});

test("connecting an exact authorized id never falls back to another board or opens a picker", async () => {
  const f = fixture();
  const [first, second] = await f.client.listDevices();
  await f.client.connect(second.id);
  assert.equal(f.calls.find(([call]) => call === "authenticate")[1], f.second);
  assert.equal(
    f.calls.some(([call]) => call === "picker"),
    false,
  );
  await assert.rejects(
    f.client.run({ operation: "shell", device_id: first.id, command: "echo wrong" }, () => {}),
    { code: "adb_target_mismatch" },
  );
  f.controls.devices = [f.first];
  await assert.rejects(f.client.connect(second.id), { code: "adb_device_not_found" });
  assert.equal(f.calls.filter(([call]) => call === "authenticate").length, 1);
  await f.client.disconnect();
});

test("explicit ADB refresh requests permission synchronously and only enumerates authorized targets", async () => {
  const f = fixture();
  f.controls.devices = [f.first];
  f.controls.chosen = f.second;
  const pending = f.client.listDevices({ requestPermission: true });
  assert.equal(f.calls[0][0], "picker", "refresh must retain the original user activation");
  assert.deepEqual(f.calls[0][1], {
    filters: [{ classCode: 255, subclassCode: 66, protocolCode: 1 }],
  });
  const devices = await pending;
  assert.equal(devices.length, 2, "a newly granted target may briefly be absent from getDevices");
  assert.notEqual(devices[0].id, devices[1].id, "duplicate serials remain separate identities");
  assert.ok(devices.every((device) => device.state === "available"));
  assert.equal(f.sessions.length, 0);
  assert.equal(
    f.calls.some(([command]) => command === "authenticate"),
    false,
  );
  assert.equal(f.first.raw.closes + f.second.raw.closes, 0);
  await assert.rejects(
    f.client.run({ operation: "info", device_id: devices[1].id }, () => {}),
    { code: "adb_not_connected" },
  );
  f.calls.length = 0;
  await f.client.listDevices();
  assert.deepEqual(
    f.calls.map(([command]) => command),
    ["scan"],
    "implicit refresh stays read-only",
  );
});

test("picker connect authenticates exactly its selected board once without a second scan or connect", async () => {
  const f = fixture();
  assert.equal(f.first.serial, f.second.serial);
  f.controls.chosen = f.second;
  const pending = f.client.connectFromPicker();
  assert.equal(f.calls[0][0], "picker", "user activation must reach the picker synchronously");
  const connected = await pending;
  assert.equal(connected.state, "connected");
  assert.equal(f.sessions.length, 1);
  assert.equal(
    f.sessions[0].selected,
    f.second,
    "the explicit picker target wins over matching serials",
  );
  assert.deepEqual(
    f.calls.map(([command]) => command),
    ["picker", "authenticate"],
  );
  assert.equal(
    (await f.client.run({ operation: "info", device_id: connected.id }, () => {})).home,
    "/root",
  );
  assert.equal(f.calls.filter(([command]) => command === "authenticate").length, 1);
  await f.client.disconnect();
});

test("picker connect reuses the same authenticated board without closing or authenticating it again", async () => {
  const f = fixture();
  const original = await f.connect();
  f.calls.length = 0;
  const connected = await f.client.connectFromPicker();
  assert.equal(connected.id, original.id);
  assert.equal(connected.state, "connected");
  assert.deepEqual(
    f.calls.map(([command]) => command),
    ["picker"],
  );
  assert.equal(f.sessions.length, 1);
  assert.equal(f.sessions[0].closes, 0);
  assert.equal(f.first.raw.closes, 0);
  await f.client.disconnect();
});

test("cancelling picker connect returns null and preserves the current exact session", async () => {
  for (const rejected of [false, true]) {
    const f = fixture();
    const original = await f.connect();
    f.controls.chosen = undefined;
    if (rejected) f.controls.pickerError = new DOMException("No device selected", "NotFoundError");
    f.calls.length = 0;
    assert.equal(await f.client.connectFromPicker(), null);
    assert.deepEqual(
      f.calls.map(([command]) => command),
      ["picker"],
    );
    assert.equal(f.sessions[0].closes, 0);
    assert.equal(f.first.raw.closes, 0);
    assert.equal(
      (await f.client.run({ operation: "info", device_id: original.id }, () => {})).home,
      "/root",
    );
    await f.client.disconnect();
  }
});

test("picker connect propagates real authentication failures instead of treating them as picker cancellation", async () => {
  for (const cancelled of [false, true]) {
    const f = fixture();
    f.controls.authenticate = async () => {
      if (cancelled)
        throw Object.assign(new Error("Authentication cancelled after selecting a device"), {
          code: "adb_cancelled",
        });
      throw new DOMException("USB interface unavailable", "SecurityError");
    };
    await assert.rejects(f.client.connectFromPicker(), {
      code: cancelled ? "adb_cancelled" : "adb_permission_denied",
    });
    assert.deepEqual(
      f.calls.map(([command]) => command),
      ["picker", "authenticate"],
    );
    assert.equal(f.first.raw.closes, 1);
    await assert.rejects(
      f.client.run({ operation: "info", device_id: "not-connected" }, () => {}),
      { code: "adb_not_connected" },
    );
  }
});

test("cancelling a refresh picker quietly preserves the exact live ADB connection", async () => {
  for (const rejected of [false, true]) {
    const f = fixture();
    const connected = await f.connect();
    f.controls.devices = [f.second];
    f.controls.chosen = undefined;
    if (rejected) f.controls.pickerError = new DOMException("No device selected", "NotFoundError");
    const devices = await f.client.listDevices({ requestPermission: true });
    assert.equal(devices.find((device) => device.id === connected.id)?.state, "connected");
    assert.equal(f.sessions.length, 1);
    assert.equal(f.sessions[0].closes, 0);
    assert.equal(f.first.raw.closes, 0);
    assert.equal(
      (await f.client.run({ operation: "info", device_id: connected.id }, () => {})).home,
      "/root",
    );
    await f.client.disconnect();
  }
});

test("enumeration preserves a live handle only until its real disconnected signal", async () => {
  const f = fixture();
  const connected = await f.connect();
  f.controls.devices = [f.second];
  const live = await f.client.listDevices();
  assert.equal(live.find((device) => device.id === connected.id)?.state, "connected");
  f.sessions[0].disconnectedControl.resolve();
  await tick();
  const gone = await f.client.listDevices();
  assert.equal(
    gone.some((device) => device.id === connected.id),
    false,
  );
  assert.equal(gone.length, 1);
  await assert.rejects(f.client.connect(connected.id), { code: "adb_device_not_found" });
  assert.equal(f.calls.filter(([command]) => command === "authenticate").length, 1);
});

test("connection notifications publish exact session changes and ignore obsolete disconnects", async () => {
  const f = fixture();
  const changes = [];
  const stop = f.client.onConnectionChanged((device) => changes.push(device?.id ?? null));
  assert.deepEqual(changes, [null]);
  const first = await f.connect();
  // Simulate an old transport whose disconnected promise settles well after close.
  f.sessions[0].close = async function () {
    this.closes += 1;
  };
  const second = await f.connect(f.second);
  assert.notEqual(first.id, second.id);
  assert.deepEqual(changes, [null, first.id, null, second.id]);
  f.sessions[0].disconnectedControl.resolve();
  await tick();
  assert.deepEqual(changes, [null, first.id, null, second.id]);
  assert.equal(
    (await f.client.run({ operation: "info", device_id: second.id }, () => {})).home,
    "/root",
  );
  const snapshot = [];
  const stopSnapshot = f.client.onConnectionChanged((device) => snapshot.push(device?.id ?? null));
  assert.deepEqual(snapshot, [second.id]);
  stopSnapshot();
  f.sessions[1].disconnectedControl.resolve();
  await tick();
  assert.deepEqual(changes, [null, first.id, null, second.id, null]);
  assert.deepEqual(snapshot, [second.id], "unsubscribed observers must receive no later changes");
  stop();
  await f.client.disconnect();
});

test("the real browser adapter clears an idle workspace when its exact USB session disconnects", async () => {
  const f = fixture();
  const busy = ref(false);
  const sharedDevice = ref(null);
  const workspace = createAdbWorkspace(f.client, {
    busy,
    adbDevice: sharedDevice,
    setBusy: (value) => {
      busy.value = value;
    },
    appendLog() {},
  });
  await workspace.refresh();
  assert.equal(workspace.ready.value, true);
  await workspace.browse();
  f.sessions[0].disconnectedControl.resolve();
  await tick();
  assert.equal(workspace.ready.value, false);
  assert.equal(sharedDevice.value, null);
  assert.equal(workspace.info.value, null);
  assert.deepEqual(workspace.files.value, []);
  workspace.dispose();
});

test("the real browser adapter is closed when workspace device info initialization fails", async () => {
  const f = fixture();
  f.controls.exitError = new Error("Info socket ended without status");
  const busy = ref(false);
  const logs = [];
  const workspace = createAdbWorkspace(f.client, {
    busy,
    setBusy: (value) => {
      busy.value = value;
    },
    appendLog: (text) => logs.push(text),
  });
  await workspace.refresh();
  assert.equal(workspace.ready.value, false);
  assert.equal(workspace.info.value, null);
  assert.equal(busy.value, false);
  assert.equal(f.sessions[0].closes, 1);
  assert.equal(f.first.raw.closes, 1);
  assert.match(logs.at(-1), /without a confirmed exit status/);
  const [target] = await f.client.listDevices();
  await assert.rejects(
    f.client.run({ operation: "info", device_id: target.id }, () => {}),
    { code: "adb_not_connected" },
  );
  workspace.dispose();
});

test("ordinary cancellation and screenshot failures do not publish a false disconnect", async () => {
  const f = fixture();
  const changes = [];
  f.client.onConnectionChanged((device) => changes.push(device?.id ?? null));
  const id = (await f.connect()).id;
  f.controls.stdout = [encode("No screenshot utility")];
  await assert.rejects(
    f.client.run({ operation: "capture_screenshot", device_id: id }, () => {}),
    { code: "adb_screenshot_unavailable" },
  );
  f.controls.pull = waitingChannel();
  const target = f.output();
  const work = f.client.run(
    { operation: "pull", device_id: id, source: "/root/file", destination: target.id },
    () => {},
  );
  const rejected = assert.rejects(work, { code: "adb_cancelled" });
  await tick();
  await f.client.cancel();
  await rejected;
  assert.deepEqual(changes, [null, id]);
  assert.equal(f.sessions[0].closes, 0);
  await f.client.disconnect();
  assert.deepEqual(changes, [null, id, null]);
});

test("picker cancellation, blocked permissions and unsupported browsers are structured errors", async () => {
  const f = fixture();
  f.controls.chosen = undefined;
  await assert.rejects(f.client.connect(), { code: "adb_cancelled" });
  f.controls.pickerError = new DOMException("Permission blocked", "SecurityError");
  await assert.rejects(f.client.connect(), { code: "adb_permission_denied" });
  const unavailable = createBrowserAdbClient(f.resources, { manager: null, fileTransfer: false });
  assert.equal(unavailable.fileTransfer, false);
  await assert.rejects(unavailable.connect(), { code: "adb_unsupported" });
  await assert.rejects(unavailable.listDevices(), { code: "adb_unsupported" });
});

test("shell-v2 streams both channels, preserves UTF-8 boundaries, and reports a nonzero exit", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const utf8 = encode("你好 😀");
  f.controls.stdout = [utf8.slice(0, 2), utf8.slice(2, 7), utf8.slice(7)];
  f.controls.stderr = [encode("warning")];
  f.controls.exit = 7;
  const events = [];
  const result = await f.client.run(
    { operation: "shell", device_id: id, command: "printf test; exit 7" },
    (event) => events.push(event),
  );
  assert.deepEqual(result, {
    stdout: "你好 😀",
    stderr: "warning",
    exit_code: 7,
    truncated: false,
  });
  assert.equal(
    events
      .filter((event) => event.kind === "stdout")
      .map((event) => event.text)
      .join(""),
    result.stdout,
  );
  assert.equal(
    events
      .filter((event) => event.kind === "stderr")
      .map((event) => event.text)
      .join(""),
    "warning",
  );
  assert.deepEqual(f.calls.find(([call]) => call === "shell-v2-raw")[1], ["printf test; exit 7"]);
  await f.client.disconnect();
});

test("legacy raw exec reports an unknown exit code and combined output", async () => {
  const f = fixture({ legacy: true });
  const id = (await f.connect()).id;
  const events = [];
  const result = await f.client.run(
    { operation: "shell", device_id: id, command: "echo legacy" },
    (event) => events.push(event),
  );
  assert.equal(result.exit_code, null);
  assert.equal(result.stdout, "hello");
  assert.equal(result.stderr, "");
  assert.ok(events.some((event) => event.kind === "log" && event.text.includes("unknown")));
  assert.ok(f.calls.some(([call]) => call === "exec-raw"));
  await f.client.disconnect();
});

test("shell capture is bounded while events continue streaming", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  f.controls.stdout = [encode("x".repeat(1024 * 1024)), encode("tail")];
  let eventLength = 0;
  const result = await f.client.run(
    { operation: "shell", device_id: id, command: "large output" },
    (event) => {
      if (event.kind === "stdout") eventLength += event.text.length;
    },
  );
  assert.equal(result.stdout.length, 1024 * 1024);
  assert.equal(result.truncated, true);
  assert.equal(eventLength, 1024 * 1024 + 4);
  await f.client.disconnect();
});

test("missing shell exit status preserves partial output and never fabricates success", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  f.controls.stdout = [encode("partial result")];
  f.controls.exitError = new Error("Socket ended without exit message");
  await assert.rejects(
    f.client.run({ operation: "shell", device_id: id, command: "incomplete" }, () => {}),
    (error) => {
      assert.equal(error.code, "adb_shell_incomplete");
      assert.equal(error.partial_result.stdout, "partial result");
      assert.equal(error.partial_result.exit_code, null);
      return true;
    },
  );
  assert.equal(f.sessions[0].closes, 0);
  await f.client.disconnect();
});

test("getprop stays out of shell events and Linux daemons return unavailable properties", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const events = [];
  f.controls.stdout = [encode("[ro.product.model]: [Board A]\n[ro.build.version.release]: [14]\n")];
  assert.deepEqual(
    await f.client.run({ operation: "info", device_id: id }, (event) => events.push(event)),
    {
      properties: { "ro.product.model": "Board A", "ro.build.version.release": "14" },
      home: "/root",
    },
  );
  f.controls.stdout = [];
  f.controls.stderr = [encode("getprop: not found")];
  f.controls.exit = 127;
  assert.deepEqual(
    await f.client.run({ operation: "info", device_id: id }, (event) => events.push(event)),
    { properties: {}, home: "/root" },
  );
  assert.ok(events.some((event) => event.kind === "log" && event.text.includes("unavailable")));
  assert.equal(
    events.some((event) => event.kind === "stdout" || event.kind === "stderr"),
    false,
  );
  assert.equal(f.sessions[0].closes, 0);
  await f.client.disconnect();
});

test("directory listings retain exact paths, types, mode, size and timestamps", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  f.controls.entries = [
    { name: ".", type: 4, size: 0n, mtime: 0n, mode: 0o40755 },
    { name: "file space.txt", type: 8, size: 4294967297n, mtime: 1700000000n, mode: 0o100640 },
    { name: "folder", type: 4, size: 0n, mtime: 1n, mode: 0o40755 },
    { name: "link", type: 10, size: 6n, mtime: 2n, mode: 0o120777 },
  ];
  const { files } = await f.client.run(
    { operation: "list", device_id: id, path: "/sdcard/" },
    () => {},
  );
  assert.equal(files.length, 3);
  assert.deepEqual(files[0], {
    name: "file space.txt",
    path: "/sdcard/file space.txt",
    kind: "file",
    size: 4294967297,
    modified: 1700000000,
    mode: 0o100640,
  });
  assert.equal(files[1].kind, "directory");
  assert.equal(files[2].kind, "symlink");
  f.controls.entries = [
    { name: "huge", type: 8, size: 9007199254740993n, mtime: 0n, mode: 0o100644 },
  ];
  await assert.rejects(
    f.client.run({ operation: "list", device_id: id, path: "/" }, () => {}),
    { code: "adb_invalid_metadata" },
  );
});

test("push streams a File with backpressure instead of reading the whole input", async () => {
  const f = fixture({ fileTransfer: false });
  const id = (await f.connect()).id;
  const file = new File([new Uint8Array(150000).fill(5)], "upload.bin");
  file.arrayBuffer = () => {
    throw new Error("Whole-file reads are forbidden");
  };
  file.stream = () =>
    channel([
      new Uint8Array(65536).fill(5),
      new Uint8Array(65536).fill(5),
      new Uint8Array(18928).fill(5),
    ]).stream;
  const source = f.resources.addInput(file).id;
  const events = [];
  const result = await f.client.run(
    { operation: "push", device_id: id, source, destination: "/data/local/tmp/file space.bin" },
    (event) => events.push(event),
  );
  assert.deepEqual(result, { bytes: 150000, path: "/data/local/tmp/file space.bin" });
  const chunks = f.calls.filter(([call]) => call === "push-bytes");
  assert.ok(chunks.length > 1);
  assert.equal(
    chunks.reduce((sum, [, bytes]) => sum + bytes.length, 0),
    150000,
  );
  assert.equal(events.at(-1).completed, 150000);
  assert.equal(events.at(-1).total, 150000);
  await f.client.disconnect();
});

test("an explicitly selected empty ADB input is pushed as a valid zero-byte file", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const source = f.resources.addInput(new File([], "empty.txt"), { allowEmpty: true }).id;
  const result = await f.client.run(
    { operation: "push", device_id: id, source, destination: "/root/empty.txt" },
    () => {},
  );
  assert.deepEqual(result, { bytes: 0, path: "/root/empty.txt" });
  assert.equal(f.calls.filter(([command]) => command === "push").length, 1);
  assert.equal(
    f.calls.some(([command]) => command === "push-bytes"),
    false,
  );
  assert.equal(f.sessions[0].closes, 0);
  await f.client.disconnect();
});

test("pull streams bytes sequentially and commits only after a complete read", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const gate = deferred();
  const started = deferred();
  const events = [];
  const target = f.output({
    async write() {
      if (target.saved.writes === 1) {
        started.resolve();
        await gate.promise;
      }
    },
  });
  const operation = f.client.run(
    { operation: "pull", device_id: id, source: "/sdcard/a.bin", destination: target.id },
    (event) => events.push({ ...event, outputClosed: target.saved.closes }),
  );
  await started.promise;
  assert.equal(target.saved.writes, 1, "the second chunk must wait for the first output write");
  assert.equal(target.saved.closes, 0);
  gate.resolve();
  assert.deepEqual(await operation, { bytes: 3, path: target.id });
  assert.deepEqual(
    target.saved.chunks.map((bytes) => [...bytes]),
    [[1, 2], [3]],
  );
  assert.equal(target.saved.closes, 1);
  assert.equal(target.saved.aborts, 0);
  assert.ok(f.calls.some(([command, path]) => command === "stat" && path === "/sdcard/a.bin"));
  assert.deepEqual(
    events.map(({ completed, total }) => [completed, total]),
    [
      [0, 3],
      [2, 3],
      [3, 3],
      [3, 3],
    ],
  );
  assert.equal(events.at(-2).outputClosed, 0);
  assert.equal(events.at(-1).outputClosed, 1, "completion must follow the local file commit");
  await f.client.disconnect();
});

test("pull uses legacy file metadata without treating a symlink length as its target size", async () => {
  for (const type of [8, 10]) {
    const f = fixture({ statSupported: false });
    const id = (await f.connect()).id;
    f.controls.metadata = { type, size: 3n };
    const target = f.output();
    const events = [];
    await f.client.run(
      { operation: "pull", device_id: id, source: "/data/file link", destination: target.id },
      (event) => events.push(event),
    );
    assert.ok(f.calls.some(([command, path]) => command === "lstat" && path === "/data/file link"));
    assert.equal(
      f.calls.some(([command]) => command === "stat"),
      false,
    );
    assert.equal(events[0].total, type === 8 ? 3 : undefined);
    assert.deepEqual(events.at(-1), { kind: "progress", phase: "pull", completed: 3, total: 3 });
    await f.client.disconnect();
  }
});

test("pull rejects missing or invalid device metadata before creating its output", async () => {
  for (const invalid of [false, true]) {
    const f = fixture();
    const id = (await f.connect()).id;
    if (invalid) f.controls.metadata = { type: 8, size: 9007199254740993n };
    else f.controls.metadataError = new Error("ENOENT");
    const target = f.output();
    await assert.rejects(
      f.client.run(
        { operation: "pull", device_id: id, source: "/missing", destination: target.id },
        () => {},
      ),
      invalid ? { code: "adb_invalid_metadata" } : /ENOENT/,
    );
    assert.equal(target.saved.creates, 0);
    assert.equal(
      f.calls.some(([command]) => command === "pull"),
      false,
    );
    assert.equal(f.sessions[0].closes, 0);
    await f.client.disconnect();
  }
});

test("pull handles empty and growing files without inventing completion before EOF and commit", async () => {
  for (const empty of [false, true]) {
    const f = fixture();
    const id = (await f.connect()).id;
    f.controls.metadata = { type: 8, size: empty ? 0n : 2n };
    if (empty) f.controls.pull = channel([]);
    const target = f.output();
    const events = [];
    await f.client.run(
      { operation: "pull", device_id: id, source: "/file", destination: target.id },
      (event) => events.push(event),
    );
    assert.equal(events[0].total, empty ? 0 : 2);
    assert.equal(events.at(-1).completed, empty ? 0 : 3);
    assert.equal(events.at(-1).total, empty ? 0 : 3);
    assert.equal(target.saved.closes, 1);
    assert.ok(events.every((event) => event.total === undefined || event.completed <= event.total));
    if (!empty) assert.equal(events.at(-2).total, undefined);
    await f.client.disconnect();
  }
});

test("real SYNC DONE completes a pull without waiting for USB EOF and missing DONE never commits", async () => {
  for (const complete of [true, false]) {
    const f = fixture();
    const id = (await f.connect()).id;
    const response = waitingChannel();
    const requests = [];
    let socketCloses = 0;
    const socket = {
      readable: response.stream,
      writable: new Consumable.WritableStream({
        write(bytes) {
          const command = new TextDecoder().decode(bytes.subarray(0, 4));
          requests.push(command);
          if (command === "STA2") {
            const metadata = Buffer.alloc(72);
            metadata.write("STA2");
            metadata.writeUInt32LE(0o100644, 24);
            metadata.writeBigUInt64LE(3n, 40);
            response.send(metadata);
          } else if (command === "RECV") {
            const data = Buffer.from([68, 65, 84, 65, 3, 0, 0, 0, 1, 2, 3]);
            response.send(data.subarray(0, 6));
            response.send(data.subarray(6));
            if (complete) response.send(Buffer.from([68, 79, 78, 69, 0, 0, 0, 0]));
            else response.end();
          }
        },
      }),
      async close() {
        socketCloses += 1;
        response.end();
      },
    };
    f.sessions[0].sync = async () =>
      new AdbSync(
        { maxPayloadSize: 65536, canUseFeature: (feature) => feature === "stat_v2" },
        socket,
      );
    const target = f.output();
    const events = [];
    const work = f.client.run(
      { operation: "pull", device_id: id, source: "/sdcard/photo.jpg", destination: target.id },
      (event) => events.push(event),
    );
    if (complete) {
      assert.deepEqual(await work, { bytes: 3, path: target.id });
      assert.equal(target.saved.closes, 1);
      assert.equal(target.saved.aborts, 0);
      assert.deepEqual(events.at(-1), { kind: "progress", phase: "pull", completed: 3, total: 3 });
    } else {
      await assert.rejects(work);
      assert.equal(target.saved.closes, 0);
      assert.equal(target.saved.aborts, 1);
    }
    assert.deepEqual(requests, ["STA2", "RECV"]);
    assert.equal(socketCloses, 1);
    assert.equal(f.sessions[0].closes, 0);
    await f.client.disconnect();
  }
});

test("a failed output write aborts only the file operation and retains its ADB connection", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const target = f.output({
    async write() {
      throw new Error("Disk full");
    },
  });
  await assert.rejects(
    f.client.run(
      { operation: "pull", device_id: id, source: "/sdcard/a.bin", destination: target.id },
      () => {},
    ),
    /Disk full/,
  );
  assert.equal(target.saved.aborts, 1);
  assert.equal(target.saved.closes, 0);
  assert.equal(f.sessions[0].closes, 0);
  await f.client.disconnect();
});

test("cancel waits for in-flight output writes, aborts, and prevents redirection or later writes", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const gate = deferred();
  const started = deferred();
  const target = f.output({
    async write() {
      started.resolve();
      await gate.promise;
    },
  });
  const work = f.client.run(
    { operation: "pull", device_id: id, source: "/sdcard/a.bin", destination: target.id },
    () => {},
  );
  const rejected = assert.rejects(work, { code: "adb_cancelled" });
  await started.promise;
  let finished = false;
  const cancelled = f.client.cancel().then(() => {
    finished = true;
  });
  await tick();
  assert.equal(finished, false);
  assert.equal(target.saved.aborts, 1);
  await assert.rejects(f.client.connect(), { code: "adb_busy" });
  gate.resolve();
  await Promise.all([cancelled, rejected]);
  assert.equal(target.saved.writes, 1);
  assert.equal(target.saved.closes, 0);
  const next = await f.connect(f.second);
  assert.notEqual(next.id, id);
  await assert.rejects(
    f.client.run({ operation: "shell", device_id: id, command: "wrong board" }, () => {}),
    { code: "adb_target_mismatch" },
  );
  await f.client.disconnect();
});

test("pending raw shell reads are stopped by cancel and operations are mutually exclusive", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const stdout = waitingChannel(),
    stderr = waitingChannel();
  f.controls.shell = async () => ({
    stdout: stdout.stream,
    stderr: stderr.stream,
    exited: new Promise(() => {}),
    async kill() {
      stdout.end();
      stderr.end();
    },
  });
  const work = f.client.run(
    { operation: "shell", device_id: id, command: "long running" },
    () => {},
  );
  const rejected = assert.rejects(work, { code: "adb_cancelled" });
  await tick();
  await assert.rejects(
    f.client.run({ operation: "info", device_id: id }, () => {}),
    { code: "adb_busy" },
  );
  await f.client.cancel();
  await rejected;
  assert.equal(f.sessions[0].closes, 0);
  f.controls.shell = null;
  assert.equal((await f.client.run({ operation: "info", device_id: id }, () => {})).home, "/root");
  await f.client.disconnect();
});

const png = new Uint8Array(
  Buffer.from(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
    "base64",
  ),
);
test("screenshots use raw shell PNG bytes, commit the file and release only their own preview", async () => {
  for (const legacy of [false, true]) {
    const f = fixture({ legacy });
    const id = (await f.connect()).id;
    f.controls.stdout = [png.slice(0, 3), png.slice(3, 20), png.slice(20)];
    const target = f.output();
    const events = [];
    const result = await f.client.run(
      { operation: "screenshot", device_id: id, destination: target.id },
      (event) => events.push(event),
    );
    assert.equal(result.bytes, png.length);
    assert.equal(result.preview_url, "blob:test-1");
    assert.equal(target.saved.closes, 1);
    assert.equal(target.saved.aborts, 0);
    assert.deepEqual(new Uint8Array(await f.previews[0].arrayBuffer()), png);
    assert.equal(f.previews[0].type, "image/png");
    assert.equal(
      events.some((event) => event.kind === "stdout"),
      false,
      "binary bytes must never enter text logs",
    );
    assert.ok(
      f.calls.some(([call, command]) => call.endsWith("raw") && command[0] === "screencap -p"),
    );
    f.client.releasePreview("blob:unrelated");
    f.client.releasePreview(result.preview_url);
    f.client.releasePreview(result.preview_url);
    assert.deepEqual(f.revoked, [result.preview_url]);
    await f.client.disconnect();
  }
});

test("unavailable, truncated or oversized screenshots never create or commit a saved file", async () => {
  for (const [bytes, code] of [
    [encode("screencap: not found"), "adb_screenshot_unavailable"],
    [png.slice(0, -5), "adb_screenshot_unavailable"],
    [new Uint8Array(16 * 1024 * 1024 + 1), "adb_screenshot_too_large"],
  ]) {
    const f = fixture();
    const id = (await f.connect()).id;
    f.controls.stdout = [bytes];
    const target = f.output();
    await assert.rejects(
      f.client.run({ operation: "screenshot", device_id: id, destination: target.id }, () => {}),
      { code },
    );
    assert.equal(target.saved.creates, 0);
    assert.equal(f.previews.length, 0);
  }
});

test("explicit reboot targets use the ADB service and a rejection is not reported as success", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  assert.deepEqual(
    await f.client.run({ operation: "reboot", device_id: id, target: "recovery" }, () => {}),
    { requested: true, target: "recovery" },
  );
  assert.deepEqual(
    f.calls.find(([call]) => call === "reboot"),
    ["reboot", "recovery"],
  );
  f.controls.reboot = "reboot not permitted";
  await assert.rejects(
    f.client.run({ operation: "reboot", device_id: id, target: "system" }, () => {}),
    { code: "adb_reboot_failed" },
  );
});

test("cancelled permission requests cannot connect a board when their picker later resolves", async () => {
  const f = fixture();
  const picker = deferred();
  f.controls.picker = picker;
  const pending = f.client.connect();
  const rejected = assert.rejects(pending, { code: "adb_cancelled" });
  await f.client.cancel();
  await rejected;
  f.controls.picker = null;
  const next = await f.connect(f.second);
  picker.resolve(f.first);
  await tick();
  assert.equal(f.calls.filter(([call]) => call === "authenticate").length, 1);
  assert.equal(
    (await f.client.listDevices()).find((device) => device.state === "connected").id,
    next.id,
  );
  await f.client.disconnect();
});

test("authentication cancellation waits for late transports to close before another device can connect", async () => {
  const f = fixture();
  const started = deferred();
  const late = deferred();
  let closed = 0;
  f.controls.authenticate = async () => {
    started.resolve();
    return await late.promise;
  };
  const pending = f.client.connect();
  const rejected = assert.rejects(pending, { code: "adb_cancelled" });
  await started.promise;
  let finished = false;
  const cancelled = f.client.cancel().then(() => {
    finished = true;
  });
  await tick();
  assert.equal(finished, false);
  assert.ok(f.first.raw.closes > 0);
  await assert.rejects(f.client.connect(), { code: "adb_busy" });
  late.resolve({
    async close() {
      closed += 1;
    },
  });
  await Promise.all([cancelled, rejected]);
  assert.equal(closed, 1);
  f.controls.authenticate = null;
  await f.connect(f.second);
  await f.client.disconnect();
});

test("authentication timeouts close USB and retain a structured authorization error", async () => {
  const f = fixture({ authenticationTimeoutMs: 5 });
  f.controls.authenticate = (_device, signal) =>
    new Promise((_resolve, reject) => {
      signal.addEventListener("abort", () => reject(signal.reason));
    });
  await assert.rejects(f.client.connect(), { code: "adb_authorization_timeout" });
  assert.ok(f.first.raw.closes > 0);
  assert.equal((await f.client.listDevices())[0].state, "unauthorized");
});

test("cancel waits for remote push completion and does not read another source chunk", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const gate = deferred();
  const started = deferred();
  let reads = 0;
  const file = new File([new Uint8Array(4)], "upload.bin");
  file.stream = () =>
    new ReadableStream(
      {
        pull(controller) {
          reads += 1;
          controller.enqueue(new Uint8Array([1, 2]));
        },
      },
      { highWaterMark: 0 },
    );
  const source = f.resources.addInput(file).id;
  f.controls.write = async ({ file: stream }, session) => {
    const reader = stream.getReader();
    try {
      await reader.read();
      started.resolve();
      await gate.promise;
      assert.equal(session.closes, 0, "cancellation must keep the shared transport alive");
      await reader.read();
    } finally {
      reader.releaseLock();
    }
  };
  const work = f.client.run(
    { operation: "push", device_id: id, source, destination: "/sdcard/out.bin" },
    () => {},
  );
  const rejected = assert.rejects(work, { code: "adb_cancelled" });
  await started.promise;
  let finished = false;
  const cancelled = f.client.cancel().then(() => {
    finished = true;
  });
  await tick();
  assert.equal(finished, false);
  gate.resolve();
  await Promise.all([cancelled, rejected]);
  assert.equal(reads, 1);
});

test("physical disconnection aborts a pending local write and never commits a partial pull", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const gate = deferred();
  const started = deferred();
  const target = f.output({
    async write() {
      started.resolve();
      await gate.promise;
    },
    async abort() {
      gate.resolve();
    },
  });
  const work = f.client.run(
    { operation: "pull", device_id: id, source: "/sdcard/out.bin", destination: target.id },
    () => {},
  );
  const rejected = assert.rejects(work, { code: "adb_disconnected" });
  await started.promise;
  f.sessions[0].disconnectedControl.resolve();
  await rejected;
  assert.equal(target.saved.writes, 1);
  assert.equal(target.saved.aborts, 1);
  assert.equal(target.saved.closes, 0);
});

test("a shell read failure preserves already streamed output and closes sibling streams", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const stdout = channel([encode("already read")], new Error("USB read failed"));
  const stderr = waitingChannel();
  f.controls.shell = async () => ({
    stdout: stdout.stream,
    stderr: stderr.stream,
    exited: new Promise(() => {}),
    async kill() {
      stdout.end();
      stderr.end();
    },
  });
  await assert.rejects(
    f.client.run({ operation: "shell", device_id: id, command: "broken" }, () => {}),
    (error) => {
      assert.equal(error.code, "adb_error");
      assert.match(error.message, /USB read failed/);
      assert.equal(error.partial_result.stdout, "already read");
      assert.equal(error.partial_result.exit_code, null);
      return true;
    },
  );
  assert.equal(f.sessions[0].closes, 0);
  await f.client.disconnect();
});

test("interactive PTY preserves terminal bytes, Ctrl+C and the rows/columns ordering", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const pty = terminalProcess();
  f.controls.terminal = async () => pty.process;
  const received = [];
  const terminal = await f.client.openTerminal(id, { cols: 80, rows: 24 }, (data) =>
    received.push(data),
  );
  assert.deepEqual(
    f.calls.find(([call]) => call === "shell-v2-pty"),
    ["shell-v2-pty", { terminalType: "xterm-256color" }],
  );
  assert.deepEqual(pty.sizes, [[24, 80]]);
  const bytes = new Uint8Array([27, 91, 51, 49, 109, ...encode("终端"), 13, 10]);
  pty.send(bytes);
  await tick();
  assert.deepEqual(received, [bytes]);
  await terminal.write("echo ready\r");
  await terminal.write("\x03");
  assert.deepEqual(pty.writes, [[...encode("echo ready\r")], [3]]);
  await terminal.resize(160, 60);
  assert.deepEqual(pty.sizes.at(-1), [60, 160]);
  assert.equal((await f.client.run({ operation: "info", device_id: id }, () => {})).home, "/root");
  await assert.rejects(f.client.connect(), { code: "adb_busy" });
  await assert.rejects(
    f.client.openTerminal(id, { cols: 80, rows: 24 }, () => {}),
    { code: "adb_busy" },
  );
  await terminal.close();
  await terminal.closed;
  assert.equal(
    (await f.client.listDevices())[0].state,
    "connected",
    "closing only the terminal should keep ADB available",
  );
  assert.equal(f.sessions[0].closes, 0);
  await assert.rejects(terminal.write("late"), { code: "adb_terminal_closed" });
  await assert.rejects(terminal.resize(80, 24), { code: "adb_terminal_closed" });
  assert.equal(pty.writes.length, 2);
  await f.client.disconnect();
});

test("legacy PTY warns once about unavailable resize/status while accepting input", async () => {
  const f = fixture({ legacy: true });
  const id = (await f.connect()).id;
  const pty = terminalProcess({ legacy: true });
  f.controls.terminal = async () => pty.process;
  const received = [];
  const terminal = await f.client.openTerminal(id, { cols: 80, rows: 24 }, (data) =>
    received.push(data),
  );
  assert.ok(f.calls.some(([call]) => call === "legacy-pty"));
  await terminal.resize(100, 30);
  await terminal.resize(120, 40);
  await terminal.write("\x03");
  assert.deepEqual(pty.writes, [[3]]);
  assert.equal(
    received.filter((data) => typeof data === "string" && data.includes("unavailable")).length,
    1,
  );
  pty.finish(undefined);
  await terminal.closed;
  await assert.rejects(terminal.resize(80, 24), { code: "adb_operation_closed" });
  await f.client.disconnect();
});

test("terminal nonzero exit and physical disconnect reject closed with the real failure", async () => {
  for (const reason of ["exit", "disconnect"]) {
    const f = fixture();
    const id = (await f.connect()).id;
    const pty = terminalProcess();
    f.controls.terminal = async () => pty.process;
    const terminal = await f.client.openTerminal(id, { cols: 80, rows: 24 }, () => {});
    const rejected = assert.rejects(terminal.closed, {
      code: reason === "exit" ? "adb_shell_failed" : "adb_disconnected",
    });
    if (reason === "exit") pty.finish(7);
    else f.sessions[0].disconnectedControl.resolve();
    await rejected;
    assert.equal(f.sessions[0].closes, reason === "exit" ? 0 : 1);
    await f.client.disconnect();
  }
});

test("terminal cancellation waits for pending input and never writes queued input to another device", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const gate = deferred();
  const started = deferred();
  const pty = terminalProcess({
    async write() {
      started.resolve();
      await gate.promise;
    },
    async kill() {
      gate.resolve();
    },
  });
  f.controls.terminal = async () => pty.process;
  const terminal = await f.client.openTerminal(id, { cols: 80, rows: 24 }, () => {});
  const first = assert.rejects(terminal.write("first"), { code: "adb_terminal_closed" });
  await started.promise;
  const second = assert.rejects(terminal.write("second"), { code: "adb_terminal_closed" });
  await f.client.cancelTerminal();
  await Promise.all([first, second, terminal.closed]);
  assert.deepEqual(pty.writes, [[...encode("first")]]);
  await f.connect(f.second);
  await assert.rejects(terminal.write("wrong device"), { code: "adb_terminal_closed" });
  assert.equal(pty.writes.length, 1);
  await f.client.disconnect();
});

test("file transfer capability follows save-picker availability while push remains stream based", (t) => {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, "showSaveFilePicker");
  t.after(() => {
    if (descriptor) Object.defineProperty(globalThis, "showSaveFilePicker", descriptor);
    else delete globalThis.showSaveFilePicker;
  });
  delete globalThis.showSaveFilePicker;
  assert.equal(
    createBrowserAdbClient(new BrowserResources(), { manager: null }).fileTransfer,
    false,
  );
  Object.defineProperty(globalThis, "showSaveFilePicker", { configurable: true, value: () => {} });
  assert.equal(
    createBrowserAdbClient(new BrowserResources(), { manager: null }).fileTransfer,
    true,
  );
});

test("a PNG followed by a nonzero exit and a failed file commit cannot report screenshot success", async () => {
  for (const failure of ["exit", "commit"]) {
    const f = fixture();
    const id = (await f.connect()).id;
    f.controls.stdout = [png];
    if (failure === "exit") f.controls.exit = 1;
    const target = f.output({
      async close() {
        if (failure === "commit") throw new Error("Output commit failed");
      },
    });
    await assert.rejects(
      f.client.run({ operation: "screenshot", device_id: id, destination: target.id }, () => {}),
      failure === "exit" ? { code: "adb_screenshot_unavailable" } : /Output commit failed/,
    );
    assert.equal(f.previews.length, 0);
    assert.equal(target.saved.aborts, failure === "commit" ? 1 : 0);
  }
});

test("invalid operations and truncated getprop streams are rejected rather than treated as empty properties", async () => {
  const f = fixture();
  let id = (await f.connect()).id;
  await assert.rejects(
    f.client.run({ operation: "unknown", device_id: id }, () => {}),
    { code: "adb_invalid_input" },
  );
  id = (await f.connect()).id;
  f.controls.stdout = [encode("[ro.product.model]: [Board]\n")];
  f.controls.exitError = new Error("Socket ended before exit");
  await assert.rejects(
    f.client.run({ operation: "info", device_id: id }, () => {}),
    { code: "adb_shell_incomplete" },
  );
});

test("a terminal and an ordinary operation have independent socket and cancellation ownership", async () => {
  const f = fixture();
  assert.equal(f.client.concurrentTerminal, true);
  const id = (await f.connect()).id;
  const pty = terminalProcess();
  f.controls.terminal = async () => pty.process;
  const received = [];
  const terminal = await f.client.openTerminal(id, { cols: 80, rows: 24 }, (data) =>
    received.push(data),
  );
  f.controls.pull = waitingChannel();
  const target = f.output();
  const work = f.client.run(
    { operation: "pull", device_id: id, source: "/root/file", destination: target.id },
    () => {},
  );
  const rejected = assert.rejects(work, { code: "adb_cancelled" });
  await tick();
  await assert.rejects(
    f.client.run({ operation: "list", device_id: id, path: "/" }, () => {}),
    { code: "adb_busy" },
  );
  await terminal.write("echo during transfer\r");
  await f.client.cancel();
  await rejected;
  await f.client.cancel();
  await terminal.write("still alive\r");
  pty.send(encode("prompt$ "));
  await tick();
  assert.equal(received.length, 1);
  assert.equal(pty.writes.length, 2);
  assert.equal(target.saved.closes, 0);
  assert.equal(target.saved.aborts, 1);
  assert.equal(f.sessions[0].closes, 0);
  await terminal.close();
  assert.equal((await f.client.run({ operation: "info", device_id: id }, () => {})).home, "/root");
  await f.client.disconnect();
});

test("closing a terminal leaves an in-flight ordinary file write untouched", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const pty = terminalProcess();
  f.controls.terminal = async () => pty.process;
  const terminal = await f.client.openTerminal(id, { cols: 80, rows: 24 }, () => {});
  const started = deferred(),
    gate = deferred();
  const target = f.output({
    async write() {
      started.resolve();
      await gate.promise;
    },
  });
  const work = f.client.run(
    { operation: "pull", device_id: id, source: "/root/file", destination: target.id },
    () => {},
  );
  await started.promise;
  await terminal.close();
  await terminal.closed;
  assert.equal(target.saved.aborts, 0);
  assert.equal(f.sessions[0].closes, 0);
  gate.resolve();
  assert.deepEqual(await work, { bytes: 3, path: target.id });
  assert.equal(target.saved.closes, 1);
  await f.client.disconnect();
});

test("cancelling a late terminal setup preserves an ordinary operation already in progress", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const started = deferred(),
    gate = deferred(),
    late = deferred();
  const target = f.output({
    async write() {
      started.resolve();
      await gate.promise;
    },
  });
  const work = f.client.run(
    { operation: "pull", device_id: id, source: "/root/file", destination: target.id },
    () => {},
  );
  await started.promise;
  f.controls.terminal = () => late.promise;
  const opening = f.client.openTerminal(id, { cols: 80, rows: 24 }, () => {});
  const rejected = assert.rejects(opening, { code: "adb_terminal_closed" });
  await tick();
  let cancelled = false;
  const cancellation = f.client.cancelTerminal().then(() => {
    cancelled = true;
  });
  await tick();
  assert.equal(cancelled, false, "late PTYs must be closed before the slot is reusable");
  assert.equal(target.saved.aborts, 0);
  const pty = terminalProcess();
  late.resolve(pty.process);
  await Promise.all([cancellation, rejected]);
  gate.resolve();
  assert.deepEqual(await work, { bytes: 3, path: target.id });
  assert.equal(target.saved.closes, 1);
  assert.equal(target.saved.aborts, 0);
  assert.equal(pty.writes.length, 0);
  assert.equal(f.sessions[0].closes, 0);
  await f.client.disconnect();
});

test("a transport disconnect aborts both a terminal and its concurrent ordinary operation", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const pty = terminalProcess();
  f.controls.terminal = async () => pty.process;
  const terminal = await f.client.openTerminal(id, { cols: 80, rows: 24 }, () => {});
  const terminalRejected = assert.rejects(terminal.closed, { code: "adb_disconnected" });
  f.controls.pull = waitingChannel();
  const target = f.output();
  const work = f.client.run(
    { operation: "pull", device_id: id, source: "/root/file", destination: target.id },
    () => {},
  );
  const operationRejected = assert.rejects(work, { code: "adb_disconnected" });
  await tick();
  f.sessions[0].disconnectedControl.resolve();
  await Promise.all([terminalRejected, operationRejected]);
  assert.equal(target.saved.aborts, 1);
  assert.equal(target.saved.closes, 0);
  assert.equal(f.sessions[0].closes, 1);
  await assert.rejects(terminal.write("late"), { code: "adb_disconnected" });
  await assert.rejects(
    f.client.run({ operation: "info", device_id: id }, () => {}),
    { code: "adb_not_connected" },
  );
});

test("a stalled service OPEN escalates cancellation by closing its original shared connection", async () => {
  const f = fixture({ cancelTimeoutMs: 5 });
  const id = (await f.connect()).id;
  const pty = terminalProcess();
  f.controls.terminal = async () => pty.process;
  const terminal = await f.client.openTerminal(id, { cols: 80, rows: 24 }, () => {});
  const terminalRejected = assert.rejects(terminal.closed, {
    code: "adb_disconnected",
    message: /cancellation timed out/,
  });
  const opening = deferred();
  f.sessions[0].sync = () => opening.promise;
  const originalClose = f.first.raw.close.bind(f.first.raw);
  f.first.raw.close = async () => {
    await originalClose();
    opening.reject(new Error("USB closed during OPEN"));
  };
  const work = f.client.run({ operation: "list", device_id: id, path: "/" }, () => {});
  const rejected = assert.rejects(work, { code: "adb_cancelled" });
  await tick();
  await f.client.cancel();
  await Promise.all([rejected, terminalRejected]);
  assert.equal(f.sessions[0].closes, 1);
  assert.equal(f.first.raw.closes, 1);
  await assert.rejects(
    f.client.run({ operation: "info", device_id: id }, () => {}),
    { code: "adb_not_connected" },
  );
  f.controls.chosen = f.second;
  const next = await f.client.connect();
  assert.notEqual(next.id, id);
  assert.equal(
    (await f.client.run({ operation: "info", device_id: next.id }, () => {})).home,
    "/root",
  );
  await f.client.disconnect();
});

test("cancelled terminal OPEN can stay unresolved after transport closure and cleans late resources in isolation", async () => {
  const f = fixture({ cancelTimeoutMs: 5 });
  const id = (await f.connect()).id;
  const late = deferred();
  f.controls.terminal = () => late.promise;
  const opening = f.client.openTerminal(id, { cols: 80, rows: 24 }, () => {});
  const rejected = assert.rejects(opening, { code: "adb_terminal_closed" });
  await tick();
  await f.client.cancelTerminal();
  await rejected;
  assert.equal(f.sessions[0].closes, 1);
  assert.equal(f.first.raw.closes, 1);
  f.controls.chosen = f.second;
  const next = await f.client.connect();
  let lateKills = 0;
  const pty = terminalProcess({
    kill() {
      lateKills += 1;
    },
  });
  late.resolve(pty.process);
  await tick();
  assert.equal(lateKills, 1);
  assert.equal(pty.writes.length, 0);
  assert.equal(f.sessions[1].closes, 0);
  assert.equal(f.second.raw.closes, 0);
  assert.equal(
    (await f.client.run({ operation: "info", device_id: next.id }, () => {})).home,
    "/root",
  );
  await f.client.disconnect();
});

test("ordinary command and screenshot failures do not kill an active terminal", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  const pty = terminalProcess();
  f.controls.terminal = async () => pty.process;
  const terminal = await f.client.openTerminal(id, { cols: 80, rows: 24 }, () => {});
  f.controls.stdout = [encode("screencap: not found")];
  f.controls.exit = 127;
  await assert.rejects(
    f.client.run({ operation: "capture_screenshot", device_id: id }, () => {}),
    { code: "adb_screenshot_unavailable" },
  );
  await terminal.write("after screenshot\r");
  f.controls.shell = async () => {
    throw new Error("Remote service failed");
  };
  await assert.rejects(
    f.client.run({ operation: "shell", device_id: id, command: "broken" }, () => {}),
    /Remote service failed/,
  );
  await terminal.write("after command\r");
  assert.equal(pty.writes.length, 2);
  assert.equal(f.sessions[0].closes, 0);
  await f.client.disconnect();
  await terminal.closed;
});

test("capture previews a complete PNG without creating a file and can be saved after disconnect", async () => {
  const f = fixture({ fileTransfer: false });
  const id = (await f.connect()).id;
  f.controls.stdout = [png.slice(0, 19), png.slice(19)];
  const events = [];
  const result = await f.client.run({ operation: "capture_screenshot", device_id: id }, (event) =>
    events.push(event),
  );
  assert.equal(result.bytes, png.length);
  assert.match(result.preview_url, /^data:image\/png;base64,/);
  assert.deepEqual(new Uint8Array(Buffer.from(result.preview_url.split(",")[1], "base64")), png);
  assert.equal(f.outputs.length, 0);
  assert.equal(f.previews.length, 0);
  assert.equal(
    events.some((event) => event.kind === "stdout"),
    false,
  );
  await f.client.disconnect();
  const target = f.output();
  await f.client.saveScreenshot(result.preview_url, target.id);
  assert.deepEqual(target.saved.chunks, [png]);
  assert.equal(target.saved.closes, 1);
  assert.equal(target.saved.aborts, 0);
});

test("saving validates PNG data before opening a file and aborts failed local writes", async () => {
  const f = fixture();
  const target = f.output();
  const corrupt = png.slice();
  corrupt[20] ^= 1;
  for (const data of [
    "https://example.test/image.png",
    "blob:unrelated",
    "data:image/jpeg;base64,AAAA",
    "data:image/png;base64,!!!!",
    `data:image/png;base64,${Buffer.from(corrupt).toString("base64")}`,
  ]) {
    await assert.rejects(f.client.saveScreenshot(data, target.id), {
      code: "adb_invalid_screenshot",
    });
  }
  assert.equal(target.saved.creates, 0);
  const failed = f.output({
    async write() {
      throw new Error("No space");
    },
  });
  await assert.rejects(
    f.client.saveScreenshot(
      `data:image/png;base64,${Buffer.from(png).toString("base64")}`,
      failed.id,
    ),
    /No space/,
  );
  assert.equal(failed.saved.aborts, 1);
  assert.equal(failed.saved.closes, 0);
});

test("info reads the device home even when getprop is unavailable and safely falls back", async () => {
  const f = fixture();
  const id = (await f.connect()).id;
  f.controls.stdout = [];
  f.controls.stderr = [encode("getprop: not found")];
  f.controls.exit = 127;
  f.controls.home = "/home/board user\n";
  assert.deepEqual(await f.client.run({ operation: "info", device_id: id }, () => {}), {
    properties: {},
    home: "/home/board user",
  });
  assert.ok(
    f.calls.some(
      ([, command]) =>
        Array.isArray(command) &&
        command[0] === 'if [ -n "$HOME" ] && [ -d "$HOME" ]; then cd "$HOME" || exit; fi; pwd -P',
    ),
  );
  for (const home of ["", "relative\n", "/root\n/other\n", "/root\0\n"]) {
    f.controls.home = home;
    const events = [];
    assert.equal(
      (await f.client.run({ operation: "info", device_id: id }, (event) => events.push(event)))
        .home,
      "/",
    );
    assert.ok(events.some((event) => event.kind === "log" && /home directory/.test(event.text)));
  }
  f.controls.homeError = new Error("pwd failed");
  assert.equal((await f.client.run({ operation: "info", device_id: id }, () => {})).home, "/");
  assert.equal(f.sessions[0].closes, 0);
  await f.client.disconnect();
});
