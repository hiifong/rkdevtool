import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { createAppDialog } from "../packages/ui/src/composables/useAppDialog.ts";

test("messages queue until the active dialog is dismissed", async () => {
  const dialog = createAppDialog();
  let firstClosed = false;
  let secondClosed = false;
  const first = dialog.message("First", { title: "Storage", highlight: "EMMC" }).then(() => {
    firstClosed = true;
  });
  const second = dialog.message("Second", { title: "Information" }).then(() => {
    secondClosed = true;
  });
  assert.deepEqual(dialog.currentMessage.value, {
    text: "First",
    title: "Storage",
    highlight: "EMMC",
  });
  assert.equal(firstClosed, false);
  assert.equal(secondClosed, false);
  dialog.close();
  await first;
  assert.equal(firstClosed, true);
  assert.equal(secondClosed, false);
  assert.equal(dialog.currentMessage.value.text, "Second");
  dialog.close();
  await second;
  assert.equal(secondClosed, true);
  assert.equal(dialog.currentMessage.value, null);
});

test("disposing the host settles pending callers and prevents orphaned dialogs", async () => {
  const dialog = createAppDialog();
  const pending = [
    dialog.message("First", { title: "A" }),
    dialog.message("Second", { title: "B" }),
  ];
  dialog.dispose();
  await Promise.all(pending);
  assert.equal(dialog.currentMessage.value, null);
  await dialog.message("After disposal", { title: "C" });
  dialog.close();
  assert.equal(dialog.currentMessage.value, null);
});
