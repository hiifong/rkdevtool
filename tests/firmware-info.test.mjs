import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { effectScope, ref } from "vue";
import { useFirmwareInfo } from "../packages/ui/src/composables/useFirmwareInfo.ts";

const metadata = (name) => ({
  format: "RKFW",
  firmware_version: `fw-${name}`,
  loader_version: `loader-${name}`,
  chip_family: `chip-${name}`,
});
const settle = () => new Promise((resolve) => queueMicrotask(resolve));

function createFixture(initialPath = "") {
  const scope = effectScope();
  const path = ref(initialPath);
  const requests = [];
  const errors = [];
  const info = scope.run(() =>
    useFirmwareInfo(
      path,
      (selected) =>
        new Promise((resolve, reject) => {
          requests.push({ path: selected, resolve, reject });
        }),
      (error) => errors.push(error),
    ),
  );
  return { scope, path, requests, errors, info };
}

test("opening or refreshing an empty firmware path performs no IO and keeps all fields empty", async () => {
  const fixture = createFixture("   ");
  await fixture.info.refreshFirmwareInfo();
  assert.equal(fixture.requests.length, 0);
  assert.equal(fixture.info.firmwareVersion.value, "");
  assert.equal(fixture.info.loaderVersion.value, "");
  assert.equal(fixture.info.chipInfo.value, "");
  fixture.scope.stop();
});

test("mounting and manually refreshing load chip information exclusively from firmware metadata", async () => {
  const fixture = createFixture(" /images/update.img ");
  assert.equal(fixture.requests[0].path, "/images/update.img");
  fixture.requests[0].resolve(metadata("A"));
  await settle();
  assert.equal(fixture.info.firmwareVersion.value, "fw-A");
  assert.equal(fixture.info.loaderVersion.value, "loader-A");
  assert.equal(fixture.info.chipInfo.value, "chip-A");
  const refresh = fixture.info.refreshFirmwareInfo();
  assert.equal(fixture.requests[1].path, "/images/update.img");
  fixture.requests[1].resolve(metadata("B"));
  await refresh;
  assert.equal(fixture.info.chipInfo.value, "chip-B");
  assert.deepEqual(fixture.errors, []);
  fixture.scope.stop();
});

test("selecting B after A prevents A's slower metadata from overwriting B", async () => {
  const fixture = createFixture("A.img");
  fixture.path.value = "B.img";
  fixture.requests[1].resolve(metadata("B"));
  await settle();
  fixture.requests[0].resolve(metadata("A"));
  await settle();
  assert.equal(fixture.info.firmwareVersion.value, "fw-B");
  assert.equal(fixture.info.loaderVersion.value, "loader-B");
  assert.equal(fixture.info.chipInfo.value, "chip-B");
  fixture.scope.stop();
});

test("clearing a path clears all metadata and invalidates a pending file parse", async () => {
  const fixture = createFixture("A.img");
  fixture.path.value = "";
  fixture.requests[0].resolve(metadata("A"));
  await settle();
  assert.equal(fixture.info.firmwareVersion.value, "");
  assert.equal(fixture.info.loaderVersion.value, "");
  assert.equal(fixture.info.chipInfo.value, "");
  assert.equal(fixture.requests.length, 1);
  fixture.scope.stop();
});

test("a newer manual refresh wins over an older parse of the same file", async () => {
  const fixture = createFixture("A.img");
  const refresh = fixture.info.refreshFirmwareInfo();
  fixture.requests[1].resolve(metadata("new"));
  await refresh;
  fixture.requests[0].resolve(metadata("old"));
  await settle();
  assert.equal(fixture.info.chipInfo.value, "chip-new");
  fixture.scope.stop();
});

test("only the current manual file error is reported; stale and automatic errors stay silent", async () => {
  const fixture = createFixture("A.img");
  const staleRefresh = fixture.info.refreshFirmwareInfo();
  fixture.path.value = "B.img";
  fixture.requests[0].reject(new Error("Older automatic parse"));
  fixture.requests[1].reject(new Error("Older manual parse"));
  fixture.requests[2].reject(new Error("Automatic parse"));
  await staleRefresh;
  await settle();
  assert.deepEqual(fixture.errors, []);
  const refresh = fixture.info.refreshFirmwareInfo();
  const fileError = new Error("Firmware file not found: B.img");
  fixture.requests[3].reject(fileError);
  await refresh;
  assert.deepEqual(fixture.errors, [fileError]);
  assert.equal(fixture.info.chipInfo.value, "");
  fixture.scope.stop();
});

test("leaving the page invalidates pending parses and cannot update the disposed view", async () => {
  const fixture = createFixture("A.img");
  fixture.scope.stop();
  fixture.requests[0].resolve(metadata("A"));
  await settle();
  assert.equal(fixture.info.chipInfo.value, "");
  await fixture.info.refreshFirmwareInfo();
  assert.equal(fixture.requests.length, 1);
  assert.deepEqual(fixture.errors, []);
});
