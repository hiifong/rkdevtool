// Exercises the generated WASM against browser-shaped IO without USB hardware.
// Build first: npm run build:wasm
import "../../../scripts/register-typescript.mjs";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import assert from "node:assert/strict";
import init, { WebSession, inspectFirmware } from "../../../apps/web/public/wasm/rkdevtool_wasm.js";

const { createBrowserClient } = await import("../../../apps/web/src/client.ts");
const { BrowserResources } = await import("../../../apps/web/src/resources.ts");
const { BrowserUsbBridge } = await import("../../../apps/web/src/usb.ts");

await init({
  module_or_path: await readFile(
    new URL("../../../apps/web/public/wasm/rkdevtool_wasm_bg.wasm", import.meta.url),
  ),
});

class DeviceBridge {
  storage = 1;
  sectors = 65536;
  commands = [];
  wireCommands = [];
  capabilities = Uint8Array.of(1, 0, 0, 0, 0, 0, 0, 0);
  maskrom = true;
  secureMode = false;
  serialLog = new Uint8Array(65536);
  usb3Connected = false;
  usb3Tag = null;
  writes = [];
  content = new Map();
  pending = null;
  phase = "command";
  shortRead = false;
  waitRead = null;
  async writeBulk(bytes) {
    if (this.phase === "write") {
      assert.equal(bytes.length, this.pending.length);
      this.writes.push({ address: this.pending.address, bytes: bytes.slice() });
      this.content.set(this.pending.address, bytes.slice());
      this.phase = "status";
      return;
    }
    assert.equal(new TextDecoder().decode(bytes.slice(0, 4)), "USBC");
    this.wireCommands.push(bytes.slice());
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    this.pending = {
      tag: bytes.slice(4, 8),
      length: view.getUint32(8, true),
      command: bytes[15],
      address: view.getUint32(17),
      opcode: bytes[16],
    };
    this.commands.push(this.pending.command);
    if (this.pending.command === 0x2a) this.storage = this.pending.address;
    this.phase =
      this.pending.command === 0x28
        ? "read"
        : this.pending.length
          ? bytes[12] === 0x80
            ? "read"
            : "write"
          : "status";
  }
  async readBulk(length) {
    if (this.waitRead) await this.waitRead;
    if (this.shortRead) {
      this.shortRead = false;
      return new Uint8Array(Math.max(0, length - 1));
    }
    const result = new Uint8Array(length);
    if (this.phase === "status") {
      assert.equal(length, 13);
      result.set(new TextEncoder().encode("USBS"));
      result.set(this.pending.tag, 4);
      if (this.pending.command === 0x24 && this.secureMode) result[12] = 1;
      this.phase = "command";
      return result;
    }
    assert.equal(this.phase, "read");
    assert.equal(length, this.pending.command === 0x28 ? 65536 : this.pending.length);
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
        result.set(this.capabilities);
        break;
      case 0x28:
        result.set(this.serialLog);
        break;
      case 0x1b:
        result.set([0x36, 0x36, 0x35, 0x33]);
        break;
      case 0x14:
        for (const { address, bytes } of this.writes) {
          const offset = (address - this.pending.address) * 512;
          if (offset < length && offset + bytes.length > 0) {
            result.set(bytes.subarray(Math.max(-offset, 0), length - offset), Math.max(offset, 0));
          }
        }
        break;
      default:
        throw new Error(`Unhandled mock data command ${this.pending.command}`);
    }
    this.phase = "status";
    return result;
  }
  async writeControl() {
    throw new Error("Loader is not used by these mock tests");
  }
  async reconnect() {}
  async sleep() {}
  async isMaskrom() {
    return this.maskrom;
  }
  async switchUsb3Reconnect(tag) {
    this.usb3Tag = tag;
    return this.usb3Connected;
  }
}

test("WASM secure-mode decodes the status-only query and checks Maskrom before USB", async () => {
  const bridge = new DeviceBridge();
  bridge.capabilities[0] |= 0x80;
  const session = new WebSession(bridge, "board-a", () => {});
  assert.deepEqual(await session.query("secure_mode"), { secure_mode: false });
  bridge.secureMode = true;
  assert.deepEqual(await session.query("secure_mode"), { secure_mode: true });
  const query = bridge.wireCommands.find((command) => command[15] === 0x24);
  assert.deepEqual([...query.slice(8, 12)], [0, 0, 0, 0]);
  assert.deepEqual([...query.slice(15, 25)], [0x24, 2, 0, 0, 0, 0, 0, 0, 0, 0]);
  const count = bridge.commands.length;
  bridge.maskrom = false;
  await assert.rejects(session.query("secure_mode"), (error) => error.code === "unsupported");
  assert.equal(bridge.commands.length, count);
});

test("WASM clears the serial with the official vendor item and exports raw log bytes", async () => {
  const bridge = new DeviceBridge();
  bridge.capabilities[0] |= 0x20;
  const session = new WebSession(bridge, "board-a", () => {});
  assert.deepEqual(await session.clearSerial(), { serial_cleared: true });
  assert.equal(bridge.writes.length, 1);
  assert.equal(bridge.writes[0].address, 0xfff00001);
  const expected = new Uint8Array(512);
  expected[0] = 1;
  assert.deepEqual(bridge.writes[0].bytes, expected);
  const raw = Uint8Array.of(0xff, 0, 0x41, 0x0a);
  bridge.serialLog.set(new TextEncoder().encode("DEBU"));
  new DataView(bridge.serialLog.buffer).setUint32(4, raw.length + 8, true);
  bridge.serialLog.set(raw, 8);
  const chunks = [];
  const result = await session.exportSerialLog({
    async write(bytes) {
      chunks.push(bytes.slice());
    },
  });
  assert.deepEqual(result, { bytes_exported: raw.length });
  assert.deepEqual(chunks, [raw]);
  const command = bridge.wireCommands.find((command) => command[15] === 0x28);
  assert.deepEqual([...command.slice(8, 12)], [0, 0, 0, 0]);
  assert.deepEqual([...command.slice(15, 25)], [0x28, 0, 0, 0, 0, 0, 0, 0, 0x80, 0]);
  new DataView(bridge.serialLog.buffer).setUint32(4, 65537, true);
  await assert.rejects(
    session.exportSerialLog({
      async write() {
        assert.fail("invalid log must not reach sink");
      },
    }),
    (error) => error.code === "invalid_input",
  );
});

test("WASM USB3 uses its dedicated command and never invents negotiated speed", async () => {
  const bridge = new DeviceBridge();
  bridge.capabilities[1] |= 0x10;
  const session = new WebSession(bridge, "board-a", () => {});
  let result = await session.switchUsb3();
  assert.equal(result.usb3_requested, true);
  assert.equal(result.reconnect_required, true);
  assert.equal("usb3_ready" in result, false);
  assert.match(bridge.usb3Tag, /^[0-9A-F]{8}$/);
  assert.equal(result.reconnect_tag, bridge.usb3Tag);
  const command = bridge.wireCommands.find((command) => command[15] === 0xbb);
  assert.equal(new TextDecoder().decode(command.slice(16, 24)), bridge.usb3Tag);
  assert.equal(bridge.commands.includes(0x2a), false);
  assert.equal(bridge.commands.includes(0xff), false);
  bridge.usb3Connected = true;
  result = await session.switchUsb3();
  assert.equal(result.reconnect_required, false);
  assert.equal("usb3_ready" in result, false);
});

function ramLoader() {
  const bytes = new Uint8Array(228);
  const view = new DataView(bytes.buffer);
  bytes.set(new TextEncoder().encode("BOOT"));
  view.setUint16(4, 102, true);
  for (const [index, table] of [25, 31].entries()) {
    const offset = 102 + index * 57;
    bytes[table] = 1;
    view.setUint32(table + 1, offset, true);
    bytes[table + 5] = 57;
    bytes[offset] = 57;
    view.setUint32(offset + 45, 216 + index * 4, true);
    view.setUint32(offset + 49, 4, true);
  }
  // Independently calculated Rockchip CRC for this 224-byte BOOT fixture.
  view.setUint32(224, 0xe8ec4257, true);
  return new File([bytes], "MiniLoaderAll.bin");
}

// Only USB descriptors and transfers are simulated. Client lifecycle, the USB
// bridge, generated WASM and the Rust RockUSB protocol run without substitutes.
function reenumeratingLoader() {
  const protocol = new DeviceBridge();
  const resources = new BrowserResources();
  const controls = [];
  const events = [];
  const logs = [];
  const timeline = [];
  const listeners = new Map();
  let authorized;
  let chosen;
  let pickerCalls = 0;

  function usbDevice(productName, bulk, serialNumber) {
    const alternate = {
      alternateSetting: 0,
      interfaceClass: 0xff,
      endpoints: bulk
        ? [
            { endpointNumber: 1, direction: "in", type: "bulk", packetSize: 512 },
            { endpointNumber: 2, direction: "out", type: "bulk", packetSize: 512 },
          ]
        : [],
    };
    const configuration = {
      configurationValue: 1,
      interfaces: [{ interfaceNumber: 0, alternate, alternates: [alternate] }],
    };
    const device = {
      vendorId: 0x2207,
      productId: 0x350f,
      productName,
      serialNumber,
      usbVersionSubminor: 0,
      opened: false,
      configuration,
      configurations: [configuration],
      async open() {
        device.opened = true;
        timeline.push(`open:${productName}`);
      },
      async close() {
        device.opened = false;
      },
      async selectConfiguration() {},
      async claimInterface() {},
      async releaseInterface() {},
      async selectAlternateInterface() {},
      async controlTransferOut(setup, bytes) {
        controls.push({ device, setup, bytes: bytes.slice() });
        timeline.push(`control:${setup.index.toString(16)}`);
        if (setup.index === 0x472) authorized = [loader];
        return { status: "ok", bytesWritten: bytes.byteLength };
      },
      async transferOut(endpoint, bytes) {
        assert.equal(bulk, true);
        assert.equal(endpoint, 2);
        await protocol.writeBulk(bytes);
        return { status: "ok", bytesWritten: bytes.byteLength };
      },
      async transferIn(endpoint, length) {
        assert.equal(endpoint, 1);
        assert.equal(
          length % 512,
          0,
          "the real USB bridge rounds small replies to packet boundaries",
        );
        const reply = await protocol.readBulk(
          protocol.phase === "status" ? 13 : protocol.pending.length,
        );
        return {
          status: "ok",
          data: new DataView(reply.buffer, reply.byteOffset, reply.byteLength),
        };
      },
    };
    return device;
  }

  const maskrom = usbDevice("Maskrom", false, "rockchip");
  const loader = usbDevice("USB-MSC", true, "rockchip");
  authorized = [maskrom];
  chosen = maskrom;
  const usb = {
    async getDevices() {
      timeline.push(`enumerate:${authorized[0].productName}`);
      return authorized;
    },
    async requestDevice() {
      pickerCalls += 1;
      return chosen;
    },
    addEventListener(name, callback) {
      if (!listeners.has(name)) listeners.set(name, new Set());
      listeners.get(name).add(callback);
    },
    removeEventListener(name, callback) {
      listeners.get(name)?.delete(callback);
    },
  };
  const client = createBrowserClient(resources, {
    usb: () => usb,
    bridge: (manager, device, timing) => {
      const bridge = new BrowserUsbBridge(manager, device, timing);
      bridge.sleep = async () => {};
      return bridge;
    },
    wasm: async () => ({
      inspectFirmware,
      WebSession: class {
        constructor(bridge, id, onEvent) {
          return new WebSession(bridge, id, (event) => {
            events.push(event);
            timeline.push(`event:${event.stage}`);
            onEvent(event);
          });
        }
      },
    }),
    lock: (task) => task(),
  });
  const loaderPath = resources.addInput(ramLoader()).id;
  const bootPath = resources.addInput(new File([new Uint8Array(512)], "boot.img")).id;
  const row = (name, path) => ({ name, path, enabled: true, address: "0x4000", storage: "EMMC" });
  return {
    client,
    protocol,
    controls,
    events,
    logs,
    timeline,
    maskrom,
    loader,
    loaderPath,
    batch: { force_by_address: true, rows: [row("Loader", loaderPath), row("boot", bootPath)] },
    async connectInitial() {
      await client.onLog((event) => logs.push(event));
      await client.connect();
    },
    async selectLoader() {
      chosen = loader;
      await client.connect();
    },
    pickerCalls: () => pickerCalls,
  };
}

const request = {
  name: "boot",
  target: { kind: "lba", start_sector: 0x4000 },
  verify: true,
  reboot: false,
};
const image = () => new Blob([new Uint8Array(1024).fill(0x5a)]);

test("WASM builds primary and backup GPTs with the boot flag and firmware UUID", async () => {
  const bridge = new DeviceBridge();
  const session = new WebSession(bridge, "gpt", () => {});
  const bytes = new Uint8Array(6148);
  const view = new DataView(bytes.buffer);
  const enc = new TextEncoder();
  bytes.set(enc.encode("RKAF"));
  view.setUint32(4, 6144, true);
  view.setUint32(136, 2, true);
  const text =
    "TYPE:GPT\nCMDLINE:mtdparts=:0x100@0x4000(uboot),-@0x8000(boot:bootable:grow)\nuuid:boot=12345678-1234-5678-9000-112233445566\n";
  for (const [n, name, data, lba] of [
    [0, "parameter", enc.encode(text), 0],
    [1, "boot", new Uint8Array(512).fill(0x7a), 0x8000],
  ]) {
    const pos = 140 + n * 112,
      offset = (n + 1) * 2048;
    bytes.set(enc.encode(name), pos);
    bytes.set(enc.encode(name), pos + 32);
    for (const [at, value] of [
      [96, offset],
      [100, lba],
      [104, 1],
      [108, data.length],
    ])
      view.setUint32(pos + at, value, true);
    bytes.set(data, offset);
  }
  const blob = new Blob([bytes]);
  const plan = await session.prepareFirmware(blob, true, true);
  assert.equal(bridge.writes.length, 0);
  await session.executePlan(blob, plan.plan_id);
  const primary = bridge.content.get(0);
  const backup = bridge.content.get(bridge.sectors - 33);
  assert.deepEqual(primary.slice(1024), backup.slice(0, 16384));
  assert.equal(primary[0x4b0], 4);
  assert.equal(primary[1024 + 16 + 7] >> 4, 4);
  assert.equal(
    Buffer.from(primary.slice(0x490, 0x4a0)).toString("hex"),
    "78563412341278569000112233445566",
  );
  assert.equal(bridge.content.has(0x2000), false);
  session.free();
});

test("WASM resolves a new GPT on blank media, then checks the written table before boot", async () => {
  const bridge = new DeviceBridge();
  const session = new WebSession(bridge, "board-a", () => {});
  const parameter = new Blob(["TYPE:GPT\nCMDLINE:mtdparts=:-@0x8000(boot:bootable)\n"]);
  const named = (name) => ({ ...request, name, target: { kind: "partition", name } });
  const table = await session.prepareImage(parameter, named("parameter"));
  const boot = image();
  const row = { ...named("boot"), parameter_plan_id: table.plan_id };
  const plan = await session.prepareImage(boot, row);
  assert.equal(plan.summary.images[0].start_sector, 0x8000);
  assert.equal(bridge.writes.length, 0);
  await session.executePlan(parameter, table.plan_id);
  await assert.rejects(session.prepareImage(boot, row), (e) => e.code === "invalid_input");
  await session.executePlan(boot, plan.plan_id);
  assert.deepEqual(
    bridge.writes.map((w) => w.address),
    [0, bridge.sectors - 33, 0x8000],
  );
  session.free();
});

test("real WASM uses shared protocol and verifies a prepared image", async () => {
  const bridge = new DeviceBridge();
  const events = [];
  const session = new WebSession(bridge, "board-a", (event) => events.push(event));
  const blob = image();
  const plan = await session.prepareImage(blob, request);
  assert.equal(plan.summary.device_id, "board-a");
  assert.equal(bridge.writes.length, 0);
  const result = await session.executePlan(blob, plan.plan_id);
  assert.equal(result.verified, true);
  assert.equal(result.rebooted, false);
  assert.equal(bridge.writes.length, 1);
  assert.equal(bridge.writes[0].address, 0x4000);
  assert.equal(bridge.commands.includes(0xff), false);
  assert.ok(events.some((event) => event.stage === "write_partition"));
  await assert.rejects(
    session.executePlan(blob, plan.plan_id),
    (error) => error.code === "invalid_input",
  );
  session.free();
});

test("prepared WASM images remain valid throughout a batch lasting over fifteen minutes", async () => {
  const bridge = new DeviceBridge();
  const session = new WebSession(bridge, "board-a", () => {});
  const originalNow = Date.now;
  let now = originalNow();
  Date.now = () => now;
  try {
    const blob = image();
    const first = await session.prepareImage(blob, request);
    const second = await session.prepareImage(blob, {
      ...request,
      target: { kind: "lba", start_sector: 0x4100 },
    });
    await session.executePlan(blob, first.plan_id);
    now += 16 * 60 * 1000;
    // New preparations must not evict earlier plans from this active session.
    await session.prepareImage(blob, { ...request, target: { kind: "lba", start_sector: 0x4200 } });
    const result = await session.executePlan(blob, second.plan_id);
    assert.equal(result.verified, true);
    assert.deepEqual(
      bridge.writes.map((write) => write.address),
      [0x4000, 0x4100],
    );
    await assert.rejects(
      session.executePlan(blob, second.plan_id),
      (error) => error.code === "invalid_input",
    );
  } finally {
    Date.now = originalNow;
    session.free();
  }
});

test("session plans retain their capacity limit and can be explicitly released", async () => {
  const bridge = new DeviceBridge();
  const session = new WebSession(bridge, "board-a", () => {});
  try {
    const blob = image();
    for (let index = 0; index < 128; index++) await session.prepareImage(blob, request);
    await assert.rejects(
      session.prepareImage(blob, request),
      (error) => error.code === "invalid_input" && /Too many pending plans/.test(error.message),
    );
    assert.equal(bridge.writes.length, 0);
    session.forgetPlans();
    const plan = await session.prepareImage(blob, request);
    await session.executePlan(blob, plan.plan_id);
    assert.equal(bridge.writes.length, 1);
  } finally {
    session.free();
  }
});

test("content or storage changed after preparation is rejected without flash writes", async () => {
  const bridge = new DeviceBridge();
  const session = new WebSession(bridge, "board-a", () => {});
  const blob = image();
  let plan = await session.prepareImage(blob, request);
  await assert.rejects(
    session.executePlan(new Blob([new Uint8Array(1024).fill(0x22)]), plan.plan_id),
    (error) => error.code === "invalid_input",
  );
  plan = await session.prepareImage(blob, request);
  bridge.storage = 2;
  await assert.rejects(
    session.executePlan(blob, plan.plan_id),
    (error) => error.code === "invalid_input",
  );
  assert.equal(bridge.writes.length, 0);
  session.free();
});

test("short transfers fail visibly and a session remains reusable", async () => {
  const bridge = new DeviceBridge();
  const session = new WebSession(bridge, "board-a", () => {});
  bridge.shortRead = true;
  await assert.rejects(
    session.query("test"),
    (error) => error.code === "transport" && /Short WebUSB read/.test(error.message),
  );
  bridge.phase = "command";
  assert.equal((await session.query("test")).ready, true);
  session.free();
});

test("a real RAM Loader checkpoint survives WebUSB identity changes and explicit readonly reconnection", async () => {
  const f = reenumeratingLoader();
  await f.connectInitial();
  assert.equal((await f.client.listDevices()).devices[0].mode, "Maskrom");
  assert.deepEqual(f.protocol.commands, [], "a control-only Maskrom device cannot be bulk-probed");

  await assert.rejects(f.client.downloadBoot(f.loaderPath), { code: "reconnect_required" });
  assert.equal(await f.client.isToolBusy(), false);
  assert.deepEqual(
    f.controls.map((control) => control.setup.index),
    [0x471, 0x472],
  );
  assert.ok(f.controls.every((control) => control.device === f.maskrom));
  const transferred = f.events.filter((event) => event.stage === "loader_transferred");
  assert.equal(
    transferred.length,
    1,
    "the checkpoint must arrive through generated WASM before reconnect fails",
  );
  assert.equal(transferred[0].completed, 1);
  assert.equal(transferred[0].total, 1);
  assert.equal(transferred[0].message, "RAM Loader transfer completed; waiting for USB connection");
  const checkpoint = f.timeline.indexOf("event:loader_transferred");
  assert.ok(f.timeline.indexOf("control:472") < checkpoint);
  assert.ok(checkpoint < f.timeline.indexOf("enumerate:USB-MSC"));
  assert.equal(
    f.events.some((event) => event.stage === "loader_ready"),
    false,
  );
  assert.ok(f.logs.some((event) => /Loader was sent to RAM/.test(event.text)));
  assert.equal(
    f.logs.some((event) => event.level === "success"),
    false,
    "completed RAM transfers do not prove Loader readiness",
  );
  assert.deepEqual(
    f.protocol.commands,
    [],
    "an ambiguous re-enumeration must not claim or probe the replacement device",
  );

  await f.selectLoader();
  assert.equal(
    f.pickerCalls(),
    2,
    "only explicit selection grants authority to use the changed USB identity",
  );
  assert.deepEqual(
    f.protocol.commands,
    [0x1a],
    "Connect confirms Loader readiness using only FlashInfo",
  );
  const snapshot = await f.client.listDevices();
  assert.equal(snapshot.busy, false);
  assert.equal(
    snapshot.devices[0].mode,
    "Maskrom",
    "positive FlashInfo preserves the mode reported by bcdUSB",
  );
  assert.match(snapshot.devices[0].label, /USB-MSC : MASKROM/);
  assert.equal(f.loader.usbVersionSubminor, 0);

  await f.client.downloadBoot(f.loaderPath);
  assert.equal(await f.client.isToolBusy(), false);
  assert.equal(
    f.controls.length,
    2,
    "Download must never resend Maskrom requests to the running Loader",
  );
  assert.deepEqual(f.protocol.commands, [0x1a]);
  assert.deepEqual(f.protocol.writes, []);
  assert.ok(f.logs.some((event) => /not downloaded/.test(event.text)));
});

test("reconnecting a Loader after a failed real batch never resumes image writes automatically", async () => {
  const f = reenumeratingLoader();
  await f.connectInitial();
  await assert.rejects(f.client.downloadExecute(f.batch), { code: "reconnect_required" });
  assert.equal(await f.client.isToolBusy(), false);
  assert.equal(f.events.filter((event) => event.stage === "loader_transferred").length, 1);
  assert.deepEqual(f.protocol.commands, []);

  await f.selectLoader();
  await f.client.listDevices();
  assert.equal(await f.client.isToolBusy(), false);
  assert.deepEqual(
    f.protocol.commands,
    [0x1a],
    "selection may query readiness but must not resume a failed batch",
  );
  assert.deepEqual(f.protocol.writes, []);
  assert.equal(f.controls.length, 2);
  assert.equal(
    f.events.some((event) => event.stage === "write_partition" || event.stage === "reboot"),
    false,
  );
});

test("concurrent calls are rejected while cancellation remains callable", async () => {
  const bridge = new DeviceBridge();
  let release;
  bridge.waitRead = new Promise((resolve) => {
    release = resolve;
  });
  const session = new WebSession(bridge, "board-a", () => {});
  const running = session.query("test");
  await Promise.resolve();
  assert.equal(session.busy, true);
  await assert.rejects(session.query("test"), (error) => error.code === "device_busy");
  session.cancel();
  release();
  await running;
  bridge.waitRead = null;
  assert.equal(session.busy, false);
  // A new operation gets a fresh cancellation token.
  assert.equal((await session.query("test")).ready, true);
  session.free();
});

test("cancellation during image progress stops further blocks and never reboots", async () => {
  const bridge = new DeviceBridge();
  let session;
  session = new WebSession(bridge, "board-a", (event) => {
    if (event.stage === "write_partition" && event.completed > 0) session.cancel();
  });
  const blob = new Blob([new Uint8Array(3 * 65536).fill(0x66)]);
  const plan = await session.prepareImage(blob, { ...request, verify: false, reboot: true });
  await assert.rejects(
    session.executePlan(blob, plan.plan_id),
    (error) => error.code === "cancelled",
  );
  assert.equal(bridge.writes.length, 1);
  assert.equal(bridge.commands.includes(0xff), false);
  session.free();
});

test("5 GiB browser sources are indexed with bounded slices and 64-bit offsets", async () => {
  const rootfsLength = 5 * 1024 ** 3;
  const oemOffset = 2048 + rootfsLength;
  const size = oemOffset + 2048 + 4;
  const header = new Uint8Array(2048);
  const view = new DataView(header.buffer);
  header.set(new TextEncoder().encode("RKAF"));
  header.set(new TextEncoder().encode("RK3576"), 8);
  view.setUint32(4, size - 4, true);
  view.setUint32(136, 2, true);
  for (const [index, name, offset, length] of [
    [0, "rootfs.img", 2048, rootfsLength],
    [1, "oem.img", oemOffset, 512],
  ]) {
    const base = 140 + index * 112;
    header.set(new TextEncoder().encode(name), base);
    header.set(new TextEncoder().encode(name), base + 32);
    view.setUint32(base + 96, offset, true);
    view.setUint32(base + 100, 0x4000, true);
    view.setUint32(base + 104, Math.ceil(length / 2048), true);
    view.setUint32(base + 108, length, true);
  }
  const reads = [];
  const virtualBlob = {
    size,
    slice(start, end) {
      reads.push([start, end]);
      assert.ok(end - start <= 1024 * 1024);
      const data = new Uint8Array(end - start);
      if (start < header.length) data.set(header.slice(start, Math.min(end, header.length)));
      return { arrayBuffer: async () => data.buffer };
    },
  };
  const index = await inspectFirmware(virtualBlob);
  assert.equal(index.source_size, size);
  assert.equal(index.entries[0].source_length, rootfsLength);
  assert.equal(index.entries[1].source_offset, oemOffset);
  assert.ok(index.entries[1].source_offset > 2 ** 32);
  assert.ok(reads.reduce((total, [start, end]) => total + end - start, 0) < 4096);
});

test("invalid numeric browser ranges fail before protocol IO", async () => {
  const bridge = new DeviceBridge();
  const session = new WebSession(bridge, "board-a", () => {});
  for (const start of [
    -1,
    1.5,
    Number.NaN,
    Number.POSITIVE_INFINITY,
    Number.MAX_SAFE_INTEGER + 1,
  ]) {
    await assert.rejects(session.erase(start, 1), (error) => error.code === "invalid_input");
  }
  assert.equal(bridge.commands.length, 0);
  session.free();
});
