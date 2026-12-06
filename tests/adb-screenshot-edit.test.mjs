import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { clampCrop, cropBetween } from "../packages/ui/src/components/adb/screenshotEdit.ts";

test("crop selections clamp manual coordinates and dimensions to actual pixels", () => {
  assert.deepEqual(clampCrop({ x: 99, y: 49, width: 50, height: 50 }, 100, 50), {
    x: 99,
    y: 49,
    width: 1,
    height: 1,
  });
  assert.deepEqual(clampCrop({ x: -10, y: -2, width: 200, height: 300 }, 100, 50), {
    x: 0,
    y: 0,
    width: 100,
    height: 50,
  });
  assert.deepEqual(clampCrop({ x: Number.NaN, y: Infinity, width: 0, height: -1 }, 100, 50), {
    x: 0,
    y: 0,
    width: 1,
    height: 1,
  });
});

test("crop dragging works in either direction and contains the full selected pixel area", () => {
  assert.deepEqual(cropBetween({ x: 80.9, y: 44.2 }, { x: 10.1, y: 5.8 }, 100, 50), {
    x: 10,
    y: 5,
    width: 71,
    height: 40,
  });
  assert.deepEqual(cropBetween({ x: 10.1, y: 5.8 }, { x: 80.9, y: 44.2 }, 100, 50), {
    x: 10,
    y: 5,
    width: 71,
    height: 40,
  });
});

test("dragging past the image edges and clicking a single pixel remain valid", () => {
  assert.deepEqual(cropBetween({ x: 200, y: 70 }, { x: -30, y: -5 }, 100, 50), {
    x: 0,
    y: 0,
    width: 100,
    height: 50,
  });
  assert.deepEqual(cropBetween({ x: 100, y: 50 }, { x: 100, y: 50 }, 100, 50), {
    x: 99,
    y: 49,
    width: 1,
    height: 1,
  });
});
