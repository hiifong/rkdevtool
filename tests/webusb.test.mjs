import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
const {
  BrowserUsbBridge,
  deviceSerial,
  hasRockusbBulkInterface,
  isRockusbDevice,
  requestRockchipDevice,
} = await import("../apps/web/src/usb.ts");

function device(serialNumber) {
  const calls = [];
  const alternate = {
    alternateSetting: 0,
    interfaceClass: 0xff,
    endpoints: [
      { endpointNumber: 1, direction: "out", type: "bulk", packetSize: 512 },
      { endpointNumber: 2, direction: "in", type: "bulk", packetSize: 512 },
    ],
  };
  const configuration = {
    configurationValue: 1,
    interfaces: [{ interfaceNumber: 0, alternate, alternates: [alternate] }],
  };
  const value = {
    vendorId: 0x2207,
    productId: 0x350b,
    serialNumber,
    opened: false,
    configuration,
    configurations: [configuration],
    async open() {
      calls.push("open");
      value.opened = true;
    },
    async close() {
      calls.push("close");
      value.opened = false;
    },
    async selectConfiguration() {},
    async selectAlternateInterface() {},
    async claimInterface(number) {
      calls.push(["claim", number]);
    },
    async releaseInterface(number) {
      calls.push(["release", number]);
    },
    async transferOut(endpoint, data) {
      calls.push(["out", endpoint]);
      return { status: "ok", bytesWritten: data.byteLength };
    },
    async transferIn(endpoint, length) {
      calls.push(["in", endpoint, length]);
      return { status: "ok", data: new DataView(new ArrayBuffer(length)) };
    },
    async controlTransferOut(setup, data) {
      calls.push(["control", setup]);
      return { status: "ok", bytesWritten: data.byteLength };
    },
  };
  return { value, calls };
}
function usb(initial) {
  let devices = initial;
  const handlers = new Set();
  return {
    manager: {
      getDevices: async () => devices,
      addEventListener: (_event, handler) => handlers.add(handler),
      removeEventListener: (_event, handler) => handlers.delete(handler),
    },
    change: (value) => {
      devices = value;
    },
    handlers,
  };
}

function deferred() {
  let resolve;
  const promise = new Promise((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

test("WebUSB bridge claims endpoints, preserves control setup, and releases its interface", async () => {
  const d = device();
  const u = usb([d.value]);
  const bridge = new BrowserUsbBridge(u.manager, d.value);
  await bridge.open();
  await bridge.writeControl(0x40, 0xc, 0, 0x471, new Uint8Array(8));
  await bridge.writeBulk(new Uint8Array(31));
  assert.equal((await bridge.readBulk(13)).byteLength, 13);
  assert.deepEqual(d.calls.find((call) => call[0] === "control")[1], {
    requestType: "vendor",
    recipient: "device",
    request: 0xc,
    value: 0,
    index: 0x471,
  });
  await bridge.close();
  assert.equal(d.value.opened, false);
  assert.equal(u.handlers.size, 0);
});

test("USB3 reconnect requires the exact marker, VID, PID and mode without a picker or old-object fallback", async () => {
  const original = device("original");
  const exact = device("a1b2c3d4");
  const wrongPid = device("a1b2c3d4");
  wrongPid.value.productId = 0x330c;
  const wrongMode = device("a1b2c3d4");
  wrongMode.value.usbVersionSubminor = 1;
  const u = usb([original.value, wrongPid.value, wrongMode.value]);
  const bridge = new BrowserUsbBridge(u.manager, original.value, {
    authorizationTimeout: 15,
    pollInterval: 1,
  });
  await bridge.open();
  assert.equal(await bridge.switchUsb3Reconnect("a1b2c3d4"), false);
  assert.equal(bridge.isConnected(), false);
  assert.equal(wrongPid.calls.includes("open"), false);
  assert.equal(wrongMode.calls.includes("open"), false);
  assert.equal(original.calls.filter((call) => call === "open").length, 1);
  u.change([original.value, wrongPid.value, wrongMode.value, exact.value]);
  assert.equal(await bridge.switchUsb3Reconnect("a1b2c3d4"), true);
  assert.equal(bridge.device, exact.value);
  assert.equal(bridge.isConnected(), true);
  assert.equal(exact.calls.includes("open"), true);
  await bridge.close();
});

test("USB3 reconnect rejects invalid markers and ambiguous authorized identities", async () => {
  const original = device();
  const u = usb([original.value]);
  const bridge = new BrowserUsbBridge(u.manager, original.value);
  await bridge.open();
  await assert.rejects(bridge.switchUsb3Reconnect("not-a-marker"), /Invalid USB3 reconnect marker/);
  assert.equal(original.value.opened, true);
  const a = device("a1b2c3d4");
  const b = device("a1b2c3d4");
  u.change([a.value, b.value]);
  await assert.rejects(bridge.switchUsb3Reconnect("a1b2c3d4"), { code: "reconnect_required" });
  assert.equal(a.calls.includes("open"), false);
  assert.equal(b.calls.includes("open"), false);
  await bridge.close();
});

test("mode queries use the current USB descriptor without opening or probing the Loader", async () => {
  const d = device();
  const bridge = new BrowserUsbBridge(usb([d.value]).manager, d.value);
  assert.equal(await bridge.isMaskrom(), true);
  d.value.usbVersionSubminor = 1;
  assert.equal(await bridge.isMaskrom(), false);
  assert.deepEqual(d.calls, []);
  await bridge.close();
});

test("a composite device uses its vendor RockUSB interface instead of mass storage", async () => {
  const d = device();
  const vendor = d.value.configuration.interfaces[0];
  vendor.interfaceNumber = 1;
  const massAlternate = {
    ...vendor.alternate,
    interfaceClass: 8,
    endpoints: vendor.alternate.endpoints.map((endpoint) => ({
      ...endpoint,
      endpointNumber: endpoint.endpointNumber + 2,
    })),
  };
  d.value.configuration.interfaces.unshift({
    interfaceNumber: 0,
    alternate: massAlternate,
    alternates: [massAlternate],
  });
  const bridge = new BrowserUsbBridge(usb([d.value]).manager, d.value);
  await bridge.open();
  await bridge.writeBulk(new Uint8Array(31));
  assert.deepEqual(
    d.calls.filter((call) => Array.isArray(call) && ["claim", "out"].includes(call[0])),
    [
      ["claim", 1],
      ["out", 1],
    ],
  );
  await bridge.close();
});

test("non-vendor bulk interfaces cannot be opened as RockUSB", async () => {
  const d = device();
  d.value.configuration.interfaces[0].alternate.interfaceClass = 8;
  assert.throws(
    () => new BrowserUsbBridge(usb([d.value]).manager, d.value),
    /No compatible RockUSB interface/,
  );
  assert.equal(
    d.calls.some((call) => Array.isArray(call) && call[0] === "claim"),
    false,
  );
  assert.equal(d.value.opened, false);
});

test("ADB and fastboot devices are rejected before opening or closing their USB handles", async () => {
  for (const interfaceProtocol of [0x01, 0x03]) {
    const d = device();
    Object.assign(d.value.configuration.interfaces[0].alternate, {
      interfaceSubclass: 0x42,
      interfaceProtocol,
    });
    d.value.opened = true;
    assert.equal(isRockusbDevice(d.value), false);
    assert.equal(hasRockusbBulkInterface(d.value), false);
    assert.throws(
      () => new BrowserUsbBridge(usb([d.value]).manager, d.value),
      /No compatible RockUSB/,
    );
    await assert.rejects(
      requestRockchipDevice({ requestDevice: async () => d.value }),
      /no compatible RockUSB/,
    );
    assert.equal(d.value.opened, true);
    assert.deepEqual(d.calls, []);
  }
});

test("composite Android devices select only the actual RockUSB interface", async () => {
  const d = device();
  const vendor = d.value.configuration.interfaces[0];
  vendor.interfaceNumber = 2;
  Object.assign(vendor.alternate, { interfaceSubclass: 6, interfaceProtocol: 5 });
  for (const [interfaceNumber, interfaceProtocol] of [
    [0, 1],
    [1, 3],
  ]) {
    const alternate = { ...vendor.alternate, interfaceSubclass: 0x42, interfaceProtocol };
    d.value.configuration.interfaces.unshift({
      interfaceNumber,
      alternate,
      alternates: [alternate],
    });
  }
  assert.equal(isRockusbDevice(d.value), true);
  const bridge = new BrowserUsbBridge(usb([d.value]).manager, d.value);
  await bridge.open();
  await bridge.writeBulk(new Uint8Array(31));
  assert.deepEqual(
    d.calls.filter((call) => Array.isArray(call) && call[0] === "claim"),
    [["claim", 2]],
  );
  await bridge.close();
});

test("ADB permission objects cannot match a Loader reconnect even when serials agree", async () => {
  const initial = device("same-board");
  const adb = device("same-board");
  Object.assign(adb.value.configuration.interfaces[0].alternate, {
    interfaceSubclass: 0x42,
    interfaceProtocol: 1,
  });
  const u = usb([initial.value]);
  const bridge = new BrowserUsbBridge(u.manager, initial.value, {
    reconnectTimeout: 10,
    pollInterval: 1,
  });
  await bridge.open();
  u.change([adb.value]);
  await assert.rejects(bridge.reconnect(), { code: "reconnect_required" });
  assert.deepEqual(adb.calls, []);
  await bridge.close();
});

test("control-only vendor Maskrom remains available without bulk endpoints", async () => {
  const d = device();
  d.value.configuration.interfaces[0].alternate.endpoints = [];
  const bridge = new BrowserUsbBridge(usb([d.value]).manager, d.value);
  await bridge.open();
  await bridge.writeControl(0x40, 0xc, 0, 0x471, new Uint8Array(8));
  await assert.rejects(bridge.writeBulk(new Uint8Array(31)), /RAM Loader is required/);
  await bridge.close();
});

test("short or stalled USB transfers fail without retrying a write", async () => {
  const d = device();
  const u = usb([d.value]);
  let written = 0;
  d.value.transferOut = async () => {
    written++;
    return { status: "ok", bytesWritten: 2 };
  };
  const bridge = new BrowserUsbBridge(u.manager, d.value);
  await bridge.open();
  await assert.rejects(bridge.writeBulk(new Uint8Array(31)), /Short USB write/);
  assert.equal(written, 1);
  d.value.transferIn = async () => ({ status: "ok", data: new DataView(new ArrayBuffer(12)) });
  await assert.rejects(bridge.readBulk(13), /Short USB read/);
  d.value.transferIn = async () => ({ status: "stall" });
  await assert.rejects(bridge.readBulk(13), /stall/);
  await bridge.close();
});

test("an unidentifiable Loader cannot switch to the only other authorized board", async () => {
  const a = device();
  const b = device();
  const u = usb([a.value]);
  const bridge = new BrowserUsbBridge(u.manager, a.value);
  await bridge.open();
  u.change([b.value]);
  await assert.rejects(bridge.reconnect(), (error) => {
    assert.match(error.message, /explicitly select/);
    assert.equal(error.code, "reconnect_required");
    return true;
  });
  assert.equal(bridge.isConnected(), false);
  assert.equal(b.calls.length, 0);
  await bridge.close();
});

test("the shared Rockchip serial cannot identify a re-enumerated board", async () => {
  for (const serial of ["rockchip", " ROCKCHIP "]) {
    const original = device(serial);
    const candidate = device(serial);
    const u = usb([original.value]);
    const bridge = new BrowserUsbBridge(u.manager, original.value);
    await bridge.open();
    u.change([candidate.value]);
    await assert.rejects(bridge.reconnect(), (error) => {
      assert.equal(error.code, "reconnect_required");
      assert.match(error.message, /explicitly select/);
      return true;
    });
    assert.equal(bridge.isConnected(), false);
    assert.equal(
      candidate.calls.length,
      0,
      "even one authorized device must not be selected from a vendor serial",
    );
    await bridge.close();
  }
  assert.equal(deviceSerial(device("  board-123  ").value), "board-123");
  assert.equal(deviceSerial(device(" ").value), undefined);
  assert.equal(deviceSerial(device().value), undefined);
});

test("bulk availability follows USB interface descriptors instead of product names", () => {
  const controlOnly = device().value;
  controlOnly.productName = "USB download gadget LOADER";
  controlOnly.configuration.interfaces[0].alternate.endpoints = [];
  assert.equal(hasRockusbBulkInterface(controlOnly), false);

  const massStorage = device().value;
  massStorage.productName = "Rockchip Loader";
  massStorage.configuration.interfaces[0].alternate.interfaceClass = 8;
  assert.equal(hasRockusbBulkInterface(massStorage), false);

  const validVendor = device().value;
  validVendor.productName = "MASKROM";
  assert.equal(hasRockusbBulkInterface(validVendor), true);
  validVendor.configuration = null;
  assert.equal(
    hasRockusbBulkInterface(validVendor),
    true,
    "unopened devices expose configurations before one is selected",
  );

  const missingInput = device().value;
  missingInput.configuration.interfaces[0].alternate.endpoints.pop();
  assert.equal(hasRockusbBulkInterface(missingInput), false);
  const ambiguous = device().value;
  ambiguous.configuration.interfaces[0].alternate.endpoints.push({
    endpointNumber: 3,
    direction: "in",
    type: "bulk",
    packetSize: 512,
  });
  assert.equal(hasRockusbBulkInterface(ambiguous), false);
});

test("Loader reconnect accepts a unique serial but rejects duplicate candidates", async () => {
  const a = device("board-123");
  const b = device("board-123");
  const c = device("board-123");
  const u = usb([a.value]);
  const bridge = new BrowserUsbBridge(u.manager, a.value);
  await bridge.open();
  u.change([b.value]);
  await bridge.reconnect();
  assert.equal(bridge.device, b.value);
  await bridge.close();
  const second = new BrowserUsbBridge(u.manager, a.value);
  await second.open();
  u.change([b.value, c.value]);
  await assert.rejects(second.reconnect(), (error) => {
    assert.match(error.message, /More than one/);
    assert.equal(error.code, "reconnect_required");
    return true;
  });
  assert.equal(second.isConnected(), false);
  assert.equal(c.calls.length, 0);
  await second.close();
});

test("a missing Loader reports reconnect required and stays disconnected after its deadline", async () => {
  const d = device("board-123");
  const u = usb([d.value]);
  const bridge = new BrowserUsbBridge(u.manager, d.value, {
    reconnectTimeout: 10,
    pollInterval: 1,
  });
  await bridge.open();
  u.change([]);
  await assert.rejects(bridge.reconnect(), { code: "reconnect_required" });
  assert.equal(bridge.isConnected(), false);
  await bridge.close();
});

test("an invisible Loader without a board serial releases the operation for explicit authorization", async () => {
  const d = device();
  const u = usb([d.value]);
  const bridge = new BrowserUsbBridge(u.manager, d.value, {
    reconnectTimeout: 5_000,
    authorizationTimeout: 10,
    pollInterval: 1,
  });
  await bridge.open();
  u.change([]); // A new USB identity is not returned until its permission is granted.
  const started = Date.now();
  await assert.rejects(bridge.reconnect(), { code: "reconnect_required" });
  assert.ok(
    Date.now() - started < 1_000,
    "lack of authorization must not hold the entire Loader deadline",
  );
  assert.equal(bridge.isConnected(), false);
  assert.equal(d.value.opened, false);
  assert.equal(d.calls.filter((call) => call === "open").length, 1);
  await bridge.close();
});

test("a brief enumeration gap can still recover the same authorized USB object without a serial", async () => {
  const d = device();
  const u = usb([d.value]);
  let scans = 0;
  u.manager.getDevices = async () => (++scans === 1 ? [] : [d.value]);
  const bridge = new BrowserUsbBridge(u.manager, d.value, {
    authorizationTimeout: 100,
    pollInterval: 1,
  });
  await bridge.open();
  await bridge.reconnect();
  assert.equal(bridge.device, d.value);
  assert.equal(bridge.isConnected(), true);
  assert.equal(scans, 2);
  assert.equal(d.calls.filter((call) => call === "open").length, 2);
  await bridge.close();
});

test("reconnect cannot treat the old control-only Maskrom interface as a ready Loader", async () => {
  const d = device();
  const u = usb([d.value]);
  d.value.configuration.interfaces[0].alternate.endpoints = [];
  const bridge = new BrowserUsbBridge(u.manager, d.value, {
    authorizationTimeout: 10,
    pollInterval: 1,
  });
  await bridge.open();
  await assert.rejects(bridge.reconnect(), { code: "reconnect_required" });
  assert.equal(bridge.isConnected(), false);
  assert.equal(d.calls.filter((call) => call === "open").length, 1);
  assert.equal(
    d.calls.some((call) => Array.isArray(call) && ["in", "out"].includes(call[0])),
    false,
  );
  await bridge.close();
});

test("a hung transfer closes its device before a subsequent operation can run", async () => {
  const d = device();
  const u = usb([d.value]);
  d.value.transferIn = () => new Promise(() => {});
  const bridge = new BrowserUsbBridge(u.manager, d.value, { transferTimeout: 5 });
  await bridge.open();
  await assert.rejects(bridge.readBulk(13), /timed out/);
  assert.equal(d.value.opened, false);
  await assert.rejects(bridge.writeBulk(new Uint8Array(31)), /disconnected/);
  await bridge.close();
});

test("Loader reconnect also bounds a hung interface claim", async () => {
  const a = device("a");
  const b = device("a");
  const u = usb([a.value]);
  const bridge = new BrowserUsbBridge(u.manager, a.value, { reconnectTimeout: 10 });
  await bridge.open();
  b.value.claimInterface = () => new Promise(() => {});
  u.change([b.value]);
  await assert.rejects(bridge.reconnect(), /timed out/);
  assert.equal(b.value.opened, false);
  await bridge.close();
});

test("timed-out transfers share a single asynchronous close and await its completion", async () => {
  const d = device();
  const u = usb([d.value]);
  const closing = deferred();
  let closes = 0;
  let writes = 0;
  d.value.close = async () => {
    closes++;
    if (closes > 1) throw new Error("state change in progress");
    await closing.promise;
    d.value.opened = false;
  };
  d.value.transferOut = () => {
    writes++;
    return new Promise(() => {});
  };
  const bridge = new BrowserUsbBridge(u.manager, d.value, {
    transferTimeout: 5,
    cleanupTimeout: 100,
  });
  await bridge.open();
  await assert.rejects(bridge.writeBulk(new Uint8Array(31)), /timed out/);
  assert.equal(d.value.opened, true);
  let cleanedUp = false;
  const cleanup = bridge.close().then(() => {
    cleanedUp = true;
  });
  await new Promise((resolve) => setTimeout(resolve, 1));
  assert.equal(cleanedUp, false, "cleanup must wait for the original pending close");
  assert.equal(closes, 1, "cleanup must not start a competing close");
  const next = new BrowserUsbBridge(u.manager, d.value, { cleanupTimeout: 100 });
  await assert.rejects(next.open(), /clos|reconnect|pending/i);
  assert.equal(d.calls.filter((call) => call === "open").length, 1);
  closing.resolve();
  await cleanup;
  assert.equal(d.value.opened, false);
  await next.close();
  assert.equal(closes, 1);
  assert.equal(writes, 1, "an interrupted USB command must never be replayed");
  // Once the outstanding close is confirmed, a fresh command must be usable
  // instead of leaving a healthy board permanently quarantined.
  d.value.transferOut = async (_endpoint, data) => {
    writes++;
    return { status: "ok", bytesWritten: data.byteLength };
  };
  const recovered = new BrowserUsbBridge(u.manager, d.value);
  await recovered.open();
  await recovered.writeBulk(new Uint8Array(31));
  assert.equal(d.calls.filter((call) => call === "open").length, 2);
  assert.equal(writes, 2);
  // A later completed session can perform its own independent close.
  d.value.close = async () => {
    closes++;
    d.value.opened = false;
  };
  await recovered.close();
});

test("an unconfirmed close is bounded and prevents a new bridge from reusing its device", async () => {
  const d = device();
  const u = usb([d.value]);
  let closes = 0;
  let writes = 0;
  d.value.close = () => {
    closes++;
    return new Promise(() => {});
  };
  d.value.transferOut = () => {
    writes++;
    return new Promise(() => {});
  };
  const bridge = new BrowserUsbBridge(u.manager, d.value, {
    transferTimeout: 5,
    cleanupTimeout: 10,
  });
  await bridge.open();
  await assert.rejects(bridge.writeBulk(new Uint8Array(31)), /timed out/);
  await assert.rejects(bridge.close(), /clos|cleanup|reconnect/i);
  const next = new BrowserUsbBridge(u.manager, d.value, { cleanupTimeout: 10 });
  await assert.rejects(next.open(), /clos|cleanup|reconnect/i);
  assert.equal(d.calls.filter((call) => call === "open").length, 1);
  await next.close().catch(() => {});
  assert.equal(closes, 1, "pending close must remain shared across bridge instances");
  assert.equal(writes, 1);
  assert.equal(u.handlers.size, 0);
});

test("a rejected close quarantines the device without retrying USB writes or cleanup", async () => {
  const d = device();
  const u = usb([d.value]);
  let closes = 0;
  let writes = 0;
  d.value.close = async () => {
    closes++;
    throw new Error("state change in progress");
  };
  d.value.transferOut = () => {
    writes++;
    return new Promise(() => {});
  };
  const bridge = new BrowserUsbBridge(u.manager, d.value, {
    transferTimeout: 5,
    cleanupTimeout: 10,
  });
  await bridge.open();
  await assert.rejects(bridge.writeBulk(new Uint8Array(31)), /timed out/);
  await assert.rejects(bridge.close(), /clos|cleanup|reconnect/i);
  const next = new BrowserUsbBridge(u.manager, d.value, { cleanupTimeout: 10 });
  await assert.rejects(next.open(), /clos|cleanup|reconnect/i);
  await next.close().catch(() => {});
  assert.equal(d.calls.filter((call) => call === "open").length, 1);
  assert.equal(closes, 1);
  assert.equal(writes, 1);
  assert.equal(u.handlers.size, 0);
});

test("a timed-out open cannot be reused by a later bridge while its close is pending", async () => {
  const d = device();
  const u = usb([d.value]);
  let opens = 0;
  let closes = 0;
  d.value.open = () => {
    opens++;
    return new Promise(() => {});
  };
  d.value.close = () => {
    closes++;
    return new Promise(() => {});
  };
  const bridge = new BrowserUsbBridge(u.manager, d.value, {
    transferTimeout: 5,
    cleanupTimeout: 10,
  });
  await assert.rejects(bridge.open(), /timed out/);
  await assert.rejects(bridge.close(), /clos|cleanup|reconnect/i);
  const next = new BrowserUsbBridge(u.manager, d.value, { transferTimeout: 5, cleanupTimeout: 10 });
  await assert.rejects(next.open(), /clos|cleanup|reconnect/i);
  await next.close().catch(() => {});
  assert.equal(opens, 1);
  assert.equal(closes, 1, "close is required even when timed-out open has not set opened yet");
  assert.equal(
    d.calls.some((call) => Array.isArray(call) && call[0] === "claim"),
    false,
  );
  assert.equal(u.handlers.size, 0);
});

test("an open completing after timeout closes its late handle before another command can start", async () => {
  const d = device();
  const u = usb([d.value]);
  const opening = deferred();
  const lateClosing = deferred();
  let opens = 0;
  let closes = 0;
  let writes = 0;
  d.value.open = async () => {
    opens++;
    if (opens === 1) await opening.promise;
    d.value.opened = true;
  };
  d.value.close = async () => {
    closes++;
    // The first close can complete before the hung open changes opened. The
    // late handle must still be closed before another session can reuse it.
    if (closes === 2) await lateClosing.promise;
    d.value.opened = false;
  };
  d.value.transferOut = async (_endpoint, data) => {
    writes++;
    return { status: "ok", bytesWritten: data.byteLength };
  };
  const bridge = new BrowserUsbBridge(u.manager, d.value, {
    transferTimeout: 5,
    cleanupTimeout: 20,
  });
  await assert.rejects(bridge.open(), /timed out/);
  await bridge.close();
  assert.equal(closes, 1);
  assert.equal(d.value.opened, false);
  const beforeLateOpen = new BrowserUsbBridge(u.manager, d.value);
  await assert.rejects(beforeLateOpen.open(), /pending|reconnect/i);
  await beforeLateOpen.close();
  assert.equal(opens, 1, "a successful close must not hide the still-pending open");
  opening.resolve();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(closes, 2, "a late handle must be closed without running a command");
  assert.equal(writes, 0);
  const beforeLateClose = new BrowserUsbBridge(u.manager, d.value);
  await assert.rejects(beforeLateClose.open(), /pending|reconnect/i);
  lateClosing.resolve();
  await new Promise((resolve) => setImmediate(resolve));
  await beforeLateClose.close();
  assert.equal(d.value.opened, false);
  const recovered = new BrowserUsbBridge(u.manager, d.value);
  await recovered.open();
  await recovered.writeBulk(new Uint8Array(31));
  assert.equal(opens, 2);
  assert.equal(writes, 1);
  await recovered.close();
  assert.equal(closes, 3);
  assert.equal(u.handlers.size, 0);
});

test("bulk IN buffers match endpoint packet size and return only the requested bytes", async () => {
  for (const packetSize of [64, 512, 1024]) {
    const d = device();
    const u = usb([d.value]);
    d.value.configuration.interfaces[0].alternate.endpoints[1].packetSize = packetSize;
    const requestedLengths = [];
    let responseLength;
    d.value.transferIn = async (_endpoint, length) => {
      requestedLengths.push(length);
      // A DataView need not start at byte zero of its backing buffer. Also
      // verify padding used for the host transfer cannot escape to the caller.
      const buffer = new Uint8Array(length + 8).fill(0xee);
      for (let index = 0; index < responseLength; index++) buffer[index + 4] = index % 251;
      return { status: "ok", data: new DataView(buffer.buffer, 4, length) };
    };
    const bridge = new BrowserUsbBridge(u.manager, d.value);
    await bridge.open();
    for (const length of [13, 16, 600]) {
      responseLength = length;
      const actual = await bridge.readBulk(length);
      assert.deepEqual(
        actual,
        Uint8Array.from({ length }, (_, index) => index % 251),
      );
      assert.equal(requestedLengths.at(-1), Math.ceil(length / packetSize) * packetSize);
    }
    // A device terminates a transfer with its 13-byte status packet even when
    // the host allocates a full USB packet. That is a complete protocol reply.
    d.value.transferIn = async () => ({ status: "ok", data: new DataView(new ArrayBuffer(13)) });
    assert.equal((await bridge.readBulk(13)).byteLength, 13);
    d.value.transferIn = async () => ({ status: "ok", data: new DataView(new ArrayBuffer(12)) });
    await assert.rejects(bridge.readBulk(13), /Short USB read/);
    await bridge.close();
  }
});
