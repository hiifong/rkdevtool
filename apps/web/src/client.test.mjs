import "../../../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
const { BrowserResources } = await import("./resources.ts");
const { createBrowserClient } = await import("./client.ts");

function fixture() {
  const alternate = { alternateSetting: 0, interfaceClass: 0xff, endpoints: [] };
  const configuration = {
    configurationValue: 1,
    interfaces: [{ interfaceNumber: 0, alternate, alternates: [alternate] }],
  };
  const original = {
    vendorId: 0x2207,
    productId: 0x350b,
    productName: "Board A",
    usbVersionSubminor: 1,
    configuration,
    configurations: [configuration],
  };
  let connected = [original];
  let chosen = original;
  let nextScan;
  let pickerCalls = 0;
  const calls = [];
  const bridges = [];
  let lockCalls = 0;
  const listeners = new Map();
  const usb = {
    async getDevices() {
      const pending = nextScan;
      nextScan = undefined;
      if (pending) await pending;
      return connected;
    },
    async requestDevice() {
      pickerCalls += 1;
      if (controls.pickerError) throw controls.pickerError;
      return chosen;
    },
    addEventListener(event, callback) {
      listeners.set(event, callback);
    },
    removeEventListener(event) {
      listeners.delete(event);
    },
  };
  const controls = {
    pickerError: null,
    prepareError: null,
    executeError: null,
    executeEvents: [],
    probeError: null,
    probeReady: null,
    flashSectors: 0x100000,
    loaderOnly: false,
    ready: null,
    overlap: false,
    eraseOverlap: false,
    afterReset: null,
    resetError: null,
    closeError: null,
    afterClose: null,
    loaderError: null,
    loaderValidationError: null,
    loaderEvents: [],
    afterLoader: null,
    afterQuery: null,
    serialLogError: null,
    usb3ReconnectRequired: false,
    afterUsb3: null,
    afterSerialLog: null,
    afterPrepare: null,
    afterExecute: null,
    openReady: null,
    freeReady: null,
    firmwareIndex: { info: { format: "RKFW" }, loader: null, entries: [] },
  };
  class FakeSession {
    constructor(bridge, id, event) {
      this.event = event;
      this.bridge = bridge;
      calls.push(["session", id]);
    }
    async query(kind) {
      calls.push(["query", kind]);
      await controls.afterQuery?.(kind);
      if (controls.loaderOnly) throw new Error("No storage query is allowed");
      if (kind === "flash_info" && controls.probeReady) await controls.probeReady;
      if (kind === "flash_info" && controls.probeError) throw controls.probeError;
      if (kind === "storage") return this.storage ?? { index: 1, name: "Emmc", label: "EMMC" };
      if (kind === "chip_info") return { chip: [0x35, 0x66] };
      if (kind === "secure_mode") return { secure_mode: true };
      if (kind === "partitions")
        return { partitions: [{ name: "boot", start_sector: 0x8000, sector_count: 16 }] };
      return { sectors: controls.flashSectors };
    }
    async switchStorage(storage) {
      calls.push(["storage", storage]);
      this.storage = storage === "SD" ? { index: 2, name: "Sd0", label: "SD" } : undefined;
    }
    async clearSerial() {
      calls.push(["clearSerial"]);
      return { serial_cleared: true };
    }
    async switchUsb3() {
      calls.push(["switchUsb3"]);
      await controls.afterUsb3?.(this.bridge);
      if (controls.usb3ReconnectRequired)
        return { usb3_requested: true, reconnect_required: true, reconnect_tag: "a1b2c3d4" };
      return { usb3_requested: true };
    }
    async exportSerialLog(sink) {
      calls.push(["exportSerialLog"]);
      await sink.write(new Uint8Array([65, 10]));
      if (controls.serialLogError) throw controls.serialLogError;
      await controls.afterSerialLog?.();
      return { bytes_exported: 2 };
    }
    async downloadLoader(blob) {
      calls.push(["loader", blob.size]);
      if (controls.loaderValidationError) throw controls.loaderValidationError;
      this.event({ stage: "download_loader", completed: 0, total: 1, message: "RAM boot entry" });
      await controls.afterLoader?.(this.bridge);
      for (const event of controls.loaderEvents) this.event(event);
      if (controls.loaderError) throw controls.loaderError;
    }
    async prepareImage(file, request) {
      calls.push(["prepare", file.name, request]);
      if (file.name === controls.prepareError)
        throw { code: "invalid_input", message: "Image is too large" };
      await controls.afterPrepare?.();
      const start = file.name === "a.img" || controls.overlap ? 10 : 20;
      return {
        plan_id: file.name,
        summary: {
          storage: "EMMC",
          images: [
            {
              name: request.name,
              start_sector: start,
              sector_count: 4,
              erase_ranges:
                controls.eraseOverlap && start === 10
                  ? [{ start_sector: 18, sector_count: 3 }]
                  : [],
            },
          ],
        },
      };
    }
    async prepareFirmware(file, verify, noReset) {
      calls.push(["prepareFirmware", file.name, verify, noReset]);
      await controls.afterPrepare?.();
      return { plan_id: file.name, summary: { storage: "EMMC", images: [] } };
    }
    async executePlan(file, id) {
      calls.push(["write", file.name, id]);
      if (controls.executeError) throw controls.executeError;
      for (const event of controls.executeEvents) this.event(event);
      if (controls.ready) await controls.ready;
      await controls.afterExecute?.();
    }
    async erase(start, count) {
      calls.push(["erase", start, count]);
    }
    async reset(maskrom) {
      calls.push(["reset", maskrom]);
      if (controls.resetError) throw controls.resetError;
      await controls.afterReset?.();
    }
    async exportImage(sink) {
      await sink.write(new Uint8Array([1, 2, 3]));
    }
    cancel() {
      calls.push(["cancel"]);
    }
    async free() {
      calls.push(["free"]);
      if (controls.freeReady) await controls.freeReady;
    }
  }
  const resources = new BrowserResources();
  const client = createBrowserClient(resources, {
    usb: () => usb,
    requestDevice: (manager) => manager.requestDevice(),
    bridge: (_manager, device, timing) => {
      const bridge = {
        device,
        timing,
        async open() {
          calls.push(["open"]);
          if (controls.openReady) await controls.openReady;
        },
        async close() {
          calls.push(["close"]);
          await controls.afterClose?.(this);
          if (controls.closeError) throw controls.closeError;
        },
        isConnected() {
          return connected.includes(this.device);
        },
      };
      bridges.push(bridge);
      return bridge;
    },
    wasm: async () => ({
      WebSession: FakeSession,
      async inspectFirmware(file) {
        calls.push(["inspect", file.name]);
        return controls.firmwareIndex;
      },
    }),
    lock: (task) => {
      lockCalls += 1;
      return task();
    },
    exportImage: true,
  });
  const file = (name) => resources.addInput(new File([new Uint8Array(512)], name)).id;
  const row = (name, path) => ({ name, path, enabled: true, address: "", storage: "EMMC" });
  const bulk = (device = original) => {
    const alternate = {
      alternateSetting: 0,
      interfaceClass: 0xff,
      endpoints: [
        { endpointNumber: 1, direction: "in", type: "bulk" },
        { endpointNumber: 2, direction: "out", type: "bulk" },
      ],
    };
    const configuration = {
      configurationValue: 1,
      interfaces: [{ interfaceNumber: 0, alternate, alternates: [alternate] }],
    };
    device.configuration = configuration;
    device.configurations = [configuration];
    return device;
  };
  return {
    client,
    resources,
    calls,
    controls,
    file,
    row,
    original,
    bridges,
    bulk,
    connect: () => client.connect(),
    deferScan: () => {
      let release;
      nextScan = new Promise((resolve) => {
        release = resolve;
      });
      return () => release();
    },
    change: (value) => {
      connected = value;
      chosen = value[0];
    },
    pickerCalls: () => pickerCalls,
    lockCalls: () => lockCalls,
    emit: async (event, device) => {
      listeners.get(event)?.({ device });
      await new Promise((resolve) => setImmediate(resolve));
    },
  };
}

test("browser resource access requires a live File after a page reload", () => {
  const f = fixture();
  const id = f.file("boot image.img");
  assert.equal(f.resources.display(id), "boot image.img");
  const reloaded = new BrowserResources();
  assert.match(reloaded.display(id), /boot image.img.*choose again/);
  assert.throws(() => reloaded.input(id), { code: "file_selection_required" });
});

test("RockUSB enumeration and its picker exclude Android and incompatible USB devices", async () => {
  for (const kind of ["adb", "fastboot", "mass-storage", "missing-descriptors"]) {
    const f = fixture();
    const other = f.bulk({ ...f.original, productName: kind });
    const alternate = other.configuration.interfaces[0].alternate;
    if (kind === "adb" || kind === "fastboot") {
      Object.assign(alternate, {
        interfaceSubclass: 0x42,
        interfaceProtocol: kind === "adb" ? 1 : 3,
      });
    } else if (kind === "mass-storage") alternate.interfaceClass = 8;
    else {
      other.configuration = null;
      other.configurations = [];
    }
    f.change([other]);
    assert.deepEqual((await f.client.listDevices()).devices, []);
    await assert.rejects(f.connect(), /no compatible RockUSB interface/);
    assert.deepEqual(f.calls, []);
  }
});

test("Android permission objects cannot inherit a pending Maskrom selection by serial", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  f.original.serialNumber = "same-board";
  await f.connect();
  const before = await f.client.listDevices();
  const adb = f.bulk({ ...f.original, usbVersionSubminor: 0 });
  Object.assign(adb.configuration.interfaces[0].alternate, {
    interfaceSubclass: 0x42,
    interfaceProtocol: 1,
  });
  f.controls.afterReset = () => f.change([adb]);
  await f.client.runAction("enter-maskrom");
  const waiting = await f.client.listDevices();
  assert.equal(waiting.selected_device_id, before.selected_device_id);
  assert.deepEqual(waiting.devices, []);
  assert.equal(
    logs.some((event) => /Reconnected.*Maskrom/.test(event.text)),
    false,
  );
  const maskrom = { ...f.original, usbVersionSubminor: 0 };
  f.change([maskrom]);
  const after = await f.client.listDevices();
  assert.equal(after.devices[0].location_id, before.selected_device_id);
  assert.equal(after.devices[0].mode, "Maskrom");
});

test("another board with a distinct trusted serial never inherits a pending Loader checkpoint", async () => {
  for (const selectVia of ["connect", "selectDevice"]) {
    const f = fixture();
    Object.assign(f.original, { usbVersionSubminor: 0, serialNumber: "board-A" });
    f.bulk();
    f.controls.probeError = new Error("Maskrom does not respond to Loader queries");
    await f.connect();
    const boardAId = (await f.client.listDevices()).selected_device_id;
    f.controls.loaderEvents = [
      { stage: "loader_transferred", completed: 1, total: 1, message: "Loader transferred" },
    ];
    f.controls.loaderError = Object.assign(new Error("USB identity needs authorization"), {
      code: "reconnect_required",
    });
    const path = f.file("MiniLoaderAll.bin");
    await assert.rejects(f.client.downloadBoot(path), { code: "reconnect_required" });

    const boardB = f.bulk({ ...f.original, productName: "Board B", serialNumber: "board-B" });
    f.change([boardB, f.original]);
    const boardBId = (await f.client.listDevices()).devices.find((device) =>
      device.label.startsWith("Board B :"),
    ).location_id;
    if (selectVia === "connect") await f.connect();
    else await f.client.selectDevice(boardBId);
    assert.equal((await f.client.listDevices()).connection_request, undefined);
    f.controls.loaderEvents = [];
    f.controls.loaderError = null;
    await f.client.downloadBoot(path);
    assert.equal(f.calls.filter((call) => call[0] === "loader").length, 2);
    assert.equal(
      f.calls.some((call) => ["write", "reset"].includes(call[0])),
      false,
    );

    // Selecting B must neither erase A's pending state nor silently finish it.
    await f.client.selectDevice(boardAId);
    await assert.rejects(f.client.downloadBoot(path), { code: "reconnect_required" });
    assert.equal(f.calls.filter((call) => call[0] === "loader").length, 2);
    assert.equal((await f.client.listDevices()).connection_request.device_id, boardAId);
  }
});

test("browser progress identifies each phase, partition and operation independently", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  await f.connect();
  f.controls.executeEvents = [
    { stage: "write_idblock", completed: 0, total: 512, message: "Persisting Loader IDBlock" },
    { stage: "write_idblock", completed: 512, total: 512, message: "Persisting Loader IDBlock" },
    { stage: "write_gpt", completed: 512, total: 512, message: "Writing GPT partition tables" },
    {
      stage: "write_partition",
      target: "boot",
      completed: 512,
      total: 1024,
      message: "Writing partition",
    },
    {
      stage: "write_partition",
      target: "boot",
      completed: 1024,
      total: 1024,
      message: "Partition write completed",
    },
    {
      stage: "write_partition",
      target: "rootfs",
      completed: 1024,
      total: 1024,
      message: "Writing partition",
    },
    {
      stage: "verify_partition",
      target: "rootfs",
      completed: 1024,
      total: 1024,
      message: "Verifying partition",
    },
    { stage: "reboot", completed: 1, total: 1, message: "Device reset completed" },
    { stage: "completed", completed: 2048, total: 2048, message: "Firmware write completed" },
  ];
  const path = f.file("update.img");
  await f.client.upgradeFirmware(path, true);
  const progress = logs.filter((event) => event.progress_id);
  assert.equal(progress.length, 9);
  assert.equal(progress[0].progress_id, progress[1].progress_id);
  assert.equal(progress[3].progress_id, progress[4].progress_id);
  assert.equal(new Set(progress.map((event) => event.progress_id)).size, 7);
  assert.match(progress[3].text, /\[boot\].*50%/);
  assert.match(progress[5].text, /\[rootfs\].*100%/);
  assert.match(progress[7].text, /100%/);
  assert.doesNotMatch(progress[7].text, / B/);
  logs.length = 0;
  await f.client.upgradeFirmware(path, true);
  assert.notEqual(logs.find((event) => event.progress_id).progress_id, progress[0].progress_id);
});

test("source hashing and checking advance byte progress in separate compact UI rows", async () => {
  const { createAppState } = await import("../../../packages/ui/src/composables/useAppState.ts");
  const state = createAppState();
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => {
    logs.push(event);
    state.appendLog(event.text, event.level, event.update, event.progress_id);
  });
  await f.connect();
  const total = 2 * 1024 * 1024;
  const sources = ["boot", "rootfs"];
  f.controls.executeEvents = [
    ...sources.flatMap((target) =>
      [0, total / 2, total / 2, total].map((completed) => ({
        stage: "hash_source",
        target,
        completed,
        total,
        message: "Hashing source",
      })),
    ),
    {
      stage: "prepared",
      completed: 1,
      total: 1,
      message: "All images and flash ranges passed preflight",
    },
    ...sources.flatMap((target) =>
      [0, total / 2, total / 2, total].map((completed) => ({
        stage: "check_source",
        target,
        completed,
        total,
        message: "Checking source",
      })),
    ),
    ...sources.flatMap((target) =>
      [0, total].map((completed) => ({
        stage: "write_partition",
        target,
        completed,
        total,
        message: "Writing partition",
      })),
    ),
  ];
  await f.client.upgradeFirmware(f.file("update.img"), true);
  for (const stage of ["hash_source", "check_source"]) {
    const phase = logs.filter(
      (event) => event.progress_id && JSON.parse(event.progress_id)[1] === stage,
    );
    assert.deepEqual(
      phase.slice(0, 4).map((event) => event.text),
      [
        `${stage === "hash_source" ? "Hashing" : "Checking"} source [boot]: 0 B / 2.00 MiB (0%)`,
        `${stage === "hash_source" ? "Hashing" : "Checking"} source [boot]: 1.00 MiB / 2.00 MiB (50%)`,
        `${stage === "hash_source" ? "Hashing" : "Checking"} source [boot]: 1.00 MiB / 2.00 MiB (50%)`,
        `${stage === "hash_source" ? "Hashing" : "Checking"} source [boot]: 2.00 MiB / 2.00 MiB (100%)`,
      ],
    );
    assert.equal(new Set(phase.slice(0, 4).map((event) => event.progress_id)).size, 1);
    assert.notEqual(phase[0].progress_id, phase[4].progress_id);
  }
  const progress = state.logs.value.filter((line) => line.progressId);
  assert.equal(progress.length, 7, "Repeated byte updates must not append additional log rows");
  assert.equal(new Set(progress.map((line) => line.progressId)).size, 7);
  assert.ok(progress.every((line) => line.text.endsWith("(100%)")));
  const prepared = progress.find((line) => JSON.parse(line.progressId)[1] === "prepared");
  assert.equal(prepared.text, "All images and flash ranges passed preflight (100%)");
});

test("Loader entries retain separate byte text and readiness updates its waiting phase", async () => {
  const f = fixture();
  const logs = [];
  f.original.usbVersionSubminor = 0;
  f.controls.loaderEvents = [
    {
      stage: "download_loader",
      target: "DDR",
      completed: 0,
      total: 1024,
      message: "Downloading DDR",
    },
    {
      stage: "download_loader",
      target: "DDR",
      completed: 1024,
      total: 1024,
      message: "DDR downloaded",
    },
    {
      stage: "download_loader",
      target: "UsbPlug",
      completed: 0,
      total: 2048,
      message: "Downloading UsbPlug",
    },
    {
      stage: "download_loader",
      target: "UsbPlug",
      completed: 2048,
      total: 2048,
      message: "UsbPlug downloaded",
    },
    {
      stage: "loader_transferred",
      completed: 1,
      total: 1,
      message: "RAM Loader transfer completed",
    },
    { stage: "waiting_for_loader", completed: 0, total: null, message: "Waiting for Loader" },
    { stage: "waiting_for_loader", completed: 1, total: null, message: "Waiting for Loader" },
    { stage: "loader_ready", completed: 1, total: 1, message: "RAM Loader is ready" },
  ];
  await f.client.onLog((event) => logs.push(event));
  await f.connect();
  await f.client.downloadBoot(f.file("MiniLoaderAll.bin"));
  const phases = ["DDR", "UsbPlug"].map((target) =>
    logs.filter((event) => event.progress_id && JSON.parse(event.progress_id)[2] === target),
  );
  for (const phase of phases) {
    assert.equal(phase.length, 2);
    assert.equal(phase[0].progress_id, phase[1].progress_id);
    assert.equal(JSON.parse(phase[0].progress_id)[1], "download_loader");
    assert.match(phase[0].text, /0 B.*0%/);
    assert.match(phase[1].text, /KiB.*100%/);
  }
  assert.match(phases[0][1].text, /1\.00 KiB \/ 1\.00 KiB \(100%\)/);
  assert.match(phases[1][1].text, /2\.00 KiB \/ 2\.00 KiB \(100%\)/);
  assert.notEqual(phases[0][0].progress_id, phases[1][0].progress_id);
  const transferred = logs.find((event) => event.text === "RAM Loader transfer completed");
  assert.equal(transferred.progress_id, undefined);
  assert.equal(transferred.update, false);
  const waiting = logs.filter((event) => event.text === "Waiting for Loader");
  assert.equal(waiting.length, 2);
  for (const event of waiting) {
    assert.equal(event.progress_id, waiting[0].progress_id);
    assert.doesNotMatch(event.text, /%/);
  }
  const ready = logs.find((event) => event.text === "RAM Loader is ready (100%)");
  assert.equal(ready.progress_id, waiting[0].progress_id);
  assert.notEqual(ready.progress_id, phases[1][0].progress_id);
  assert.match(ready.text, /100%/);
});

test("browser progress shows step percentages and byte or erase counts without ellipses", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  await f.connect();
  f.controls.executeEvents = [
    {
      stage: "prepared",
      completed: 1,
      total: 1,
      message: "All images and flash ranges passed preflight",
    },
    {
      stage: "write_partition",
      target: "boot",
      completed: 512,
      total: 1024,
      message: "Writing partition",
    },
    { stage: "erase", target: "rootfs", completed: 2, total: 4, message: "Erasing NAND blocks" },
    {
      stage: "idblock_retry",
      completed: 0,
      total: 2,
      message: "IDBlock copy 1 at physical block 0: NAND erase rejected",
    },
  ];
  await f.client.upgradeFirmware(f.file("update.img"), true);
  const progress = logs.filter((event) => event.progress_id);
  assert.deepEqual(
    progress.map((event) => event.text),
    [
      "All images and flash ranges passed preflight (100%)",
      "Writing partition [boot]: 512 B / 1.00 KiB (50%)",
      "Erasing NAND blocks [rootfs]: 2 / 4 (50%)",
    ],
  );
  const retry = logs.find((event) => event.text.includes("NAND erase rejected"));
  assert.equal(retry.text, "IDBlock copy 1 at physical block 0: NAND erase rejected");
  assert.equal(retry.update, false);
  assert.equal(retry.progress_id, undefined);
});

test("a disconnected browser target is retained when a different board appears", async () => {
  const f = fixture();
  await f.connect();
  const before = await f.client.listDevices();
  f.change([{ ...f.original, productName: "Board B" }]);
  const after = await f.client.listDevices();
  assert.equal(after.selected_device_id, before.selected_device_id);
  assert.notEqual(after.devices[0].location_id, before.selected_device_id);
  await assert.rejects(f.client.downloadBoot(f.file("Loader.bin")), {
    code: "device_disconnected",
  });
  assert.equal(f.calls.length, 0);
});

test("a parameter row precedes its images and only supplies addresses on its own storage", async () => {
  const f = fixture();
  await f.connect();
  await f.client.downloadExecute({
    force_by_address: false,
    rows: [
      f.row("boot", f.file("a.img")),
      { ...f.row("boot", f.file("b.img")), storage: "SD" },
      f.row("Parameter", f.file("parameter.txt")),
    ],
  });
  assert.deepEqual(
    f.calls
      .filter(([op]) => op === "prepare")
      .map(([, name, req]) => [name, req.parameter_plan_id]),
    [
      ["parameter.txt", undefined],
      ["a.img", "parameter.txt"],
      ["b.img", undefined],
    ],
  );
  assert.deepEqual(
    f.calls.filter(([op]) => op === "write").map(([, name]) => name),
    ["parameter.txt", "a.img", "b.img"],
  );
});

test("address mode keeps parameter rows as raw data in user order", async () => {
  const f = fixture();
  await f.connect();
  await f.client.downloadExecute({
    force_by_address: true,
    rows: [
      { ...f.row("boot", f.file("a.img")), address: "0x4000" },
      { ...f.row("parameter", f.file("parameter.txt")), address: "0x2000" },
    ],
  });
  assert.deepEqual(
    f.calls
      .filter(([op]) => op === "prepare")
      .map(([, name, req]) => [name, req.target.start_sector, req.parameter_plan_id]),
    [
      ["a.img", 0x4000, undefined],
      ["parameter.txt", 0x2000, undefined],
    ],
  );
});

test("the last invalid image prevents every persistent write and reset", async () => {
  const f = fixture();
  await f.connect();
  f.controls.prepareError = "b.img";
  await assert.rejects(
    f.client.downloadExecute({
      force_by_address: false,
      rows: [f.row("a", f.file("a.img")), f.row("b", f.file("b.img"))],
    }),
    /Image is too large/,
  );
  assert.equal(f.calls.filter((call) => call[0] === "write" || call[0] === "reset").length, 0);
  assert.equal(await f.client.isToolBusy(), false);
  assert.deepEqual(f.calls.slice(-2), [["free"], ["close"]]);
});

test("selection reserves the target while enumeration is pending", async () => {
  const f = fixture();
  await f.connect();
  const current = await f.client.listDevices();
  const release = f.deferScan();
  const selecting = f.client.selectDevice(current.selected_device_id);
  await assert.rejects(f.client.selectDevice(null), /current operation/);
  await assert.rejects(f.client.downloadBoot(f.file("Loader.bin")), { code: "device_busy" });
  release();
  assert.equal((await selecting).busy, false);
});

test("standalone RAM Loader download rejects Loader mode before opening USB", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  await f.connect();
  await assert.rejects(f.client.downloadBoot(f.file("MiniLoaderAll.bin")), /requires Maskrom mode/);
  assert.deepEqual(f.calls, []);
  assert.equal(
    logs.some((event) => event.level === "success"),
    false,
  );
  assert.equal(await f.client.isToolBusy(), false);
});

test("standalone RAM Loader download still runs in Maskrom mode", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  await f.connect();
  await f.client.downloadBoot(f.file("MiniLoaderAll.bin"));
  assert.deepEqual(
    f.calls.filter((call) => ["loader", "query", "reset", "write"].includes(call[0])),
    [["loader", 512]],
  );
});

test("Connect verifies Loader commands without changing the reported Maskrom USB mode", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  Object.assign(f.original, {
    productName: "USB-MSC",
    usbVersionSubminor: 0,
    serialNumber: "rockchip",
  });
  f.bulk();
  await f.connect();
  const snapshot = await f.client.listDevices();
  assert.equal(snapshot.devices[0].mode, "Maskrom");
  assert.match(snapshot.devices[0].label, /MASKROM/);
  assert.ok(
    logs.some((event) =>
      /Loader commands are available.*reported USB mode is Maskrom/.test(event.text),
    ),
  );
  assert.deepEqual(
    f.calls.filter((call) => ["loader", "query", "write", "reset"].includes(call[0])),
    [["query", "flash_info"]],
  );
  assert.deepEqual(f.bridges[0].timing, { transferTimeout: 2000, cleanupTimeout: 2000 });
  assert.equal(f.lockCalls(), 1);
  assert.deepEqual(f.calls.slice(-2), [["free"], ["close"]]);
  const operations = f.calls.length;
  await f.client.downloadBoot(f.file("newly-selected-loader.bin"));
  assert.equal(f.calls.length, operations);
  assert.ok(
    logs.some((event) => /Existing Loader is ready.*file was not downloaded/.test(event.text)),
  );
});

test("Connect does not infer Loader mode from its product name or probe a control-only device", async () => {
  const f = fixture();
  Object.assign(f.original, { productName: "USB-MSC Loader", usbVersionSubminor: 0 });
  await f.connect();
  assert.deepEqual(f.calls, []);
  assert.equal((await f.client.listDevices()).devices[0].mode, "Maskrom");
});

test("reported USB mode uses bcdUSB independently of bcdDevice", async () => {
  for (const [usbVersionSubminor, deviceVersionSubminor, expected] of [
    [0, 1, "Maskrom"],
    [1, 0, "Loader"],
  ]) {
    const f = fixture();
    Object.assign(f.original, { usbVersionSubminor, deviceVersionSubminor });
    await f.connect();
    assert.equal((await f.client.listDevices()).devices[0].mode, expected);
  }
});

test("Connect preserves descriptor mode when the independent Loader probe fails", async () => {
  for (const sectors of [0, -1, NaN, undefined, 1.5]) {
    const f = fixture();
    const logs = [];
    await f.client.onLog((event) => logs.push(event));
    f.original.usbVersionSubminor = 0;
    f.bulk();
    f.controls.flashSectors = sectors;
    await f.connect();
    assert.equal((await f.client.listDevices()).devices[0].mode, "Maskrom");
    assert.equal(
      f.calls.some((call) => ["loader", "write", "reset"].includes(call[0])),
      false,
    );
    assert.equal(
      logs.some((event) => event.level === "success"),
      false,
    );
    assert.deepEqual(f.calls.slice(-2), [["free"], ["close"]]);
  }
});

test("a failed Connect probe is cleaned up before any subsequent RAM download session", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  f.bulk();
  f.controls.probeError = new Error("Probe timed out");
  await f.connect();
  await f.client.downloadBoot(f.file("MiniLoaderAll.bin"));
  assert.equal(f.bridges.length, 2);
  assert.deepEqual(
    f.calls.map((call) => call[0]),
    ["open", "session", "query", "free", "close", "open", "session", "loader", "free", "close"],
  );
});

test("Connect keeps the operation reserved until its bounded probe completes", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  f.bulk();
  let release;
  f.controls.probeReady = new Promise((resolve) => {
    release = resolve;
  });
  const connecting = f.connect();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(await f.client.isToolBusy(), true);
  await assert.rejects(f.client.downloadBoot(f.file("MiniLoaderAll.bin")), { code: "device_busy" });
  release();
  await connecting;
  assert.equal(await f.client.isToolBusy(), false);
});

test("explicit selection of an authorized device also verifies its stale Loader descriptor", async () => {
  const f = fixture();
  await f.connect();
  const other = f.bulk({
    ...f.original,
    productName: "USB-MSC",
    usbVersionSubminor: 0,
    serialNumber: "rockchip",
  });
  f.change([f.original, other]);
  const devices = await f.client.listDevices();
  const target = devices.devices.find((device) => device.label.startsWith("USB-MSC"));
  await f.client.selectDevice(target.location_id);
  const after = await f.client.listDevices();
  assert.equal(after.selected_device_id, target.location_id);
  assert.equal(
    after.devices.find((device) => device.location_id === target.location_id).mode,
    "Maskrom",
  );
  assert.equal(f.pickerCalls(), 1);
  assert.deepEqual(f.bridges.at(-1).timing, { transferTimeout: 2000, cleanupTimeout: 2000 });
});

test("probe cleanup failures retain the original readiness failure in the log", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  f.original.usbVersionSubminor = 0;
  f.bulk();
  f.controls.probeError = new Error("Original query failed");
  f.controls.closeError = new Error("Cleanup also failed");
  await f.connect();
  assert.ok(
    logs.some((event) => /did not confirm readiness: Original query failed/.test(event.text)),
  );
  assert.ok(logs.some((event) => /cleanup needs attention: Cleanup also failed/.test(event.text)));
  assert.equal((await f.client.listDevices()).devices[0].mode, "Maskrom");
});

test("flash-info readiness does not relabel USB mode and is invalidated by disconnect", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  await f.connect();
  await f.client.runAction("read-flash-info");
  assert.equal((await f.client.listDevices()).devices[0].mode, "Maskrom");
  await f.client.downloadBoot(f.file("MiniLoaderAll.bin"));
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 0);
  f.change([]);
  await f.emit("disconnect", f.original);
  f.change([f.original]);
  await f.emit("connect", f.original);
  assert.equal((await f.client.listDevices()).devices[0].mode, "Maskrom");
  await f.client.downloadBoot(f.file("MiniLoaderAll.bin"));
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 1);
});

test("a successful reset invalidates Loader readiness while keeping the reported USB mode", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  f.bulk();
  await f.connect();
  assert.equal((await f.client.listDevices()).devices[0].mode, "Maskrom");
  await f.client.downloadBoot(f.file("MiniLoaderAll.bin"));
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 0);
  await f.client.runAction("reboot-device");
  assert.equal((await f.client.listDevices()).devices[0].mode, "Maskrom");
  await f.client.downloadBoot(f.file("MiniLoaderAll.bin"));
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 1);
});

test("loader_ready records the bridge's new USBDevice readiness without overriding its descriptor", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  await f.connect();
  const before = await f.client.listDevices();
  const replacement = f.bulk({ ...f.original, productName: "USB-MSC", serialNumber: "rockchip" });
  f.controls.afterLoader = (bridge) => {
    bridge.device = replacement;
    f.change([replacement]);
  };
  f.controls.loaderEvents = [
    { stage: "loader_transferred", completed: 1, total: 1, message: "RAM transfer completed" },
    { stage: "loader_ready", completed: 1, total: 1, message: "RAM Loader is ready" },
  ];
  await f.client.downloadBoot(f.file("MiniLoaderAll.bin"));
  const after = await f.client.listDevices();
  assert.equal(after.devices[0].mode, "Maskrom");
  assert.equal(after.devices[0].location_id, before.selected_device_id);
  await f.client.downloadBoot(f.file("different-loader.bin"));
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 1);
});

test("a completed RAM transfer resumes by explicit Connect without another control download", async () => {
  const f = fixture();
  const logs = [];
  const snapshots = [];
  await f.client.onLog((event) => logs.push(event));
  await f.client.onDevices((value) => snapshots.push(value));
  f.original.usbVersionSubminor = 0;
  await f.connect();
  const initial = await f.client.listDevices();
  assert.equal(initial.connection_request, undefined);
  const path = f.file("MiniLoaderAll.bin");
  f.controls.loaderEvents = [
    { stage: "loader_transferred", completed: 1, total: 1, message: "RAM transfer completed" },
  ];
  f.controls.loaderError = { code: "device_disconnected", message: "Select the same board" };
  await assert.rejects(f.client.downloadBoot(path), { code: "reconnect_required" });
  const waiting = snapshots.at(-1);
  assert.deepEqual(waiting.connection_request, {
    device_id: initial.selected_device_id,
    mode: "Loader",
    reason: "loader_download",
  });
  assert.equal(waiting.busy, false);
  assert.ok(logs.some((event) => /Loader was sent to RAM.*Click Connect/.test(event.text)));
  assert.equal(
    logs.filter((event) => /Loader was sent to RAM.*Click Connect/.test(event.text)).length,
    1,
  );
  assert.equal(
    logs.some((event) => event.level === "error"),
    false,
  );
  assert.equal(
    logs.some((event) => /Loader downloaded to RAM/.test(event.text)),
    false,
  );
  const operations = f.calls.length;
  await assert.rejects(f.client.downloadBoot(path), /already attempted/);
  assert.equal(f.calls.length, operations);
  // Re-selecting the stale original control-only identity is not proof that
  // the board has returned to Maskrom, so it must retain the checkpoint.
  await f.connect();
  await assert.rejects(f.client.downloadBoot(path), /already attempted/);
  const replacement = f.bulk({ ...f.original, productName: "USB-MSC", serialNumber: "rockchip" });
  f.change([replacement]);
  await f.connect();
  const verified = await f.client.listDevices();
  assert.equal(verified.devices[0].mode, "Maskrom");
  assert.equal(verified.connection_request, undefined);
  await f.client.downloadBoot(path);
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 1);
  assert.equal(f.calls.filter((call) => call[0] === "write" || call[0] === "reset").length, 0);
  assert.equal(f.pickerCalls(), 3);
});

test("cancelling device selection retains the pending Loader connection request", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  await f.connect();
  f.controls.loaderEvents = [
    { stage: "loader_transferred", completed: 1, total: 1, message: "RAM transfer completed" },
  ];
  f.controls.loaderError = {
    code: "reconnect_required",
    message: "Explicit authorization is required",
  };
  await assert.rejects(f.client.downloadBoot(f.file("MiniLoaderAll.bin")), {
    code: "reconnect_required",
  });
  const before = await f.client.listDevices();
  const calls = f.calls.length;
  f.controls.pickerError = new DOMException("No device selected", "NotFoundError");
  await f.connect();
  const after = await f.client.listDevices();
  assert.deepEqual(after.connection_request, before.connection_request);
  assert.equal(after.busy, false);
  assert.equal(f.calls.length, calls);
});

test("an explicit fresh Maskrom selection clears an old Loader connection request", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  await f.connect();
  f.controls.loaderEvents = [
    { stage: "loader_transferred", completed: 1, total: 1, message: "RAM transfer completed" },
  ];
  f.controls.loaderError = {
    code: "reconnect_required",
    message: "Explicit authorization is required",
  };
  await assert.rejects(f.client.downloadBoot(f.file("MiniLoaderAll.bin")), {
    code: "reconnect_required",
  });
  assert.ok((await f.client.listDevices()).connection_request);
  f.change([{ ...f.original }]);
  await f.connect();
  assert.equal((await f.client.listDevices()).connection_request, undefined);
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 1);
});

test("a reset clears an old Loader connection request without continuing image writes", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  await f.connect();
  f.controls.loaderEvents = [
    { stage: "loader_transferred", completed: 1, total: 1, message: "RAM transfer completed" },
  ];
  f.controls.loaderError = {
    code: "reconnect_required",
    message: "Explicit authorization is required",
  };
  await assert.rejects(f.client.downloadBoot(f.file("MiniLoaderAll.bin")), {
    code: "reconnect_required",
  });
  await f.client.runAction("reboot-device");
  assert.equal((await f.client.listDevices()).connection_request, undefined);
  assert.equal(
    f.calls.some((call) => call[0] === "write"),
    false,
  );
});

test("cancellation or invalid input after a RAM checkpoint is not presented as an authorization pause", async () => {
  for (const code of ["cancelled", "invalid_input", "unsupported"]) {
    const f = fixture();
    const logs = [];
    await f.client.onLog((event) => logs.push(event));
    f.original.usbVersionSubminor = 0;
    await f.connect();
    f.controls.loaderEvents = [
      { stage: "loader_transferred", completed: 1, total: 1, message: "RAM transfer completed" },
    ];
    f.controls.loaderError = { code, message: `Operation stopped: ${code}` };
    await assert.rejects(f.client.downloadBoot(f.file("MiniLoaderAll.bin")), {
      code,
      message: `Operation stopped: ${code}`,
    });
    assert.equal((await f.client.listDevices()).connection_request, undefined);
    assert.ok(
      logs.some((event) => event.level === "error" && event.text === `Operation stopped: ${code}`),
    );
    assert.equal(
      logs.some((event) => /Loader was sent to RAM.*Click Connect/.test(event.text)),
      false,
    );
  }
});

test("a failed post-transfer probe preserves the checkpoint and prevents every RAM download path", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  await f.connect();
  const path = f.file("MiniLoaderAll.bin");
  f.controls.loaderEvents = [
    { stage: "loader_transferred", completed: 1, total: 1, message: "RAM transfer completed" },
  ];
  f.controls.loaderError = new Error("Select the same board");
  await assert.rejects(f.client.downloadBoot(path));
  const request = (await f.client.listDevices()).connection_request;
  const replacement = f.bulk({ ...f.original, productName: "USB-MSC", serialNumber: "rockchip" });
  f.change([replacement]);
  f.controls.probeError = new Error("Loader did not answer");
  await f.connect();
  assert.equal((await f.client.listDevices()).devices[0].mode, "Maskrom");
  assert.deepEqual((await f.client.listDevices()).connection_request, request);
  await assert.rejects(f.client.downloadBoot(path), /already attempted/);
  await assert.rejects(
    f.client.downloadExecute({
      force_by_address: false,
      rows: [f.row("Loader", path), f.row("boot", f.file("boot.img"))],
    }),
    /already attempted/,
  );
  f.controls.firmwareIndex = {
    info: { format: "RKFW" },
    loader: 0,
    entries: [{ source_offset: 0, source_length: 128 }],
  };
  await assert.rejects(f.client.upgradeFirmware(f.file("update.img")), /already attempted/);
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 1);
  assert.equal(
    f.calls.some((call) => ["prepare", "prepareFirmware", "write", "reset"].includes(call[0])),
    false,
  );
});

test("a post-transfer probe cleanup failure cannot turn the pending Loader into a download retry", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  await f.connect();
  const path = f.file("MiniLoaderAll.bin");
  f.controls.loaderEvents = [
    { stage: "loader_transferred", completed: 1, total: 1, message: "RAM transfer completed" },
  ];
  f.controls.loaderError = new Error("Select the same board");
  await assert.rejects(f.client.downloadBoot(path));
  f.bulk();
  f.controls.closeError = new Error("Close could not be confirmed");
  await f.connect();
  assert.equal((await f.client.listDevices()).devices[0].mode, "Maskrom");
  await assert.rejects(f.client.downloadBoot(path), /already attempted/);
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 1);
  await f.connect();
  await assert.rejects(f.client.downloadBoot(path), /already attempted/);
});

test("disconnecting after a successful probe reply preserves its pending checkpoint", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  f.original.usbVersionSubminor = 0;
  await f.connect();
  const path = f.file("MiniLoaderAll.bin");
  f.controls.loaderEvents = [
    { stage: "loader_transferred", completed: 1, total: 1, message: "RAM transfer completed" },
  ];
  f.controls.loaderError = new Error("Select the same board");
  await assert.rejects(f.client.downloadBoot(path));
  const replacement = f.bulk({ ...f.original, productName: "USB-MSC", serialNumber: "rockchip" });
  f.change([replacement]);
  f.controls.afterClose = async () => {
    f.change([]);
    await f.emit("disconnect", replacement);
  };
  const logged = logs.length;
  await f.connect();
  assert.equal(
    logs.slice(logged).some((event) => event.level === "success"),
    false,
  );
  f.controls.afterClose = null;
  f.change([replacement]);
  await f.emit("connect", replacement);
  assert.equal((await f.client.listDevices()).devices[0].mode, "Maskrom");
  await assert.rejects(f.client.downloadBoot(path), /already attempted/);
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 1);
});

test("a Loader rejected before any transfer can be corrected without resetting the device", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  f.original.usbVersionSubminor = 0;
  await f.connect();
  f.controls.loaderValidationError = {
    code: "invalid_input",
    message: "Invalid Rockchip Loader header",
  };
  await assert.rejects(f.client.downloadBoot(f.file("invalid.bin")), { code: "invalid_input" });
  assert.equal(
    logs.some((event) => /state is uncertain|Loader was sent to RAM/.test(event.text)),
    false,
  );
  f.controls.loaderValidationError = null;
  await f.client.downloadBoot(f.file("MiniLoaderAll.bin"));
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 2);
});

test("a progress label without a completion checkpoint never claims the RAM Loader was sent", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  f.original.usbVersionSubminor = 0;
  await f.connect();
  f.controls.loaderEvents = [
    { stage: "download_loader", completed: 0, total: 1, message: "rk3506_usbplug_v1" },
  ];
  f.controls.loaderError = new Error("USB write failed: stall");
  const path = f.file("MiniLoaderAll.bin");
  await assert.rejects(f.client.downloadBoot(path), /stall/);
  assert.equal((await f.client.listDevices()).connection_request, undefined);
  assert.equal(
    logs.some((event) => /Loader was sent to RAM|Loader downloaded to RAM/.test(event.text)),
    false,
  );
  assert.ok(logs.some((event) => /state is uncertain/.test(event.text)));
  await assert.rejects(f.client.downloadBoot(path), /already attempted/);
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 1);
});

test("a physical disconnect clears an incomplete attempt on the original control-only device", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  await f.connect();
  const path = f.file("MiniLoaderAll.bin");
  f.controls.loaderError = new Error("USB write failed: stall");
  await assert.rejects(f.client.downloadBoot(path));
  f.change([]);
  await f.emit("disconnect", f.original);
  f.change([f.original]);
  await f.emit("connect", f.original);
  f.controls.loaderError = null;
  await f.client.downloadBoot(path);
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 2);
});

test("a verified stale-descriptor Loader is reused by batch and firmware preflight", async () => {
  for (const firmware of [false, true]) {
    const f = fixture();
    f.original.usbVersionSubminor = 0;
    f.bulk();
    await f.connect();
    if (firmware) await f.client.upgradeFirmware(f.file("update.img"), true);
    else
      await f.client.downloadExecute({
        force_by_address: false,
        rows: [
          f.row("Loader", f.file("MiniLoaderAll.bin")),
          f.row("a", f.file("a.img")),
          f.row("b", f.file("b.img")),
        ],
      });
    assert.equal(
      f.calls.some((call) => call[0] === "loader" || call[0] === "inspect"),
      false,
    );
    assert.equal(f.calls.filter((call) => call[0] === "write").length, firmware ? 1 : 2);
    if (!firmware)
      assert.deepEqual(
        f.calls
          .filter((call) => ["prepare", "write", "reset"].includes(call[0]))
          .map((call) => call[0]),
        ["prepare", "prepare", "write", "write", "reset"],
      );
  }
});

test("batch plans with overlapping storage ranges cannot execute", async () => {
  const f = fixture();
  await f.connect();
  f.controls.overlap = true;
  await assert.rejects(
    f.client.downloadExecute({
      force_by_address: false,
      rows: [f.row("a", f.file("a.img")), f.row("b", f.file("b.img"))],
    }),
    /overlap/,
  );
  assert.equal(f.calls.filter((call) => call[0] === "write" || call[0] === "reset").length, 0);
});

test("a sparse footer erase cannot overlap a second image in the same batch", async () => {
  const f = fixture();
  await f.connect();
  f.controls.eraseOverlap = true;
  await assert.rejects(
    f.client.downloadExecute({
      force_by_address: false,
      rows: [f.row("a", f.file("a.img")), f.row("b", f.file("b.img"))],
    }),
    /overlap/,
  );
  assert.equal(
    f.calls.some(([name]) => name === "write" || name === "reset"),
    false,
  );
});

test("enabled image rows are all prepared before writing and reboot once", async () => {
  const f = fixture();
  await f.connect();
  await f.client.downloadExecute({
    force_by_address: false,
    rows: [f.row("a", f.file("a.img")), f.row("b", f.file("b.img"))],
  });
  const steps = f.calls.filter((call) => ["prepare", "write", "reset"].includes(call[0]));
  assert.deepEqual(
    steps.map((call) => call[0]),
    ["prepare", "prepare", "write", "write", "reset"],
  );
  assert.equal(steps[0][2].reboot, false);
  assert.equal(steps[1][2].reboot, false);
});

test("batch completion logs retain each image's byte total and reboot only after both writes", async () => {
  const { createAppState } = await import("../../../packages/ui/src/composables/useAppState.ts");
  const state = createAppState();
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => {
    logs.push(event);
    state.appendLog(event.text, event.level, event.update, event.progress_id);
  });
  f.bulk();
  await f.connect();
  f.controls.executeEvents = [
    {
      stage: "completed",
      target: "boot",
      completed: 512,
      total: 512,
      message: "Firmware write completed",
    },
  ];
  f.controls.afterExecute = () => {
    assert.equal(f.calls.filter((call) => call[0] === "reset").length, 0);
    f.controls.executeEvents = [
      {
        stage: "completed",
        target: "rootfs",
        completed: 2048,
        total: 2048,
        message: "Firmware write completed",
      },
    ];
  };
  await f.client.downloadExecute({
    force_by_address: false,
    rows: [f.row("boot", f.file("a.img")), f.row("rootfs", f.file("b.img"))],
  });

  const completed = logs.filter(
    (event) => event.progress_id && JSON.parse(event.progress_id)[1] === "completed",
  );
  assert.equal(completed.length, 2);
  const keys = completed.map((event) => JSON.parse(event.progress_id));
  assert.equal(keys[0][0], keys[1][0], "Both images belong to the same download operation");
  assert.deepEqual(
    keys.map((key) => key[2]),
    ["boot", "rootfs"],
  );
  const visible = state.logs.value.filter(
    (line) => line.progressId && JSON.parse(line.progressId)[1] === "completed",
  );
  assert.deepEqual(
    visible.map((line) => line.text),
    [
      "Firmware write completed [boot]: 512 B / 512 B (100%)",
      "Firmware write completed [rootfs]: 2.00 KiB / 2.00 KiB (100%)",
    ],
  );
  assert.deepEqual(
    f.calls.filter((call) => ["write", "reset"].includes(call[0])).map((call) => call[0]),
    ["write", "write", "reset"],
  );
});

test("Maskrom Loader-only configuration neither queries storage nor reboots", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  await f.connect();
  f.controls.loaderOnly = true;
  await f.client.downloadExecute({
    force_by_address: false,
    rows: [f.row("Loader", f.file("MiniLoaderAll.bin"))],
  });
  assert.deepEqual(
    f.calls.filter((call) => ["loader", "query", "reset", "write"].includes(call[0])),
    [["loader", 512]],
  );
});

test("batch reuses a responsive Loader and prepares every image before writing", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  await f.connect();
  await f.client.downloadExecute({
    force_by_address: false,
    rows: [
      f.row("Loader", f.file("MiniLoaderAll.bin")),
      f.row("a", f.file("a.img")),
      f.row("b", f.file("b.img")),
    ],
  });
  assert.equal(
    f.calls.some((call) => call[0] === "loader"),
    false,
  );
  assert.deepEqual(
    f.calls
      .filter((call) => ["prepare", "write", "reset"].includes(call[0]))
      .map((call) => call[0]),
    ["prepare", "prepare", "write", "write", "reset"],
  );
  const probe = f.calls.findIndex((call) => call[0] === "query" && call[1] === "flash_info");
  assert.ok(probe >= 0 && probe < f.calls.findIndex((call) => call[0] === "prepare"));
  assert.ok(logs.some((event) => /Reusing current Loader/.test(event.text)));
  assert.equal(
    logs.some((event) => /Loader downloaded to RAM/.test(event.text)),
    false,
  );
});

test("Loader-only configuration accurately reports reusing the current Loader", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  await f.connect();
  await f.client.downloadExecute({
    force_by_address: false,
    rows: [f.row("Loader", f.file("MiniLoaderAll.bin"))],
  });
  assert.deepEqual(
    f.calls.filter((call) => ["loader", "query", "reset", "write"].includes(call[0])),
    [["query", "flash_info"]],
  );
  assert.deepEqual(
    logs.filter((event) => event.level === "success").map((event) => event.text),
    ["Existing Loader reused"],
  );
});

test("failed Loader probe never falls back to Maskrom download or persistent writes", async () => {
  const f = fixture();
  await f.connect();
  f.controls.probeError = { code: "usb_transfer_failed", message: "Loader is unavailable" };
  await assert.rejects(
    f.client.downloadExecute({
      force_by_address: false,
      rows: [f.row("Loader", f.file("MiniLoaderAll.bin")), f.row("a", f.file("a.img"))],
    }),
    { code: "usb_transfer_failed" },
  );
  assert.equal(
    f.calls.some((call) => ["loader", "prepare", "write", "reset"].includes(call[0])),
    false,
  );
});

test("invalid Loader flash geometry prevents RAM download and persistent writes", async () => {
  for (const sectors of [0, -1, NaN, undefined]) {
    const f = fixture();
    await f.connect();
    f.controls.flashSectors = sectors;
    await assert.rejects(
      f.client.downloadExecute({
        force_by_address: false,
        rows: [f.row("Loader", f.file("MiniLoaderAll.bin")), f.row("a", f.file("a.img"))],
      }),
      /invalid flash geometry/,
    );
    assert.equal(
      f.calls.some((call) => ["loader", "prepare", "write", "reset"].includes(call[0])),
      false,
    );
  }
});

test("firmware upgrade rejects invalid Loader geometry without attempting a Maskrom download", async () => {
  for (const sectors of [0, -1, NaN, undefined, 1.5]) {
    const f = fixture();
    await f.connect();
    f.controls.flashSectors = sectors;
    await assert.rejects(f.client.upgradeFirmware(f.file("update.img")), /invalid flash geometry/);
    assert.equal(
      f.calls.some((call) =>
        ["inspect", "loader", "prepareFirmware", "write", "reset"].includes(call[0]),
      ),
      false,
    );
  }
});

test("firmware upgrade propagates Loader probe failure without downloading a RAM Loader", async () => {
  const f = fixture();
  await f.connect();
  f.controls.probeError = { code: "usb_transfer_failed", message: "Loader is unavailable" };
  await assert.rejects(f.client.upgradeFirmware(f.file("update.img")), {
    code: "usb_transfer_failed",
  });
  assert.equal(
    f.calls.some((call) =>
      ["inspect", "loader", "prepareFirmware", "write", "reset"].includes(call[0]),
    ),
    false,
  );
});

test("firmware upgrade uses the running Loader after a successful geometry probe", async () => {
  const f = fixture();
  await f.connect();
  await f.client.upgradeFirmware(f.file("update.img"), true);
  const steps = f.calls.filter((call) =>
    ["query", "inspect", "loader", "prepareFirmware", "write"].includes(call[0]),
  );
  assert.deepEqual(steps, [
    ["query", "flash_info"],
    ["prepareFirmware", "update.img", false, true],
    ["write", "update.img", "update.img"],
  ]);
});

test("SSFW without a shared Loader stops before RAM transfer and explains how to choose", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  f.controls.firmwareIndex = { info: { format: "SSFW" }, loader: null, entries: [] };
  await f.connect();
  await assert.rejects(f.client.upgradeFirmware(f.file("multi.img")), /SSFW.*extract/i);
  assert.equal(
    f.calls.some(([name]) => ["loader", "prepareFirmware", "write", "reset"].includes(name)),
    false,
  );
});

test("firmware upgrade in Maskrom extracts its Loader before preparing firmware", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  f.controls.firmwareIndex = {
    info: { format: "RKFW" },
    loader: 0,
    entries: [{ source_offset: 0, source_length: 128 }],
  };
  await f.connect();
  await f.client.upgradeFirmware(f.file("update.img"));
  assert.deepEqual(
    f.calls.filter((call) =>
      ["query", "inspect", "loader", "prepareFirmware", "write"].includes(call[0]),
    ),
    [
      ["inspect", "update.img"],
      ["loader", 128],
      ["prepareFirmware", "update.img", false, false],
      ["write", "update.img", "update.img"],
    ],
  );
});

test("Maskrom reset refreshes a reenumeration that completed before reset returned", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  f.original.serialNumber = " board-1 ";
  await f.connect();
  const before = await f.client.listDevices();
  const maskrom = { ...f.original, serialNumber: "board-1", usbVersionSubminor: 0 };
  f.controls.afterReset = () => f.change([maskrom]);
  assert.equal(await f.client.runAction("enter-maskrom"), '{"completed":true}');
  const after = await f.client.listDevices();
  assert.equal(after.selected_device_id, before.selected_device_id);
  assert.equal(after.devices[0].location_id, before.selected_device_id);
  assert.equal(after.devices[0].mode, "Maskrom");
  assert.equal(f.pickerCalls(), 1);
  assert.ok(logs.some((event) => /Reconnected.*Maskrom/.test(event.text)));
});

test("Maskrom reset keeps the UI responsive and binds a later authorized connect event", async () => {
  const f = fixture();
  const snapshots = [];
  await f.client.onDevices((value) => snapshots.push(value));
  f.original.serialNumber = "board-2";
  await f.connect();
  const before = await f.client.listDevices();
  await f.client.runAction("enter-maskrom");
  const waiting = snapshots.at(-1);
  assert.equal(waiting.busy, false);
  assert.equal(waiting.selected_device_id, before.selected_device_id);
  assert.equal(
    waiting.devices.some((device) => device.location_id === before.selected_device_id),
    false,
  );
  const maskrom = { ...f.original, usbVersionSubminor: 0 };
  f.change([maskrom]);
  await f.emit("connect", maskrom);
  const reconnected = snapshots.at(-1);
  assert.equal(reconnected.selected_device_id, before.selected_device_id);
  assert.equal(reconnected.devices[0].location_id, before.selected_device_id);
  assert.equal(reconnected.devices[0].mode, "Maskrom");
  assert.equal(f.pickerCalls(), 1);
});

test("Maskrom reset trusts the original USBDevice even when another device shares its serial", async () => {
  const f = fixture();
  f.original.serialNumber = "shared";
  await f.connect();
  const before = await f.client.listDevices();
  f.controls.afterReset = () => {
    f.original.usbVersionSubminor = 0;
    f.change([f.original, { ...f.original, usbVersionSubminor: 1 }]);
  };
  await f.client.runAction("enter-maskrom");
  const after = await f.client.listDevices();
  assert.equal(
    after.devices.find((device) => device.location_id === before.selected_device_id)?.mode,
    "Maskrom",
  );
});

test("Maskrom reset cannot treat cleared Loader readiness as a completed reconnect", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  f.original.usbVersionSubminor = 0;
  f.original.serialNumber = "unique-board";
  f.bulk();
  await f.connect();
  const before = await f.client.listDevices();
  assert.equal(before.devices[0].mode, "Maskrom");
  await f.client.runAction("enter-maskrom");
  const waiting = await f.client.listDevices();
  assert.equal(
    waiting.devices.some((device) => device.location_id === before.selected_device_id),
    false,
  );
  assert.equal(
    logs.some((event) => /Reconnected.*Maskrom/.test(event.text)),
    false,
  );
  f.change([]);
  await f.emit("disconnect", f.original);
  f.change([f.original]);
  await f.emit("connect", f.original);
  const after = await f.client.listDevices();
  assert.equal(
    after.devices.find((device) => device.location_id === before.selected_device_id)?.mode,
    "Maskrom",
  );
});

test("a stale-descriptor Maskrom reset observes a disconnect that preceded its return", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  f.bulk();
  await f.connect();
  const before = await f.client.listDevices();
  f.controls.afterReset = async () => {
    f.change([]);
    await f.emit("disconnect", f.original);
    f.change([f.original]);
    await f.emit("connect", f.original);
  };
  await f.client.runAction("enter-maskrom");
  const after = await f.client.listDevices();
  assert.equal(
    after.devices.find((device) => device.location_id === before.selected_device_id)?.mode,
    "Maskrom",
  );
});

test("Maskrom reset cannot bind another USBDevice through the generic rockchip serial", async () => {
  const f = fixture();
  f.original.serialNumber = "RockChip";
  await f.connect();
  const before = await f.client.listDevices();
  f.controls.afterReset = () => f.change([{ ...f.original, usbVersionSubminor: 0 }]);
  await f.client.runAction("enter-maskrom");
  const after = await f.client.listDevices();
  assert.equal(
    after.devices.some((device) => device.location_id === before.selected_device_id),
    false,
  );
});

test("Maskrom reset never selects a sole device with an unverified new identity", async () => {
  for (const serial of [undefined, "   ", "board-3"]) {
    const f = fixture();
    const logs = [];
    await f.client.onLog((event) => logs.push(event));
    f.original.serialNumber = serial;
    await f.connect();
    const before = await f.client.listDevices();
    f.controls.afterReset = () =>
      f.change([{ ...f.original, serialNumber: undefined, usbVersionSubminor: 0 }]);
    assert.equal(await f.client.runAction("enter-maskrom"), '{"completed":true}');
    const after = await f.client.listDevices();
    assert.equal(after.selected_device_id, before.selected_device_id);
    assert.notEqual(after.devices[0].location_id, before.selected_device_id);
    const operationCount = f.calls.length;
    await assert.rejects(f.client.downloadBoot(f.file("MiniLoaderAll.bin")), {
      code: "device_disconnected",
    });
    assert.equal(f.calls.length, operationCount);
    assert.ok(logs.some((event) => /Click Connect.*authorize/.test(event.text)));
    assert.equal(
      logs.some((event) => event.level === "error"),
      false,
    );
    assert.equal(f.pickerCalls(), 1);
    // Explicit user authorization remains available and ends automatic matching.
    await f.connect();
    const explicit = await f.client.listDevices();
    assert.equal(explicit.selected_device_id, explicit.devices[0].location_id);
  }
});

test("Maskrom reconnect serial matching counts devices in every mode", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  f.original.serialNumber = "duplicate";
  await f.connect();
  const before = await f.client.listDevices();
  f.controls.afterReset = () =>
    f.change([
      { ...f.original, usbVersionSubminor: 0 },
      { ...f.original, usbVersionSubminor: 1 },
    ]);
  await f.client.runAction("enter-maskrom");
  const after = await f.client.listDevices();
  assert.equal(
    after.devices.some((device) => device.location_id === before.selected_device_id),
    false,
  );
  assert.ok(logs.some((event) => /Multiple authorized devices/.test(event.text)));
  assert.equal(f.pickerCalls(), 1);
});

test("failed Maskrom reset does not start a reconnect or hide the current device", async () => {
  const f = fixture();
  await f.connect();
  const before = await f.client.listDevices();
  f.controls.resetError = { code: "usb_transfer_failed", message: "Reset failed" };
  await assert.rejects(f.client.runAction("enter-maskrom"), { code: "usb_transfer_failed" });
  const after = await f.client.listDevices();
  assert.equal(after.devices[0].location_id, before.selected_device_id);
  assert.equal(after.devices[0].mode, "Loader");
});

test("USB cleanup failure is logged without hiding the original operation error", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  await f.connect();
  f.controls.probeError = { code: "usb_transfer_failed", message: "Initial transfer failed" };
  f.controls.closeError = new Error("Device close is still pending");
  await assert.rejects(f.client.upgradeFirmware(f.file("update.img")), {
    code: "usb_transfer_failed",
    message: "Initial transfer failed",
  });
  assert.ok(
    logs.some((event) => /USB cleanup failed: Device close is still pending/.test(event.text)),
  );
  assert.equal(await f.client.isToolBusy(), false);
});

test("successful Maskrom reset remains successful when disconnect makes cleanup fail", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event));
  await f.connect();
  f.controls.closeError = new Error("Device disconnected during close");
  assert.equal(await f.client.runAction("enter-maskrom"), '{"completed":true}');
  assert.ok(logs.some((event) => /Reset succeeded; USB cleanup needs attention/.test(event.text)));
  assert.equal(
    logs.some((event) => event.level === "error"),
    false,
  );
  assert.equal(await f.client.isToolBusy(), false);
});

test("ordinary operations still fail when USB cleanup cannot complete", async () => {
  const f = fixture();
  await f.connect();
  f.controls.closeError = new Error("Device close is still pending");
  await assert.rejects(f.client.readChipInfo(), /Device close is still pending/);
  assert.equal(await f.client.isToolBusy(), false);
});

test("browser operations await asynchronous WASM session release before closing USB", async () => {
  const f = fixture();
  await f.connect();
  const closedBefore = f.calls.filter((call) => call[0] === "close").length;
  let release;
  f.controls.freeReady = new Promise((resolve) => {
    release = resolve;
  });
  const operation = f.client.readChipInfo();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(f.calls.at(-1)[0], "free");
  assert.equal(f.calls.filter((call) => call[0] === "close").length, closedBefore);
  assert.equal(await f.client.isToolBusy(), true);
  release();
  await operation;
  assert.equal(f.calls.filter((call) => call[0] === "close").length, closedBefore + 1);
  assert.equal(await f.client.isToolBusy(), false);
});

test("Connect's read-only Loader probe awaits asynchronous session release before USB close", async () => {
  const f = fixture();
  f.bulk();
  let release;
  f.controls.freeReady = new Promise((resolve) => {
    release = resolve;
  });
  const connecting = f.connect();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(f.calls.at(-1)[0], "free");
  assert.equal(
    f.calls.some((call) => call[0] === "close"),
    false,
  );
  release();
  await connecting;
  assert.equal(f.calls.at(-1)[0], "close");
});

test("a saved missing input is rejected before downloading the configured Loader", async () => {
  const f = fixture();
  f.original.usbVersionSubminor = 0;
  await f.connect();
  await assert.rejects(
    f.client.downloadExecute({
      force_by_address: false,
      rows: [
        f.row("Loader", f.file("MiniLoaderAll.bin")),
        f.row("boot", "browser-file:old:boot.img"),
      ],
    }),
    { code: "file_selection_required" },
  );
  assert.equal(f.calls.filter((call) => call[0] === "loader").length, 0);
});

test("write failure prevents browser reboot and clears the operation lock", async () => {
  const f = fixture();
  await f.connect();
  f.controls.executeError = { code: "verification_failed", message: "Readback mismatch" };
  await assert.rejects(
    f.client.downloadExecute({ force_by_address: false, rows: [f.row("a", f.file("a.img"))] }),
    { code: "verification_failed" },
  );
  assert.equal(f.calls.filter((call) => call[0] === "reset").length, 0);
  assert.equal(await f.client.isToolBusy(), false);
});

test("cancelling during USB initialization never creates a writing session", async () => {
  const f = fixture();
  await f.connect();
  let release;
  f.controls.openReady = new Promise((resolve) => {
    release = resolve;
  });
  const operation = f.client.downloadExecute({
    force_by_address: false,
    rows: [f.row("boot", f.file("boot.img"))],
  });
  await new Promise((resolve) => setImmediate(resolve));
  f.client.cancel();
  release();
  await assert.rejects(operation, { code: "cancelled" });
  assert.equal(
    f.calls.some((call) => ["session", "write", "reset"].includes(call[0])),
    false,
  );
  assert.equal(f.calls.at(-1)[0], "close");
  assert.equal(await f.client.isToolBusy(), false);
});

test("cancelling batch preflight persists across WASM calls and permits a new operation", async () => {
  const f = fixture();
  await f.connect();
  f.controls.afterPrepare = () => f.client.cancel();
  const payload = { force_by_address: false, rows: [f.row("boot", f.file("boot.img"))] };
  await assert.rejects(f.client.downloadExecute(payload), { code: "cancelled" });
  assert.equal(
    f.calls.some((call) => ["write", "reset"].includes(call[0])),
    false,
  );
  assert.equal(f.calls.at(-2)[0], "free");
  assert.equal(f.calls.at(-1)[0], "close");
  assert.equal(await f.client.isToolBusy(), false);
  f.controls.afterPrepare = null;
  await f.client.downloadExecute(payload);
  assert.equal(f.calls.filter((call) => call[0] === "write").length, 1);
  assert.equal(f.calls.filter((call) => call[0] === "reset").length, 1);
});

test("cancelling firmware preparation never executes its prepared plan", async () => {
  const f = fixture();
  await f.connect();
  f.controls.afterPrepare = () => f.client.cancel();
  await assert.rejects(f.client.upgradeFirmware(f.file("update.img")), { code: "cancelled" });
  assert.equal(
    f.calls.some((call) => ["write", "reset"].includes(call[0])),
    false,
  );
  assert.equal(await f.client.isToolBusy(), false);
});

test("cancelling a completed image write prevents both later images and the final reset", async () => {
  for (const count of [1, 2]) {
    const f = fixture();
    const logs = [];
    await f.client.onLog((event) => logs.push(event));
    await f.connect();
    f.controls.afterExecute = () => f.client.cancel();
    const rows = [f.row("a", f.file("a.img")), f.row("b", f.file("b.img"))].slice(0, count);
    await assert.rejects(f.client.downloadExecute({ force_by_address: false, rows }), {
      code: "cancelled",
    });
    assert.equal(f.calls.filter((call) => call[0] === "write").length, 1);
    assert.equal(
      f.calls.some((call) => call[0] === "reset"),
      false,
    );
    assert.equal(
      logs.some((event) => event.level === "success"),
      false,
    );
    assert.equal(await f.client.isToolBusy(), false);
  }
});

test("a cancellation after the final read does not become a successful operation", async () => {
  const f = fixture();
  await f.connect();
  f.controls.afterQuery = (kind) => {
    if (kind === "chip_info") f.client.cancel();
  };
  await assert.rejects(f.client.readChipInfo(), { code: "cancelled" });
  assert.equal(
    f.calls.some((call) => ["write", "reset"].includes(call[0])),
    false,
  );
  assert.equal(await f.client.isToolBusy(), false);
});

test("export writes chunks and closes only after the actual read succeeds", async () => {
  const f = fixture();
  await f.connect();
  const output = [];
  const id = f.resources.addOutput({
    name: "dump.img",
    async createWritable() {
      return {
        async write(bytes) {
          output.push([...bytes]);
        },
        async close() {
          output.push("closed");
        },
        async abort() {
          output.push("aborted");
        },
      };
    },
  });
  await f.client.runAction("export-image", { output_path: id, sector_count: "1" });
  assert.deepEqual(output, [[1, 2, 3], "closed"]);
});

test("native advanced commands use WebUSB sessions without a desktop compatibility tool", async () => {
  const f = fixture();
  await f.connect();
  assert.deepEqual(JSON.parse(await f.client.runAction("detect-secure-mode")), {
    secure_mode: true,
  });
  assert.deepEqual(JSON.parse(await f.client.runAction("clear-serial")), { serial_cleared: true });
  assert.deepEqual(JSON.parse(await f.client.runAction("switch-usb3")), { usb3_requested: true });
  assert.equal(f.calls.filter((call) => call[0] === "clearSerial").length, 1);
  assert.equal(f.calls.filter((call) => call[0] === "switchUsb3").length, 1);
  assert.equal(
    f.calls.some((call) => ["reset", "storage", "loader"].includes(call[0])),
    false,
  );
  assert.equal(await f.client.isToolBusy(), false);
});

test("USB3 authorization pauses clear the target and never infer negotiated speed or choose another board", async () => {
  const f = fixture();
  const logs = [];
  await f.client.onLog((event) => logs.push(event.text));
  await f.connect();
  f.controls.usb3ReconnectRequired = true;
  const result = JSON.parse(await f.client.runAction("switch-usb3"));
  assert.equal(result.reconnect_required, true);
  assert.equal("usb3_ready" in result, false);
  assert.equal((await f.client.listDevices()).selected_device_id, null);
  assert.ok(logs.some((text) => text.includes("Click Connect") && text.includes("cannot verify")));
  await assert.rejects(f.client.runAction("clear-serial"), /Click Connect/);
  assert.equal(
    f.calls.some((call) => call[0] === "clearSerial"),
    false,
  );
});

test("USB3 and Loader transitions retire the replaced USB object while preserving the exact selected ID", async () => {
  for (const transition of ["usb3", "loader"]) {
    for (const oldFirst of [false, true]) {
      const f = fixture();
      if (transition === "loader") f.original.usbVersionSubminor = 0;
      await f.connect();
      const selected = (await f.client.listDevices()).selected_device_id;
      const replacement = f.bulk({
        ...f.original,
        serialNumber: "A1B2C3D4",
        usbVersionSubminor: 1,
      });
      const replace = (bridge) => {
        bridge.device = replacement;
        f.change(oldFirst ? [f.original, replacement] : [replacement, f.original]);
      };
      if (transition === "usb3") {
        f.controls.afterUsb3 = replace;
        await f.client.runAction("switch-usb3");
      } else {
        f.controls.afterLoader = replace;
        await f.client.downloadBoot(f.file("MiniLoaderAll.bin"));
      }
      const snapshot = await f.client.listDevices();
      assert.equal(snapshot.selected_device_id, selected);
      assert.deepEqual(
        snapshot.devices.map((device) => device.location_id),
        [selected],
      );
      await f.client.readChipInfo();
      assert.equal(f.bridges.at(-1).device, replacement);
      // A delayed connect event for the old enumeration cannot resurrect it.
      await f.emit("connect", f.original);
      assert.equal((await f.client.listDevices()).devices.length, 1);
    }
  }
});

test("a retired USB object requires an explicit picker selection before it can be used again", async () => {
  const f = fixture();
  await f.connect();
  const selected = (await f.client.listDevices()).selected_device_id;
  const replacement = f.bulk({ ...f.original, serialNumber: "A1B2C3D4" });
  f.controls.afterUsb3 = (bridge) => {
    bridge.device = replacement;
    f.change([replacement, f.original]);
  };
  await f.client.runAction("switch-usb3");
  f.change([f.original]);
  assert.deepEqual((await f.client.listDevices()).devices, []);
  await assert.rejects(f.client.readChipInfo(), { code: "device_disconnected" });
  await f.connect();
  const snapshot = await f.client.listDevices();
  assert.equal(snapshot.devices.length, 1);
  assert.notEqual(snapshot.selected_device_id, selected);
  await f.client.readChipInfo();
  assert.equal(f.bridges.at(-1).device, f.original);
});

test("serial logs stream into a chosen file and abort on USB, sink or cancellation failures", async () => {
  for (const outcome of ["success", "usb", "sink", "cancel"]) {
    const f = fixture();
    await f.connect();
    const output = [];
    const id = f.resources.addOutput({
      name: "serial.log",
      async createWritable() {
        return {
          async write(bytes) {
            output.push([...bytes]);
            if (outcome === "sink") throw Object.assign(new Error("Disk full"), { code: "quota" });
          },
          async close() {
            output.push("closed");
          },
          async abort() {
            output.push("aborted");
          },
        };
      },
    });
    if (outcome === "usb")
      f.controls.serialLogError = Object.assign(new Error("USB failure"), { code: "usb" });
    if (outcome === "cancel") f.controls.afterSerialLog = () => f.client.cancel();
    const exporting = f.client.runAction("export-serial-log", { output_path: id });
    if (outcome === "success") {
      assert.deepEqual(JSON.parse(await exporting), { bytes_exported: 2 });
      assert.deepEqual(output, [[65, 10], "closed"]);
    } else {
      await assert.rejects(exporting, {
        code: { usb: "usb", sink: "quota", cancel: "cancelled" }[outcome],
      });
      assert.deepEqual(output, [[65, 10], "aborted"]);
    }
    assert.equal(await f.client.isToolBusy(), false);
  }
});

test("serial log export requires a live browser file capability", async () => {
  const f = fixture();
  await f.connect();
  await assert.rejects(f.client.runAction("export-serial-log"), /Choose an export file/);
  await assert.rejects(
    f.client.runAction("export-serial-log", { output_path: "saved-local-path.log" }),
    { code: "file_selection_required" },
  );
  assert.equal(
    f.calls.some((call) => call[0] === "exportSerialLog"),
    false,
  );
  assert.equal(await f.client.isToolBusy(), false);
});
