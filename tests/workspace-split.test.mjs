import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  DEFAULT_LOG_RATIO,
  resolveWorkspaceSplit,
  restoreWorkspaceLogRatio,
} from "../packages/ui/src/utils/workspaceSplit.ts";

test("the default split gives the main area twice the log area after reserving the handle", () => {
  const split = resolveWorkspaceSplit(750, DEFAULT_LOG_RATIO);
  assert.equal(split.logHeight, 248);
  assert.equal(split.availableHeight - split.logHeight, 496);
});

test("saved ratios require a supported version and a finite fraction", () => {
  assert.equal(restoreWorkspaceLogRatio('{"version":1,"logRatio":0.4}'), 0.4);
  for (const value of [
    null,
    "",
    "{",
    "null",
    "[]",
    '{"version":2,"logRatio":0.4}',
    '{"version":1,"logRatio":0}',
    '{"version":1,"logRatio":1}',
    '{"version":1,"logRatio":"0.4"}',
    '{"version":1,"logRatio":1e999}',
  ]) {
    assert.equal(restoreWorkspaceLogRatio(value), DEFAULT_LOG_RATIO);
  }
});

test("dragging to extremes preserves readable logs and a usable main area", () => {
  const tallLogs = resolveWorkspaceSplit(750, 0.99);
  assert.equal(tallLogs.availableHeight - tallLogs.logHeight, 240);
  assert.equal(resolveWorkspaceSplit(750, 0.01).logHeight, 96);
});

test("wrapped actions and a connection notice can reserve additional main-area space", () => {
  const split = resolveWorkspaceSplit(750, 0.8, 400);
  assert.equal(split.availableHeight - split.logHeight, 400);
  assert.equal(split.logHeight, split.maxLogHeight);
});

test("short windows fit both panes within the available height", () => {
  const split = resolveWorkspaceSplit(200, 0.8);
  assert.ok(split.logHeight > 0);
  assert.ok(split.availableHeight - split.logHeight > 0);
  assert.equal(split.minLogHeight, split.maxLogHeight);
  assert.equal(split.availableHeight, 194);
});

test("window size limits do not replace the saved preference", () => {
  const ratio = restoreWorkspaceLogRatio('{"version":1,"logRatio":0.4}');
  const original = resolveWorkspaceSplit(1000, ratio);
  const narrow = resolveWorkspaceSplit(300, ratio);
  assert.notEqual(narrow.logHeight / narrow.availableHeight, ratio);
  assert.deepEqual(resolveWorkspaceSplit(1000, ratio), original);
});

test("all resize bounds stay finite and inside their workspace budget", () => {
  for (const height of [
    -100,
    0,
    5,
    6,
    7,
    50,
    200,
    400,
    640,
    1000,
    Number.NaN,
    Number.POSITIVE_INFINITY,
  ]) {
    for (const ratio of [0, 0.01, 0.3, 0.99, 1, Number.NaN]) {
      for (const mainMinimum of [0, 240, 500]) {
        const split = resolveWorkspaceSplit(height, ratio, mainMinimum);
        assert.ok(Object.values(split).every(Number.isFinite));
        assert.ok(split.minLogHeight >= 0);
        assert.ok(split.minLogHeight <= split.logHeight);
        assert.ok(split.logHeight <= split.maxLogHeight);
        assert.ok(split.maxLogHeight <= split.availableHeight);
      }
    }
  }
});
