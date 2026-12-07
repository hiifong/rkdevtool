import "../../../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { MessageChannel } from "node:worker_threads";

const { createWorkerWasm } = await import("./worker-client.ts");
const turn = () => new Promise((resolve) => setImmediate(resolve));
const deferred = () => {
  let resolve;
  const promise = new Promise((done) => {
    resolve = done;
  });
  return { promise, resolve };
};

// The channel really clones Blob and detaches transferred ArrayBuffers. The
// controlled peer isolates browser capability routing from the Rust engine.
function harness(t, { automaticFree = true, initializationTimeout = 2000 } = {}) {
  const { port1, port2 } = new MessageChannel();
  const listeners = new Map();
  const received = [];
  const waiters = [];
  const sent = [];
  let terminated = 0;
  let failures = 0;
  const endpoint = {
    postMessage(message, transfer) {
      sent.push(message);
      port1.postMessage(message, transfer);
    },
    addEventListener(type, callback) {
      if (type === "message") port1.addEventListener(type, callback);
      else {
        if (!listeners.has(type)) listeners.set(type, new Set());
        listeners.get(type).add(callback);
      }
    },
    removeEventListener(type, callback) {
      if (type === "message") port1.removeEventListener(type, callback);
      else listeners.get(type)?.delete(callback);
    },
    terminate() {
      terminated += 1;
      port1.close();
      port2.close();
    },
  };
  const respond = (request, value) =>
    port2.postMessage({ kind: "response", id: request.id, ok: true, value });
  port1.start();
  port2.on("message", (message) => {
    if (
      message.kind === "request" &&
      ["init", "createSession", ...(automaticFree ? ["free"] : [])].includes(message.method)
    )
      respond(message);
    const index = waiters.findIndex((waiter) => waiter.matches(message));
    if (index >= 0) waiters.splice(index, 1)[0].resolve(message);
    else received.push(message);
  });
  t.after(() => {
    port1.close();
    port2.close();
  });
  function next(matches) {
    const index = received.findIndex(matches);
    if (index >= 0) return Promise.resolve(received.splice(index, 1)[0]);
    return new Promise((resolve) => waiters.push({ matches, resolve }));
  }
  return {
    ready: createWorkerWasm(endpoint, "https://example.test/nested/wasm/rkdevtool_wasm.js", {
      initializationTimeout,
      onFailure() {
        failures += 1;
      },
    }),
    next,
    request: (method) => next((message) => message.kind === "request" && message.method === method),
    hostReply: (id) => next((message) => message.kind === "host-response" && message.id === id),
    respond,
    send: (message, transfer) => port2.postMessage(message, transfer),
    fatal: (message) => {
      for (const callback of listeners.get("error") ?? [])
        callback({ message, preventDefault() {} });
    },
    sent,
    terminated: () => terminated,
    failures: () => failures,
  };
}

test("worker inspection clones a Blob capability without reading the whole file on the page", async (t) => {
  const h = harness(t);
  const wasm = await h.ready;
  const blob = new Blob([new Uint8Array(2 ** 20), new Uint8Array([1, 2, 3])]);
  blob.arrayBuffer = () => {
    throw new Error("The page must not materialize the file");
  };
  const result = wasm.inspectFirmware(blob);
  const request = await h.request("inspectFirmware");
  assert.ok(request.args[0] instanceof Blob);
  assert.equal(request.args[0].size, blob.size);
  assert.deepEqual([...new Uint8Array(await request.args[0].slice(-3).arrayBuffer())], [1, 2, 3]);
  h.respond(request, { source_size: blob.size });
  assert.equal((await result).source_size, blob.size);
});

test("cancelling during asynchronous session creation prevents a queued operation from starting", async (t) => {
  const h = harness(t);
  const wasm = await h.ready;
  const session = new wasm.WebSession({}, "board-a", () => {});
  const query = session.query("flash_info");
  session.cancel();
  await assert.rejects(query, (error) => error.code === "cancelled");
  assert.equal(
    h.sent.filter((message) => message.kind === "request" && message.method === "session").length,
    0,
  );
  await session.free();
});

test("worker Loader checkpoint arrives before reconnect rejection and keeps error classification", async (t) => {
  const h = harness(t);
  const wasm = await h.ready;
  const sequence = [];
  const session = new wasm.WebSession({}, "board-a", (event) => sequence.push(event.stage));
  const outcome = session.downloadLoader(new Blob([new Uint8Array(4)])).catch((error) => {
    sequence.push("rejected");
    return error;
  });
  const request = await h.request("session");
  h.send({
    kind: "event",
    sessionId: request.sessionId,
    event: { stage: "loader_transferred", completed: 1, total: 1 },
  });
  h.send({
    kind: "response",
    id: request.id,
    ok: false,
    error: {
      name: "Error",
      code: "reconnect_required",
      message: "Authorize Loader",
      cause: { name: "NetworkError", message: "Disconnected" },
    },
  });
  const error = await outcome;
  assert.deepEqual(sequence, ["loader_transferred", "rejected"]);
  assert.equal(error.code, "reconnect_required");
  assert.equal(error.cause.name, "NetworkError");
  await session.free();
});

test("worker USB broker exposes only fixed capabilities and transfers an owned logical read", async (t) => {
  const h = harness(t);
  const wasm = await h.ready;
  const backing = new Uint8Array([9, 1, 2, 9]);
  let forbidden = 0;
  const session = new wasm.WebSession(
    {
      async readBulk(length) {
        assert.equal(length, 2);
        return backing.subarray(1, 3);
      },
      async isMaskrom() {
        return true;
      },
      close() {
        forbidden += 1;
      },
    },
    "board-a",
    () => {},
  );
  const created = await h.request("createSession");
  h.send({
    kind: "host-request",
    id: 901,
    sessionId: created.sessionId,
    method: "close",
    args: [],
  });
  assert.equal((await h.hostReply(901)).ok, false);
  assert.equal(forbidden, 0);
  h.send({
    kind: "host-request",
    id: 902,
    sessionId: created.sessionId,
    method: "readBulk",
    args: [2],
  });
  const reply = await h.hostReply(902);
  assert.equal(reply.ok, true);
  assert.deepEqual([...reply.value], [1, 2]);
  assert.equal(reply.value.buffer.byteLength, 2);
  assert.deepEqual([...backing], [9, 1, 2, 9]);
  h.send({
    kind: "host-request",
    id: 903,
    sessionId: created.sessionId,
    method: "isMaskrom",
    args: [],
  });
  const modeReply = await h.hostReply(903);
  assert.equal(modeReply.ok, true);
  assert.equal(modeReply.value, true);
  await session.free();
});

test("worker exports route each sink by operation and session and acknowledge disk backpressure", async (t) => {
  const h = harness(t);
  const wasm = await h.ready;
  const gate = deferred();
  const writesA = [],
    writesB = [];
  const a = new wasm.WebSession({}, "board-a", () => {});
  const b = new wasm.WebSession({}, "board-b", () => {});
  const taskA = a.exportImage(
    {
      async write(bytes) {
        writesA.push([...bytes]);
        await gate.promise;
      },
    },
    0,
    1,
  );
  const requestA = await h.request("session");
  const taskB = b.exportSerialLog({
    async write(bytes) {
      writesB.push([...bytes]);
    },
  });
  const requestB = await h.request("session");
  h.send({
    kind: "host-request",
    id: 910,
    sessionId: requestB.sessionId,
    operationId: requestA.id,
    method: "sinkWrite",
    args: [new Uint8Array([3])],
  });
  assert.equal((await h.hostReply(910)).ok, false);
  h.send({
    kind: "host-request",
    id: 911,
    sessionId: requestA.sessionId,
    operationId: requestA.id,
    method: "sinkWrite",
    args: [new Uint8Array([1])],
  });
  h.send({
    kind: "host-request",
    id: 912,
    sessionId: requestB.sessionId,
    operationId: requestB.id,
    method: "sinkWrite",
    args: [new Uint8Array([2])],
  });
  assert.equal((await h.hostReply(912)).ok, true);
  assert.deepEqual(writesA, [[1]]);
  assert.deepEqual(writesB, [[2]]);
  assert.equal(
    h.sent.some((message) => message.kind === "host-response" && message.id === 911),
    false,
  );
  gate.resolve();
  assert.equal((await h.hostReply(911)).ok, true);
  h.respond(requestA);
  h.respond(requestB);
  await Promise.all([taskA, taskB]);
  h.send({
    kind: "host-request",
    id: 913,
    sessionId: requestA.sessionId,
    operationId: requestA.id,
    method: "sinkWrite",
    args: [new Uint8Array([4])],
  });
  assert.equal((await h.hostReply(913)).ok, false);
  await Promise.all([a.free(), b.free()]);
});

test("worker USB3 reconnect forwards the exact marker and returns only authorized identity readiness", async (t) => {
  const h = harness(t);
  const wasm = await h.ready;
  const tags = [];
  const session = new wasm.WebSession(
    {
      async switchUsb3Reconnect(tag) {
        tags.push(tag);
        return false;
      },
    },
    "board-a",
    () => {},
  );
  const switching = session.switchUsb3();
  const request = await h.request("session");
  assert.deepEqual(request.args, ["switchUsb3"]);
  h.send({
    kind: "host-request",
    id: 914,
    sessionId: request.sessionId,
    method: "switchUsb3Reconnect",
    args: ["a1b2c3d4"],
  });
  const reply = await h.hostReply(914);
  assert.equal(reply.ok, true);
  assert.equal(reply.value, false);
  assert.deepEqual(tags, ["a1b2c3d4"]);
  h.respond(request, { usb3_requested: true, reconnect_required: true, reconnect_tag: "a1b2c3d4" });
  assert.equal((await switching).reconnect_required, true);
  await session.free();
});

test("cancel reaches the Worker while a call is pending; free keeps capabilities until its acknowledgment", async (t) => {
  const h = harness(t, { automaticFree: false });
  const wasm = await h.ready;
  const events = [],
    writes = [];
  const session = new wasm.WebSession(
    {
      async writeBulk(bytes) {
        writes.push([...bytes]);
      },
    },
    "board-a",
    (event) => events.push(event.stage),
  );
  const running = session.query("flash_info");
  const request = await h.request("session");
  session.cancel();
  assert.equal((await h.next((message) => message.kind === "cancel")).sessionId, request.sessionId);
  let freed = false;
  const release = session.free().then(() => {
    freed = true;
  });
  const free = await h.request("free");
  await assert.rejects(session.query("chip_info"), /closed/);
  assert.equal(freed, false);
  h.send({
    kind: "host-request",
    id: 920,
    sessionId: request.sessionId,
    method: "writeBulk",
    args: [new Uint8Array([1])],
  });
  assert.equal((await h.hostReply(920)).ok, true);
  h.send({ kind: "event", sessionId: request.sessionId, event: { stage: "cancelled" } });
  h.respond(request, { sectors: 1 });
  await running;
  h.respond(free);
  await release;
  assert.deepEqual(events, ["cancelled"]);
  assert.deepEqual(writes, [[1]]);
  h.send({ kind: "event", sessionId: request.sessionId, event: { stage: "late" } });
  h.send({
    kind: "host-request",
    id: 921,
    sessionId: request.sessionId,
    method: "writeBulk",
    args: [new Uint8Array([2])],
  });
  assert.equal((await h.hostReply(921)).ok, false);
  assert.deepEqual(events, ["cancelled"]);
  assert.deepEqual(writes, [[1]]);
});

test("worker failure rejects every pending call without replay and ignores late host completion", async (t) => {
  const h = harness(t);
  const wasm = await h.ready;
  const gate = deferred();
  let writes = 0;
  const session = new wasm.WebSession(
    {
      async writeBulk() {
        writes += 1;
        await gate.promise;
      },
    },
    "board-a",
    () => {},
  );
  const query = session.query("chip_info").catch((error) => error);
  const request = await h.request("session");
  const inspect = wasm.inspectFirmware(new Blob(["RKAF"])).catch((error) => error);
  await h.request("inspectFirmware");
  h.send({
    kind: "host-request",
    id: 930,
    sessionId: request.sessionId,
    method: "writeBulk",
    args: [new Uint8Array([1])],
  });
  while (!writes) await turn();
  h.fatal("Worker crashed");
  assert.equal((await query).message, "Worker crashed");
  assert.equal((await inspect).message, "Worker crashed");
  await assert.rejects(session.free(), /Worker crashed/);
  await assert.rejects(wasm.inspectFirmware(new Blob()), /Worker crashed/);
  gate.resolve();
  await turn();
  assert.equal(writes, 1);
  assert.equal(h.terminated(), 1);
  assert.equal(h.failures(), 1);
  assert.equal(
    h.sent.some((message) => message.kind === "host-response" && message.id === 930),
    false,
  );
});
