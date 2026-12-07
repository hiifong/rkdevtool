import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
const { attachWorkerRuntime } = await import("../apps/web/src/worker-runtime.ts");
const { deserializeError, serializeError } = await import("../apps/web/src/worker-protocol.ts");

const tick = () => new Promise((resolve) => setImmediate(resolve));

function runtime(Session, inspectFirmware = async () => ({})) {
  const listeners = new Set();
  const pending = new Map();
  const messages = [];
  let nextId = 1;
  let initialized = 0;
  const port = {
    addEventListener(_type, listener) {
      listeners.add(listener);
    },
    removeEventListener(_type, listener) {
      listeners.delete(listener);
    },
    postMessage(message, transfer = []) {
      // Model actual message cloning, including detachment of owned transfer buffers.
      const cloned = structuredClone(message, { transfer });
      messages.push(cloned);
      if (cloned.kind === "response") {
        const waiter = pending.get(cloned.id);
        pending.delete(cloned.id);
        if (cloned.ok) waiter?.resolve(cloned.value);
        else waiter?.reject(deserializeError(cloned.error));
      }
    },
  };
  const dispose = attachWorkerRuntime(port, async () => ({
    default: async () => {
      initialized++;
    },
    inspectFirmware,
    WebSession: Session,
  }));
  function send(message) {
    for (const listener of listeners) listener({ data: structuredClone(message) });
  }
  function request(method, args = [], sessionId = "session-1") {
    const id = nextId++;
    const promise = new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
    send({ kind: "request", id, method, args, sessionId });
    return Object.assign(promise, { id });
  }
  function reply(request, value, error) {
    send({
      kind: "host-response",
      id: request.id,
      ok: !error,
      value,
      ...(error && { error: serializeError(error) }),
    });
  }
  return {
    request,
    reply,
    send,
    messages,
    dispose,
    listeners,
    get initialized() {
      return initialized;
    },
    host: () => messages.filter((message) => message.kind === "host-request"),
    async start() {
      await request("init", ["https://example.test/wasm/bindings.js"]);
      await request("createSession", ["selected-board"]);
    },
  };
}

test("worker initializes once and inspects cloned Blob slices without materializing the file", async () => {
  const worker = runtime(class {}, async (blob) => {
    assert.ok(blob instanceof Blob);
    assert.equal(blob.size, 8192);
    return { byte: new Uint8Array(await blob.slice(4096, 4097).arrayBuffer())[0] };
  });
  await Promise.all([
    worker.request("init", ["https://example.test/wasm/bindings.js"]),
    worker.request("init", ["https://example.test/wasm/bindings.js"]),
  ]);
  assert.equal(worker.initialized, 1);
  const bytes = new Uint8Array(8192);
  bytes[4096] = 42;
  assert.deepEqual(await worker.request("inspectFirmware", [new Blob([bytes])]), { byte: 42 });
  await assert.rejects(
    worker.request("init", ["https://other.test/bindings.js"]),
    /already initialized/,
  );
  worker.dispose();
});

test("loader checkpoint precedes reconnect host I/O and reconnect errors retain code and cause", async () => {
  const worker = runtime(
    class {
      constructor(bridge, _target, event) {
        this.bridge = bridge;
        this.event = event;
      }
      async downloadLoader() {
        this.event({
          sequence: 1,
          stage: "loader_transferred",
          completed: 10,
          total: 10,
          message: "Transferred",
        });
        await this.bridge.reconnect();
        this.event({
          sequence: 2,
          stage: "loader_ready",
          completed: 1,
          total: 1,
          message: "Ready",
        });
      }
      cancel() {}
      free() {}
    },
  );
  await worker.start();
  const downloading = worker.request("session", ["downloadLoader", new Blob(["loader"])]);
  await tick();
  const traffic = worker.messages.filter((message) => message.kind !== "response");
  assert.deepEqual(
    traffic.map((message) => message.kind),
    ["event", "host-request"],
  );
  assert.equal(traffic[0].event.stage, "loader_transferred");
  const reconnectError = Object.assign(new Error("Select the same board"), {
    code: "reconnect_required",
    cause: new TypeError("USB identity changed"),
  });
  worker.reply(traffic[1], undefined, reconnectError);
  await assert.rejects(downloading, (error) => {
    assert.equal(error.code, "reconnect_required");
    assert.equal(error.cause.name, "TypeError");
    assert.equal(error.cause.message, "USB identity changed");
    return true;
  });
  assert.equal(worker.host().length, 1, "failed reconnect must never replay an operation");
  worker.dispose();
});

test("loader_ready event arrives before the operation response", async () => {
  const worker = runtime(
    class {
      constructor(bridge, _target, event) {
        this.bridge = bridge;
        this.event = event;
      }
      async downloadLoader() {
        await this.bridge.reconnect();
        this.event({ sequence: 1, stage: "loader_ready", completed: 1, message: "Ready" });
        return { loader_downloaded: true };
      }
      cancel() {}
      free() {}
    },
  );
  await worker.start();
  const downloading = worker.request("session", ["downloadLoader", new Blob()]);
  await tick();
  worker.reply(worker.host()[0]);
  await downloading;
  assert.deepEqual(
    worker.messages.slice(-2).map((message) => message.kind),
    ["event", "response"],
  );
  worker.dispose();
});

test("cancel runs immediately while a USB host call is outstanding", async () => {
  let cancelled = false;
  const worker = runtime(
    class {
      constructor(bridge) {
        this.bridge = bridge;
      }
      async query() {
        await this.bridge.sleep(1000);
        if (cancelled) throw Object.assign(new Error("Cancelled"), { code: "cancelled" });
        return "unexpected";
      }
      cancel() {
        cancelled = true;
      }
      free() {}
    },
  );
  await worker.start();
  const querying = worker.request("session", ["query", "test"]);
  await tick();
  worker.send({ kind: "cancel", sessionId: "session-1" });
  assert.equal(cancelled, true, "cancel must not be queued behind the pending invocation");
  worker.reply(worker.host()[0]);
  await assert.rejects(querying, { code: "cancelled" });
  worker.dispose();
});

test("USB transfers own only the requested bytes and leave source memory attached", async () => {
  const backing = new Uint8Array(1024).fill(99);
  const slice = backing.subarray(400, 404);
  const worker = runtime(
    class {
      constructor(bridge) {
        this.bridge = bridge;
      }
      async query() {
        await this.bridge.writeControl(64, 12, 0, 0x471, slice);
        await this.bridge.writeBulk(slice);
        return [...(await this.bridge.readBulk(3))];
      }
      cancel() {}
      free() {}
    },
  );
  await worker.start();
  const querying = worker.request("session", ["query", "test"]);
  await tick();
  const control = worker.host()[0];
  assert.equal(control.method, "writeControl");
  assert.deepEqual(control.args.slice(0, 4), [64, 12, 0, 0x471]);
  assert.equal(control.args[4].byteLength, 4);
  assert.equal(control.args[4].buffer.byteLength, 4);
  assert.equal(backing.byteLength, 1024);
  worker.reply(control);
  await tick();
  const bulk = worker.host()[1];
  assert.equal(bulk.method, "writeBulk");
  assert.equal(bulk.args[0].buffer.byteLength, 4);
  assert.equal(backing[400], 99);
  worker.reply(bulk);
  await tick();
  const read = worker.host()[2];
  assert.equal(read.method, "readBulk");
  worker.reply(read, new Uint8Array([1, 2, 3]));
  assert.deepEqual(await querying, [1, 2, 3]);
  worker.dispose();
});

for (const method of ["exportImage", "exportSerialLog"])
  test(`${method} sink waits for each host write and tags the owning operation`, async () => {
    let writesReturned = 0;
    const worker = runtime(
      class {
        async [method](sink, start, count) {
          if (method === "exportImage") {
            assert.equal(start, 10);
            assert.equal(count, 2);
          }
          await sink.write(new Uint8Array([1, 2]));
          writesReturned++;
          await sink.write(new Uint8Array([3, 4]));
          writesReturned++;
          return { exported: true };
        }
        cancel() {}
        free() {}
      },
    );
    await worker.start();
    const exporting = worker.request(
      "session",
      method === "exportImage" ? [method, 10, 2] : [method],
    );
    await tick();
    assert.equal(worker.host().length, 1);
    assert.equal(writesReturned, 0);
    assert.equal(worker.host()[0].operationId, exporting.id);
    worker.reply(worker.host()[0]);
    await tick();
    assert.equal(worker.host().length, 2);
    assert.equal(writesReturned, 1);
    assert.equal(worker.host()[1].method, "sinkWrite");
    worker.reply(
      worker.host()[1],
      undefined,
      Object.assign(new Error("Disk full"), { code: "quota" }),
    );
    await assert.rejects(exporting, { code: "quota" });
    assert.equal(writesReturned, 1);
    worker.dispose();
  });

test("advanced commands and USB3 marker reconnect use explicit worker capabilities", async () => {
  const calls = [];
  const worker = runtime(
    class {
      constructor(bridge) {
        this.bridge = bridge;
      }
      async clearSerial() {
        calls.push("clear");
        return { serial_cleared: true };
      }
      async switchUsb3() {
        return {
          usb3_requested: true,
          reconnect_required: !(await this.bridge.switchUsb3Reconnect("a1b2c3d4")),
          reconnect_tag: "a1b2c3d4",
        };
      }
      cancel() {}
      free() {}
    },
  );
  await worker.start();
  assert.deepEqual(await worker.request("session", ["clearSerial"]), { serial_cleared: true });
  assert.deepEqual(calls, ["clear"]);
  const switching = worker.request("session", ["switchUsb3"]);
  await tick();
  assert.equal(worker.host()[0].method, "switchUsb3Reconnect");
  assert.deepEqual(worker.host()[0].args, ["a1b2c3d4"]);
  worker.reply(worker.host()[0], false);
  assert.deepEqual(await switching, {
    usb3_requested: true,
    reconnect_required: true,
    reconnect_tag: "a1b2c3d4",
  });
  worker.dispose();
});

test("secure-mode queries request descriptor mode through the worker host without a Loader probe", async () => {
  const worker = runtime(
    class {
      constructor(bridge) {
        this.bridge = bridge;
      }
      async query(kind) {
        assert.equal(kind, "secure_mode");
        if (!(await this.bridge.isMaskrom())) throw new Error("Maskrom is required");
        return { secure_mode: true };
      }
      cancel() {}
      free() {}
    },
  );
  await worker.start();
  const querying = worker.request("session", ["query", "secure_mode"]);
  await tick();
  assert.deepEqual(
    worker.host().map((request) => request.method),
    ["isMaskrom"],
  );
  worker.reply(worker.host()[0], true);
  assert.deepEqual(await querying, { secure_mode: true });
  worker.dispose();
});

test("free cancels, rejects new work, waits for the active call, and revokes the session", async () => {
  const lifecycle = [];
  const worker = runtime(
    class {
      constructor(bridge) {
        this.bridge = bridge;
      }
      async query() {
        await this.bridge.sleep(5);
        lifecycle.push("settled");
      }
      cancel() {
        lifecycle.push("cancel");
      }
      free() {
        lifecycle.push("free");
      }
    },
  );
  await worker.start();
  const querying = worker.request("session", ["query", "test"]);
  await tick();
  const freeing = worker.request("free");
  await tick();
  assert.deepEqual(lifecycle, ["cancel"]);
  await assert.rejects(worker.request("session", ["query", "test"]), /closing/);
  worker.reply(worker.host()[0]);
  await Promise.all([querying, freeing]);
  assert.deepEqual(lifecycle, ["cancel", "settled", "free"]);
  await assert.rejects(worker.request("session", ["query", "test"]), /closed or unavailable/);
  worker.reply(worker.host()[0], "late response");
  assert.equal(worker.host().length, 1);
  worker.dispose();
});

test("a busy session rejects concurrent operations without invoking them", async () => {
  let invoked = 0;
  const worker = runtime(
    class {
      constructor(bridge) {
        this.bridge = bridge;
      }
      async query() {
        invoked++;
        await this.bridge.sleep(5);
      }
      cancel() {}
      free() {}
    },
  );
  await worker.start();
  const querying = worker.request("session", ["query", "test"]);
  await tick();
  await assert.rejects(worker.request("session", ["query", "test"]), { code: "device_busy" });
  assert.equal(invoked, 1);
  worker.reply(worker.host()[0]);
  await querying;
  worker.dispose();
});

test("runtime disposal rejects host waits and frees WASM after the operation unwinds", async () => {
  const lifecycle = [];
  const worker = runtime(
    class {
      constructor(bridge) {
        this.bridge = bridge;
      }
      async query() {
        try {
          await this.bridge.sleep(5);
        } finally {
          lifecycle.push("unwound");
        }
      }
      cancel() {
        lifecycle.push("cancel");
      }
      free() {
        lifecycle.push("free");
      }
    },
  );
  await worker.start();
  void worker.request("session", ["query", "test"]);
  await tick();
  worker.dispose();
  await tick();
  assert.deepEqual(lifecycle, ["cancel", "unwound", "free"]);
  assert.equal(worker.listeners.size, 0);
  assert.equal(
    worker.messages.some((message) => message.kind === "response" && message.id === 3),
    false,
  );
});

test("session dispatch rejects prototype and lifecycle methods", async () => {
  const worker = runtime(
    class {
      cancel() {}
      free() {}
    },
  );
  await worker.start();
  for (const method of ["constructor", "__proto__", "cancel", "free", "toString"]) {
    await assert.rejects(worker.request("session", [method]), /Unknown WASM session method/);
  }
  assert.equal(worker.host().length, 0);
  worker.dispose();
});

test("serialized errors tolerate cause cycles", () => {
  const error = Object.assign(new Error("Transport failed"), { code: "transport" });
  error.cause = error;
  const serialized = serializeError(error);
  assert.equal(serialized.code, "transport");
  assert.equal(serialized.cause.message, "Error cause omitted");
  assert.equal(deserializeError(serialized).code, "transport");
});
