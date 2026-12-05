import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { Worker, threadId } from "node:worker_threads";

const { createWorkerWasm } = await import("../apps/web/src/worker-client.ts");
const moduleUrl = new URL("../apps/web/public/wasm/rkdevtool_wasm.js", import.meta.url);
const generated =
  existsSync(moduleUrl) &&
  existsSync(new URL("../apps/web/public/wasm/rkdevtool_wasm_bg.wasm", import.meta.url));

function startWorker(t) {
  const worker = new Worker(new URL("./fixtures/wasm-worker.mjs", import.meta.url));
  const listeners = new Map();
  const observations = [];
  worker.on("message", (message) => {
    if (message.kind === "test-observation") observations.push(message);
  });
  const endpoint = {
    postMessage(message, transfer) {
      worker.postMessage(message, transfer);
    },
    addEventListener(type, listener) {
      const adapted =
        type === "error"
          ? (error) => listener({ message: error.message, preventDefault() {} })
          : (data) => listener({ data });
      listeners.set(listener, adapted);
      worker.on(type, adapted);
    },
    removeEventListener(type, listener) {
      worker.off(type, listeners.get(listener));
      listeners.delete(listener);
    },
    terminate() {
      void worker.terminate();
    },
  };
  t.after(async () => {
    await worker.terminate();
  });
  return { observations, ready: createWorkerWasm(endpoint, moduleUrl.href) };
}

// These bytes emulate RockUSB device replies, not the engine. Command wrappers,
// Rust parsing/preflight/hashing, writes, readback and progress cross a real
// Worker thread and the production main-thread RPC broker.
class MemoryBoard {
  storage = 1;
  sectors = 65536;
  commands = [];
  writes = [];
  content = new Map();
  pending;
  phase = "command";
  async writeBulk(bytes) {
    if (this.phase === "write") {
      assert.equal(bytes.length, this.pending.length);
      this.writes.push({ address: this.pending.address, bytes: bytes.slice() });
      this.content.set(this.pending.address, bytes.slice());
      this.phase = "status";
      return;
    }
    assert.equal(new TextDecoder().decode(bytes.subarray(0, 4)), "USBC");
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    this.pending = {
      tag: bytes.slice(4, 8),
      length: view.getUint32(8, true),
      command: bytes[15],
      address: view.getUint32(17),
    };
    this.commands.push(this.pending.command);
    this.phase = this.pending.length ? (bytes[12] === 0x80 ? "read" : "write") : "status";
  }
  async readBulk(length) {
    const result = new Uint8Array(length);
    if (this.phase === "status") {
      assert.equal(length, 13);
      result.set(new TextEncoder().encode("USBS"));
      result.set(this.pending.tag, 4);
      this.phase = "command";
      return result;
    }
    assert.equal(this.phase, "read");
    assert.equal(length, this.pending.length);
    const view = new DataView(result.buffer);
    switch (this.pending.command) {
      case 0x1a:
        view.setUint32(0, this.sectors, true);
        view.setUint16(4, 256, true);
        break;
      case 0x2b:
        view.setUint32(0, 1 << this.storage, true);
        break;
      case 0x01:
        result.set(new TextEncoder().encode("EMMC\0"));
        break;
      case 0xaa:
        result[0] = 1;
        break;
      case 0x14:
        result.set(this.content.get(this.pending.address) ?? new Uint8Array(length));
        break;
      default:
        throw new Error(`Unhandled mock data command ${this.pending.command.toString(16)}`);
    }
    this.phase = "status";
    return result;
  }
  async writeControl() {
    throw new Error("This test must not download a RAM Loader");
  }
  async reconnect() {
    throw new Error("This test must not reconnect a real board");
  }
  async sleep() {}
}

test(
  "actual WASM in a dedicated thread inspects a cloned RKAF File",
  { skip: !generated, timeout: 20_000 },
  async (t) => {
    const worker = startWorker(t);
    const wasm = await worker.ready;
    const bytes = new Uint8Array(2052);
    bytes.set(new TextEncoder().encode("RKAF"));
    bytes.set(new TextEncoder().encode("RK3576"), 8);
    new DataView(bytes.buffer).setUint32(132, 0x010203, true);
    const file = new File([bytes], "update.img");
    file.arrayBuffer = () => {
      throw new Error("The main thread must not read the complete file");
    };
    const index = await wasm.inspectFirmware(file);
    assert.equal(index.info.format, "RKAF");
    assert.equal(index.info.chip_family, "RK3576");
    assert.equal(index.info.firmware_version, "1.2.3");
    assert.equal(index.source_size, bytes.length);
    assert.equal(worker.observations.length, 1);
    assert.equal(worker.observations[0].isMainThread, false);
    assert.notEqual(worker.observations[0].threadId, threadId);
    assert.equal(worker.observations[0].blob, true);
    assert.equal(worker.observations[0].size, file.size);
  },
);

test(
  "actual Worker WASM queries and verifies a prepared image through the browser RPC broker",
  { skip: !generated, timeout: 20_000 },
  async (t) => {
    const worker = startWorker(t);
    const wasm = await worker.ready;
    const board = new MemoryBoard();
    const events = [];
    const session = new wasm.WebSession(board, "board-a", (event) => events.push(event));
    try {
      assert.equal((await session.query("test")).ready, true);
      assert.equal((await session.query("flash_info")).sectors, board.sectors);
      const bytes = new Uint8Array(1024).fill(0x5a);
      const file = new File([bytes], "boot.img");
      file.arrayBuffer = () => {
        throw new Error("The main thread must not materialize the image");
      };
      const plan = await session.prepareImage(file, {
        name: "boot",
        target: { kind: "lba", start_sector: 0x4000 },
        verify: true,
        reboot: false,
      });
      assert.equal(plan.summary.device_id, "board-a");
      assert.equal(board.writes.length, 0, "preflight must not persist anything");
      const result = await session.executePlan(file, plan.plan_id);
      assert.equal(result.verified, true);
      assert.equal(result.rebooted, false);
      assert.equal(board.writes.length, 1);
      assert.equal(board.writes[0].address, 0x4000);
      assert.deepEqual(board.writes[0].bytes, bytes);
      assert.equal(
        board.commands.includes(0x14),
        true,
        "verification must read the persisted bytes through RPC",
      );
      assert.equal(board.commands.includes(0xff), false, "no reboot was requested");
      assert.ok(
        events.some(
          (event) => event.stage === "write_partition" && event.completed === event.total,
        ),
      );
      assert.ok(
        events.some(
          (event) => event.stage === "verify_partition" && event.completed === event.total,
        ),
      );
      await assert.rejects(session.executePlan(file, plan.plan_id), { code: "invalid_input" });
      assert.equal(board.writes.length, 1, "a consumed plan cannot repeat a write");
    } finally {
      await session.free();
    }
    await assert.rejects(session.query("test"), /closed/);
  },
);
