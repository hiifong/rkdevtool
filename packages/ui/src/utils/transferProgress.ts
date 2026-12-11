export interface TransferProgressSnapshot {
  bytesPerSecond: number | null;
  remainingSeconds: number | null;
}

const byteStages = new Set(["decompress", "hash_source", "check_source", "write", "verify"]);
const windowMs = 5_000;
const warmupMs = 500;
const sampleIntervalMs = 250;
const emptySnapshot = (): TransferProgressSnapshot => ({
  bytesPerSecond: null,
  remainingSeconds: null,
});

interface Sample {
  at: number;
  bytes: number;
}

/** Stage-local measurements; the caller supplies a monotonic clock and its timer. */
export function createTransferProgress() {
  let stage: string | undefined;
  let total: number | undefined;
  let completed = 0;
  let advanced = false;
  let samples: Sample[] = [];

  function reset() {
    stage = undefined;
    total = undefined;
    completed = 0;
    advanced = false;
    samples = [];
  }

  function trim(nowMs: number) {
    // Keep one sample before the window for interpolation at its boundary.
    while (samples.length > 1 && samples[1]!.at <= nowMs - windowMs) samples.shift();
  }

  function recordSample(nowMs: number) {
    const sample = { at: nowMs, bytes: completed };
    if (samples[samples.length - 1]?.at === nowMs) {
      samples[samples.length - 1] = sample;
    } else if (samples.length > 1 && nowMs - samples[samples.length - 2]!.at < sampleIntervalMs) {
      // Coalesce very frequent events, retaining the initial baseline and the
      // newest count; memory usage stays bounded even for fast local storage.
      samples[samples.length - 1] = sample;
    } else {
      samples.push(sample);
    }
    trim(nowMs);
  }

  function update(
    nextStage: string,
    nextCompleted: number,
    nextTotal: number | undefined,
    nowMs: number,
  ) {
    if (
      !byteStages.has(nextStage) ||
      !Number.isFinite(nowMs) ||
      nowMs < 0 ||
      !Number.isFinite(nextCompleted) ||
      nextCompleted < 0 ||
      (nextTotal !== undefined && (!Number.isFinite(nextTotal) || nextTotal < 0))
    ) {
      reset();
      return;
    }
    const normalizedTotal = nextTotal && nextTotal > 0 ? nextTotal : undefined;
    const latest = samples[samples.length - 1];
    if (
      stage !== nextStage ||
      total !== normalizedTotal ||
      nextCompleted < completed ||
      (latest && nowMs < latest.at)
    ) {
      reset();
    }
    stage = nextStage;
    total = normalizedTotal;
    advanced ||= samples.length > 0 && nextCompleted > completed;
    completed = nextCompleted;
    recordSample(nowMs);
  }

  function snapshot(nowMs: number): TransferProgressSnapshot {
    const previous = samples[samples.length - 1];
    if (!stage || !previous || !Number.isFinite(nowMs) || nowMs < previous.at)
      return emptySnapshot();
    // Timer ticks observe an unchanged count too. Recording that observation
    // keeps resumed progress from being spread across an arbitrarily long stall.
    recordSample(nowMs);
    const latest = samples[samples.length - 1]!;
    const first = samples[0]!;
    const start = Math.max(first.at, nowMs - windowMs);
    const elapsed = nowMs - start;
    const remaining = total === undefined ? null : Math.max(0, total - completed);
    if (!advanced || elapsed < warmupMs) {
      return { bytesPerSecond: null, remainingSeconds: remaining === 0 ? 0 : null };
    }

    let baseline = first.bytes;
    if (start >= latest.at) {
      baseline = latest.bytes;
    } else {
      for (let index = 1; index < samples.length; index++) {
        const right = samples[index]!;
        if (right.at < start) continue;
        const left = samples[index - 1]!;
        const fraction = (start - left.at) / (right.at - left.at);
        baseline = left.bytes + (right.bytes - left.bytes) * fraction;
        break;
      }
    }
    const rate = ((completed - baseline) * 1_000) / elapsed;
    if (!Number.isFinite(rate) || rate < 0) return emptySnapshot();
    const estimate = remaining !== null && rate > 0 ? remaining / rate : null;
    return {
      bytesPerSecond: rate,
      remainingSeconds:
        remaining === 0 ? 0 : estimate !== null && Number.isFinite(estimate) ? estimate : null,
    };
  }

  return { reset, update, snapshot };
}
