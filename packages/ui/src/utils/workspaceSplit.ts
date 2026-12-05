export const WORKSPACE_SPLITTER_HEIGHT = 6;
export const DEFAULT_LOG_RATIO = 1 / 3;
const MIN_LOG_HEIGHT = 96;

export function restoreWorkspaceLogRatio(serialized: string | null): number {
  try {
    const saved: unknown = JSON.parse(serialized ?? "null");
    if (saved !== null && typeof saved === "object") {
      const preference = saved as Record<string, unknown>;
      if (preference.version === 1 && isLogRatio(preference.logRatio)) return preference.logRatio;
    }
  } catch {
    // Invalid preferences must not prevent the workspace from opening.
  }
  return DEFAULT_LOG_RATIO;
}

function isLogRatio(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value > 0 && value < 1;
}

export function resolveWorkspaceSplit(height: number, logRatio: number, minimumMainHeight = 240) {
  const availableHeight = Math.max(
    0,
    Math.floor(Number.isFinite(height) ? height : 0) - WORKSPACE_SPLITTER_HEIGHT,
  );
  const minimumMain = Number.isFinite(minimumMainHeight)
    ? Math.max(0, Math.ceil(minimumMainHeight))
    : 240;
  // Exceptionally short windows share the remaining space, so neither pane can
  // force the status bar outside the viewport while their normal minima cannot fit.
  const compact = availableHeight < minimumMain + MIN_LOG_HEIGHT;
  const minLogHeight = compact
    ? Math.floor((availableHeight * MIN_LOG_HEIGHT) / (minimumMain + MIN_LOG_HEIGHT))
    : MIN_LOG_HEIGHT;
  const maxLogHeight = compact ? minLogHeight : availableHeight - minimumMain;
  const preferredHeight = availableHeight * (isLogRatio(logRatio) ? logRatio : DEFAULT_LOG_RATIO);
  const logHeight = Math.min(maxLogHeight, Math.max(minLogHeight, Math.round(preferredHeight)));
  return { availableHeight, minLogHeight, maxLogHeight, logHeight };
}
