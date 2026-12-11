import "../scripts/register-typescript.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
const { createTransferProgress } = await import("../packages/ui/src/utils/transferProgress.ts");

function close(actual, expected) {
  assert.ok(Math.abs(actual - expected) < 1e-8, `${actual} differs from ${expected}`);
}
const unknown = { bytesPerSecond: null, remainingSeconds: null };

test("speed and remaining time use stage-local byte deltas after warmup", () => {
  const tracker = createTransferProgress();
  tracker.update("write", 1000, 5000, 0);
  tracker.update("write", 1400, 5000, 400);
  assert.deepEqual(tracker.snapshot(400), unknown);
  tracker.update("write", 2000, 5000, 1000);
  assert.deepEqual(tracker.snapshot(1000), { bytesPerSecond: 1000, remainingSeconds: 3 });
  tracker.update("write", 5000, 5000, 4000);
  assert.deepEqual(tracker.snapshot(4000), { bytesPerSecond: 1000, remainingSeconds: 0 });
});

test("stage changes and non-byte waiting stages discard previous transfer measurements", () => {
  const tracker = createTransferProgress();
  tracker.update("hash_source", 0, 4000, 0);
  tracker.update("hash_source", 2000, 4000, 1000);
  assert.equal(tracker.snapshot(1000).bytesPerSecond, 2000);
  tracker.update("authorize", 0, undefined, 1100);
  assert.deepEqual(tracker.snapshot(100_000), unknown);
  tracker.update("write", 0, 4000, 101_000);
  tracker.update("write", 1000, 4000, 102_000);
  assert.deepEqual(tracker.snapshot(102_000), { bytesPerSecond: 1000, remainingSeconds: 3 });
  tracker.update("verify", 0, 4000, 102_100);
  assert.deepEqual(tracker.snapshot(102_100), unknown);
  tracker.update("completed", 4000, 4000, 103_000);
  assert.deepEqual(tracker.snapshot(103_000), unknown);
});

test("counter restarts and changed totals start a fresh measurement", () => {
  const tracker = createTransferProgress();
  tracker.update("write", 0, 4000, 0);
  tracker.update("write", 2000, 4000, 1000);
  tracker.update("write", 0, 4000, 2000);
  assert.deepEqual(tracker.snapshot(2000), unknown);
  tracker.update("write", 500, 4000, 3000);
  assert.deepEqual(tracker.snapshot(3000), { bytesPerSecond: 500, remainingSeconds: 7 });
  tracker.update("write", 500, 5000, 3100);
  assert.deepEqual(tracker.snapshot(3100), unknown);
  tracker.update("write", 1000, 5000, 4100);
  assert.deepEqual(tracker.snapshot(4100), { bytesPerSecond: 500, remainingSeconds: 8 });
});

test("unknown and zero totals have a speed but cannot claim a remaining duration", () => {
  for (const total of [undefined, 0]) {
    const tracker = createTransferProgress();
    tracker.update("decompress", 0, total, 0);
    tracker.update("decompress", 4096, total, 1000);
    assert.deepEqual(tracker.snapshot(1000), { bytesPerSecond: 4096, remainingSeconds: null });
  }
});

test("rolling speed reflects recent throughput and decays to zero during a stall", () => {
  const tracker = createTransferProgress();
  tracker.update("verify", 0, 100_000, 0);
  tracker.update("verify", 1000, 100_000, 1000);
  tracker.update("verify", 9000, 100_000, 5000);
  tracker.update("verify", 11_000, 100_000, 6000);
  assert.equal(tracker.snapshot(6000).bytesPerSecond, 2000);
  const slowing = tracker.snapshot(8000);
  close(slowing.bytesPerSecond, 1200);
  close(slowing.remainingSeconds, 89_000 / 1200);
  assert.deepEqual(tracker.snapshot(11_000), { bytesPerSecond: 0, remainingSeconds: null });
  tracker.update("verify", 12_000, 100_000, 12_000);
  assert.equal(tracker.snapshot(12_000).bytesPerSecond, 200);
  assert.deepEqual(tracker.snapshot(100_000), { bytesPerSecond: 0, remainingSeconds: null });
  tracker.update("verify", 13_000, 100_000, 101_000);
  assert.equal(tracker.snapshot(101_000).bytesPerSecond, 200);
});

test("frequent progress updates remain measurable and same-time events never divide by zero", () => {
  const tracker = createTransferProgress();
  tracker.update("write", 0, 100_000, 0);
  for (let now = 1; now <= 10_000; now++) tracker.update("write", now, 100_000, now);
  close(tracker.snapshot(10_000).bytesPerSecond, 1000);
  tracker.update("write", 10_001, 100_000, 10_000);
  assert.ok(Number.isFinite(tracker.snapshot(10_000).bytesPerSecond));
});

test("invalid counters and clock inputs cannot produce impossible speed or ETA values", () => {
  for (const [completed, total, now] of [
    [-1, 10, 1],
    [NaN, 10, 1],
    [Infinity, 10, 1],
    [0, -1, 1],
    [0, Infinity, 1],
    [0, NaN, 1],
    [0, 10, -1],
    [0, 10, NaN],
    [0, 10, Infinity],
  ]) {
    const tracker = createTransferProgress();
    tracker.update("write", 0, 100, 0);
    tracker.update("write", 50, 100, 1000);
    tracker.update("write", completed, total, now);
    assert.deepEqual(tracker.snapshot(2000), unknown);
  }
  const tracker = createTransferProgress();
  tracker.update("write", 0, 10, 1000);
  tracker.update("write", 20, 10, 2000);
  assert.deepEqual(tracker.snapshot(NaN), unknown);
  assert.deepEqual(tracker.snapshot(1900), unknown);
  assert.equal(tracker.snapshot(2000).remainingSeconds, 0);
  tracker.update("write", 21, 10, 1500);
  assert.deepEqual(tracker.snapshot(1500), { bytesPerSecond: null, remainingSeconds: 0 });
  tracker.reset();
  assert.deepEqual(tracker.snapshot(4000), unknown);
});
