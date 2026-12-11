import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { ref } from "vue";
const { createDiskWorkspace } = await import("../packages/ui/src/composables/useDiskWorkspace.ts");
const { createDesktopDiskClient } = await import("../apps/desktop/src/disk.ts");
const { createAppState } = await import("../packages/ui/src/composables/useAppState.ts");

const disk = {
  id: "/dev/disk4",
  name: "SD card",
  size: 8 * 2 ** 30,
  block_size: 512,
  removable: true,
  system: false,
  read_only: false,
  mountpoints: [],
  identity: "sd-1",
};
function fixture() {
  const busy = ref(false);
  const writes = [];
  const preparations = [];
  const logs = [];
  const prepared = {
    plan_id: "one-shot",
    disk,
    format: "raw",
    image_bytes: 1024,
    write_bytes: 1024,
    warnings: [],
  };
  const client = {
    list: async () => [
      disk,
      { ...disk, id: "/dev/disk0", system: true },
      { ...disk, id: "/dev/disk5", read_only: true },
    ],
    prepare: async (...args) => {
      preparations.push(args);
      return prepared;
    },
    flash: async (...args) => {
      writes.push(args);
    },
    cancel: async () => {},
  };
  const workspace = createDiskWorkspace(client, {
    busy,
    setBusy: (value) => {
      busy.value = value;
    },
    appendLog: (...args) => logs.push(args),
    successMessage: () => "Written and verified",
  });
  return { workspace, client, writes, preparations, logs, busy, prepared };
}
async function choose(f) {
  await f.workspace.refresh();
  f.workspace.imagePath.value = "update.img";
  f.workspace.diskId.value = disk.id;
}

test("disk selection is explicit and system/read-only disks cannot be flashed", async () => {
  const f = fixture();
  await f.workspace.refresh();
  assert.equal(f.workspace.diskId.value, "");
  f.workspace.imagePath.value = "armbian.img.xz";
  assert.equal(f.workspace.canStart.value, false);
  for (const id of ["/dev/disk0", "/dev/disk5"]) {
    f.workspace.diskId.value = id;
    assert.equal(f.workspace.canStart.value, false);
    f.workspace.requestFlash();
    assert.equal(f.workspace.confirmation.value, null);
  }
  f.workspace.diskId.value = disk.id;
  assert.equal(f.workspace.canStart.value, true);
  assert.equal(f.preparations.length, 0);
  assert.equal(f.writes.length, 0);
});

test("one target confirmation automatically prepares and flashes with the exact disk ID", async () => {
  const f = fixture();
  await choose(f);
  await f.workspace.flash();
  assert.equal(f.preparations.length, 0);
  f.workspace.requestFlash();
  assert.equal(f.workspace.confirmation.value.disk.id, disk.id);
  assert.equal(f.preparations.length, 0);
  await f.workspace.flash();
  assert.deepEqual(f.preparations[0].slice(0, 2), ["update.img", disk.id]);
  assert.deepEqual(f.writes[0].slice(0, 2), ["one-shot", disk.id]);
  assert.equal(f.workspace.confirmation.value, null);
  assert.equal(f.workspace.plan.value, null);
  assert.equal(f.workspace.phase.value, "done");
  assert.equal(f.busy.value, false);
});

test("dismissing or changing the selected image revokes confirmation without preparation", async () => {
  const f = fixture();
  await choose(f);
  f.workspace.requestFlash();
  f.workspace.dismissConfirmation();
  await f.workspace.flash();
  assert.equal(f.preparations.length, 0);
  f.workspace.requestFlash();
  f.workspace.imagePath.value = "other.img";
  assert.equal(f.workspace.confirmation.value, null);
  await f.workspace.flash();
  assert.equal(f.preparations.length, 0);
});

test("stale preparation cannot write after source or target changes, including changes away and back", async () => {
  for (const change of ["source", "target", "away-and-back"]) {
    const f = fixture();
    await choose(f);
    let finish;
    f.client.prepare = () =>
      new Promise((resolve) => {
        finish = resolve;
      });
    f.workspace.requestFlash();
    const pending = f.workspace.flash();
    assert.equal(f.busy.value, true);
    if (change === "source") f.workspace.imagePath.value = "other.img";
    else {
      f.workspace.diskId.value = "/dev/disk5";
      if (change === "away-and-back") f.workspace.diskId.value = disk.id;
    }
    finish(f.prepared);
    await pending;
    assert.equal(f.writes.length, 0);
    assert.equal(f.workspace.phase.value, "idle");
    assert.equal(f.busy.value, false);
  }
});

test("a replaced device with the same path cannot reuse target confirmation", async () => {
  const f = fixture();
  await choose(f);
  f.client.prepare = async () => ({ ...f.prepared, disk: { ...disk, identity: "different-card" } });
  f.workspace.requestFlash();
  await f.workspace.flash();
  assert.equal(f.writes.length, 0);
  assert.equal(f.workspace.phase.value, "failed");
  assert.match(f.workspace.error.value, /confirmed target/);
});

test("failed writes consume consent and are never silently replayed", async () => {
  const f = fixture();
  await choose(f);
  let attempts = 0;
  f.client.flash = async () => {
    attempts++;
    throw new Error("Disk was removed");
  };
  f.workspace.requestFlash();
  await f.workspace.flash();
  await f.workspace.flash();
  assert.equal(attempts, 1);
  assert.equal(f.preparations.length, 1);
  assert.equal(f.workspace.confirmation.value, null);
  assert.equal(f.workspace.phase.value, "failed");
  assert.match(f.workspace.error.value, /removed/);
  assert.equal(f.busy.value, false);
  assert.equal(
    f.logs.some((log) => log[1] === "success"),
    false,
  );
});

test("cancellation during preparation blocks the subsequent write and holds busy until completion", async () => {
  const f = fixture();
  await choose(f);
  let finish;
  let cancelled = 0;
  f.client.prepare = () =>
    new Promise((resolve) => {
      finish = resolve;
    });
  f.client.cancel = async () => {
    cancelled++;
  };
  f.workspace.requestFlash();
  const pending = f.workspace.flash();
  await f.workspace.cancel();
  assert.equal(cancelled, 1);
  assert.equal(f.busy.value, true);
  assert.equal(f.workspace.locked.value, true);
  finish(f.prepared);
  await pending;
  assert.equal(f.writes.length, 0);
  assert.equal(f.workspace.phase.value, "idle");
  assert.equal(f.busy.value, false);
});

test("unmount during preparation cancels and cannot dispatch a hidden write", async () => {
  const f = fixture();
  await choose(f);
  let finish;
  let cancelled = 0;
  f.client.prepare = () =>
    new Promise((resolve) => {
      finish = resolve;
    });
  f.client.cancel = async () => {
    cancelled++;
  };
  f.workspace.requestFlash();
  const pending = f.workspace.flash();
  f.workspace.dispose();
  assert.equal(cancelled, 1);
  assert.equal(f.busy.value, true);
  assert.equal(f.workspace.canStart.value, false);
  finish(f.prepared);
  await pending;
  assert.equal(f.writes.length, 0);
  assert.equal(f.busy.value, false);
});

test("failed enumeration clears stale disk choices", async () => {
  const f = fixture();
  await choose(f);
  f.client.list = async () => {
    throw new Error("Enumeration failed");
  };
  await f.workspace.refresh();
  assert.equal(f.workspace.diskId.value, "");
  assert.deepEqual(f.workspace.disks.value, []);
});

test("disk speed and ETA reset for each stage and stop on cancellation and completion", async (t) => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  let now = 0;
  t.mock.method(performance, "now", () => now);
  const f = fixture();
  await choose(f);
  let progress;
  let finish;
  f.client.flash = (_plan, _disk, callback) => {
    progress = callback;
    return new Promise((_resolve, reject) => {
      finish = reject;
    });
  };
  f.workspace.requestFlash();
  const pending = f.workspace.flash();
  await Promise.resolve();
  const emit = (stage, completed, time) => {
    now = time;
    progress({ stage, completed, total: 1024, message: stage });
  };
  emit("write", 0, 0);
  emit("write", 256, 1000);
  assert.equal(f.workspace.metrics.value.bytesPerSecond, 256);
  assert.equal(f.workspace.metrics.value.remainingSeconds, 3);
  emit("verify", 0, 2000);
  assert.equal(f.workspace.metrics.value.bytesPerSecond, null);
  assert.equal(f.workspace.metrics.value.remainingSeconds, null);
  emit("verify", 256, 3000);
  assert.equal(f.workspace.metrics.value.bytesPerSecond, 256);
  now = 9000;
  t.mock.timers.tick(500);
  assert.equal(f.workspace.metrics.value.bytesPerSecond, 0);
  assert.equal(f.workspace.metrics.value.remainingSeconds, null);
  emit("authorize", 0, 9100);
  assert.equal(f.workspace.metrics.value.bytesPerSecond, null);
  emit("write", 0, 10000);
  emit("write", 512, 11000);
  await f.workspace.cancel();
  assert.equal(f.workspace.metrics.value.bytesPerSecond, null);
  finish({ code: "cancelled", message: "Cancelled" });
  await pending;
  const terminalMetrics = f.workspace.metrics.value;
  now = 20000;
  t.mock.timers.tick(10000);
  progress({ stage: "write", completed: 1024, total: 1024, message: "late event" });
  assert.equal(f.workspace.metrics.value, terminalMetrics);
  f.workspace.dispose();
});

test("USB snapshots and duplicate clicks cannot unlock or restart a pending disk operation", async () => {
  const f = fixture();
  const state = createAppState();
  const workspace = createDiskWorkspace(f.client, {
    busy: state.busy,
    setBusy: state.setBusy,
    appendLog: state.appendLog,
    successMessage: () => "Written and verified",
  });
  await workspace.refresh();
  workspace.imagePath.value = "update.img";
  workspace.diskId.value = disk.id;
  let finish;
  f.client.prepare = () =>
    new Promise((resolve) => {
      finish = resolve;
    });
  workspace.requestFlash();
  const pending = workspace.flash();
  state.setDevices({ revision: 1, selected_device_id: null, devices: [], busy: false });
  assert.equal(state.busy.value, true);
  assert.equal(workspace.locked.value, true);
  workspace.requestFlash();
  await workspace.flash();
  assert.equal(workspace.confirmation.value, null);
  finish(f.prepared);
  await pending;
  assert.equal(f.writes.length, 1);
  assert.equal(state.busy.value, false);
  workspace.dispose();
});

test("desktop disk IPC subscribes before dispatch and releases the listener", async () => {
  const events = [];
  const calls = [];
  let listener;
  let stopped = false;
  const client = createDesktopDiskClient({
    async listen(name, callback) {
      assert.equal(name, "disk-progress");
      listener = callback;
      return () => {
        stopped = true;
      };
    },
    async invoke(command, args) {
      calls.push([command, args]);
      assert.ok(listener);
      listener({
        payload: {
          operation_id: args.operationId,
          event: { stage: "write", completed: 512, total: 1024, message: "Writing" },
        },
      });
      return undefined;
    },
  });
  await client.flash("plan", disk.id, (event) => events.push(event));
  assert.equal(calls[0][0], "disk_flash");
  assert.deepEqual(calls[0][1], {
    planId: "plan",
    confirmation: disk.id,
    operationId: calls[0][1].operationId,
  });
  assert.match(calls[0][1].operationId, /^[0-9a-f-]{36}$/);
  assert.equal(events[0].stage, "write");
  assert.equal(stopped, true);
});

test("desktop cancellation and progress are bound to the exact operation ID", async () => {
  const calls = [];
  const events = [];
  let listener;
  let complete;
  const client = createDesktopDiskClient({
    async listen(_name, callback) {
      listener = callback;
      return () => {};
    },
    async invoke(command, args) {
      calls.push([command, args]);
      if (command === "disk_prepare")
        return new Promise((resolve) => {
          complete = resolve;
        });
    },
  });
  const pending = client.prepare("image.img", disk.id, (event) => events.push(event));
  await new Promise(setImmediate);
  const operationId = calls[0][1].operationId;
  await client.cancel();
  assert.deepEqual(calls[1], ["disk_cancel", { operationId }]);
  const event = { stage: "write", completed: 1, total: 2, message: "Writing" };
  listener({ payload: { operation_id: "obsolete", event } });
  assert.deepEqual(events, []);
  listener({ payload: { operation_id: operationId, event } });
  assert.deepEqual(events, [event]);
  complete({});
  await pending;
});

test("cancelling before the progress subscription completes prevents write dispatch", async () => {
  let subscribed;
  let stopped = false;
  const calls = [];
  const client = createDesktopDiskClient({
    listen: () =>
      new Promise((resolve) => {
        subscribed = resolve;
      }),
    async invoke(...args) {
      calls.push(args);
    },
  });
  const pending = client.flash("plan", disk.id, () => {});
  await client.cancel();
  subscribed(() => {
    stopped = true;
  });
  await assert.rejects(pending, { code: "cancelled" });
  assert.deepEqual(calls, []);
  assert.equal(stopped, true);
});
