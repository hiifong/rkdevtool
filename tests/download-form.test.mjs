import "../scripts/register-typescript.mjs";
import { beforeEach, test } from "node:test";
import assert from "node:assert/strict";
import { effectScope } from "vue";
import { useDownloadForm } from "../packages/ui/src/composables/useDownloadForm.ts";

const storageKey = "rkdevtool-download-form";
const stored = new Map();
globalThis.localStorage = {
  getItem: (key) => stored.get(key) ?? null,
  setItem: (key, value) => stored.set(key, value),
};
beforeEach(() => stored.clear());

function createFixture(t) {
  const scope = effectScope();
  const form = scope.run(() => useDownloadForm());
  t.after(() => scope.stop());
  return form;
}

function emptyRow(id) {
  return { id, enabled: true, storage: "", address: "0x00000000", name: "", path: "" };
}

function saveForm(rows, selectedRowId, forceByAddress = false) {
  stored.set(storageKey, JSON.stringify({ version: 1, rows, selectedRowId, forceByAddress }));
}

const partitionTable = {
  storage: { no: 2, name: "EMMC" },
  partitions: [
    { name: "boot", address: "0x00008000" },
    { name: "rootfs", address: "0x00058000" },
  ],
};

test("a new download form starts with one selected blank row and adds matching defaults", (t) => {
  const form = createFixture(t);
  assert.deepEqual(form.rows.value, [emptyRow(1)]);
  assert.equal(form.selectedRowId.value, 1);
  form.addRow();
  assert.deepEqual(form.rows.value, [emptyRow(1), emptyRow(2)]);
  assert.equal(form.selectedRowId.value, 1);
});

test("a saved empty form restores a usable row and retains its address mode", (t) => {
  saveForm([], null, true);
  const form = createFixture(t);
  assert.deepEqual(form.rows.value, [emptyRow(1)]);
  assert.equal(form.selectedRowId.value, 1);
  assert.equal(form.forceByAddress.value, true);
  form.rows.value[0].path = "/images/boot.img";
  const restored = createFixture(t);
  assert.equal(restored.rows.value[0].path, "/images/boot.img");
  assert.equal(restored.selectedRowId.value, 1);
  restored.addRow();
  assert.equal(restored.rows.value[1].id, 2);
});

test("nonempty saved rows and options survive restoration and reserve existing IDs", (t) => {
  const rows = [
    { ...emptyRow(4), name: "Loader", path: "/images/MiniLoaderAll.bin" },
    { ...emptyRow(9), enabled: false, name: "custom", storage: "SPINAND", address: "0x2000" },
  ];
  saveForm(rows, 9, true);
  const form = createFixture(t);
  assert.deepEqual(form.rows.value, rows);
  assert.equal(form.selectedRowId.value, 9);
  assert.equal(form.forceByAddress.value, true);
  form.addRow();
  assert.deepEqual(form.rows.value[2], emptyRow(10));
  const restored = createFixture(t);
  assert.deepEqual(restored.rows.value, [...rows, emptyRow(10)]);
  assert.equal(restored.selectedRowId.value, 9);
});

test("clearing download rows persists one blank selection and restarts row IDs consistently", (t) => {
  saveForm([{ ...emptyRow(8), name: "boot", path: "boot.img" }], 8, true);
  const form = createFixture(t);
  form.clearRows();
  assert.deepEqual(form.rows.value, [emptyRow(1)]);
  assert.equal(form.selectedRowId.value, 1);
  assert.equal(form.forceByAddress.value, true);
  const restored = createFixture(t);
  assert.deepEqual(restored.rows.value, [emptyRow(1)]);
  assert.equal(restored.selectedRowId.value, 1);
  restored.addRow();
  assert.deepEqual(restored.rows.value, [emptyRow(1), emptyRow(2)]);
});

test("removing the final saved row persists a replacement that remains selected after reload", (t) => {
  saveForm([{ ...emptyRow(7), name: "boot", path: "boot.img" }], 7);
  const form = createFixture(t);
  form.removeRow(7);
  assert.deepEqual(form.rows.value, [emptyRow(1)]);
  assert.equal(form.selectedRowId.value, 1);
  const restored = createFixture(t);
  assert.deepEqual(restored.rows.value, [emptyRow(1)]);
  assert.equal(restored.selectedRowId.value, 1);
  restored.addRow();
  assert.deepEqual(restored.rows.value, [emptyRow(1), emptyRow(2)]);
});

test("partition discovery replaces an untouched placeholder without an extra enabled blank row", (t) => {
  const form = createFixture(t);
  form.fillFromPartitionTable(partitionTable);
  const expected = partitionTable.partitions.map((partition, index) => ({
    ...emptyRow(index + 1),
    ...partition,
    storage: "EMMC",
  }));
  assert.deepEqual(form.rows.value, expected);
  assert.equal(form.selectedRowId.value, 1);
  const restored = createFixture(t);
  assert.deepEqual(restored.rows.value, expected);
  restored.addRow();
  assert.deepEqual(restored.rows.value[2], emptyRow(3));
});

test("partition discovery retains unnamed entries before named partitions", (t) => {
  const form = createFixture(t);
  form.forceByAddress.value = true;
  const partitions = [
    { name: "", address: "0x00001000" },
    { name: "boot", address: "0x00008000" },
  ];
  form.fillFromPartitionTable({ ...partitionTable, partitions });
  assert.deepEqual(
    form.rows.value,
    partitions.map((partition, index) => ({
      ...emptyRow(index + 1),
      ...partition,
      storage: "EMMC",
    })),
  );
  assert.equal(form.selectedRowId.value, 1);
  const restored = createFixture(t);
  assert.deepEqual(restored.rows.value, form.rows.value);
  assert.equal(restored.forceByAddress.value, true);
});

test("partition discovery preserves customized rows and paths while removing unused placeholders", (t) => {
  const rows = [
    { ...emptyRow(2), storage: "SPINAND" },
    { ...emptyRow(3), address: "0x00001000" },
    { ...emptyRow(4), path: "/images/chosen.img" },
    { ...emptyRow(5), enabled: false },
    { ...emptyRow(6), name: "custom" },
    { ...emptyRow(7), name: "boot", path: "/images/boot.img" },
    emptyRow(8),
    emptyRow(9),
  ];
  saveForm(rows, 9);
  const form = createFixture(t);
  form.fillFromPartitionTable(partitionTable);
  assert.deepEqual(form.rows.value.slice(0, 5), rows.slice(0, 5));
  assert.deepEqual(form.rows.value[5], {
    ...rows[5],
    address: partitionTable.partitions[0].address,
    storage: "EMMC",
  });
  assert.deepEqual(form.rows.value[6], {
    ...emptyRow(8),
    ...partitionTable.partitions[1],
    storage: "EMMC",
  });
  assert.equal(form.rows.value.length, 7);
  assert.equal(form.selectedRowId.value, 2);
  assert.deepEqual(JSON.parse(stored.get(storageKey)).rows, form.rows.value);
});

test("an empty partition table leaves the usable blank form unchanged", (t) => {
  const form = createFixture(t);
  form.fillFromPartitionTable({ storage: null, partitions: [] });
  assert.deepEqual(form.rows.value, [emptyRow(1)]);
  assert.equal(form.selectedRowId.value, 1);
});
