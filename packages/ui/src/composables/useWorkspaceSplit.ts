import { computed, onMounted, onUnmounted, ref, type Ref } from "vue";
import {
  DEFAULT_LOG_RATIO,
  restoreWorkspaceLogRatio,
  resolveWorkspaceSplit,
  WORKSPACE_SPLITTER_HEIGHT,
} from "../utils/workspaceSplit";

const STORAGE_KEY = "rkdevtool-workspace-split";

function readLogRatio() {
  try {
    return restoreWorkspaceLogRatio(localStorage.getItem(STORAGE_KEY));
  } catch {
    return DEFAULT_LOG_RATIO;
  }
}

export function useWorkspaceSplit(workspace: Ref<HTMLElement | null>) {
  const preferredRatio = ref(readLogRatio());
  const workspaceHeight = ref(0);
  const minimumMainHeight = ref(240);
  const resizing = ref(false);
  const split = computed(() =>
    resolveWorkspaceSplit(workspaceHeight.value, preferredRatio.value, minimumMainHeight.value),
  );
  const splitStyle = computed(() =>
    workspaceHeight.value > 0
      ? {
          gridTemplateRows: `minmax(0, 1fr) ${WORKSPACE_SPLITTER_HEIGHT}px ${split.value.logHeight}px`,
        }
      : undefined,
  );
  let observer: ResizeObserver | undefined;
  let drag:
    { pointerId: number; element: HTMLElement; startY: number; startHeight: number } | undefined;

  function savePreference() {
    try {
      localStorage.setItem(
        STORAGE_KEY,
        JSON.stringify({ version: 1, logRatio: preferredRatio.value }),
      );
    } catch (error) {
      console.warn("Failed to save workspace split", error);
    }
  }

  function measure() {
    if (!workspace.value) return;
    workspaceHeight.value = workspace.value.getBoundingClientRect().height;
    let fixedHeight = 0;
    for (const element of workspace.value.querySelectorAll<HTMLElement>("[data-workspace-fixed]")) {
      const style = getComputedStyle(element);
      fixedHeight +=
        element.getBoundingClientRect().height +
        (Number.parseFloat(style.marginTop) || 0) +
        (Number.parseFloat(style.marginBottom) || 0);
    }
    // Keep the title, connection notice, action bar and one configuration row usable.
    minimumMainHeight.value = Math.max(240, Math.ceil(fixedHeight) + 120);
  }

  function refreshBounds() {
    measure();
    observer?.disconnect();
    if (!workspace.value) return;
    observer?.observe(workspace.value);
    for (const element of workspace.value.querySelectorAll("[data-workspace-fixed]"))
      observer?.observe(element);
  }

  function setLogHeight(height: number) {
    const { availableHeight, minLogHeight, maxLogHeight } = split.value;
    if (availableHeight <= 0 || minLogHeight === maxLogHeight) return;
    const bounded = Math.min(maxLogHeight, Math.max(minLogHeight, Math.round(height)));
    preferredRatio.value = bounded / availableHeight;
  }

  function startResize(event: PointerEvent) {
    if (
      !event.isPrimary ||
      event.button !== 0 ||
      drag ||
      !(event.currentTarget instanceof HTMLElement)
    )
      return;
    event.preventDefault();
    const element = event.currentTarget;
    element.focus({ preventScroll: true });
    try {
      element.setPointerCapture(event.pointerId);
    } catch {
      return;
    }
    drag = {
      pointerId: event.pointerId,
      element,
      startY: event.clientY,
      startHeight: split.value.logHeight,
    };
    resizing.value = true;
  }

  function moveResize(event: PointerEvent) {
    if (!drag || event.pointerId !== drag.pointerId) return;
    event.preventDefault();
    setLogHeight(drag.startHeight - (event.clientY - drag.startY));
  }

  function stopResize(event?: PointerEvent, persist = true) {
    if (!drag || (event && event.pointerId !== drag.pointerId)) return;
    const previous = drag;
    drag = undefined;
    resizing.value = false;
    if (previous.element.hasPointerCapture(previous.pointerId))
      previous.element.releasePointerCapture(previous.pointerId);
    if (persist) savePreference();
  }

  function resizeWithKeyboard(event: KeyboardEvent) {
    const step = event.shiftKey ? 64 : 24;
    const { logHeight, minLogHeight, maxLogHeight } = split.value;
    let height: number;
    switch (event.key) {
      case "ArrowUp":
        height = logHeight + step;
        break;
      case "ArrowDown":
        height = logHeight - step;
        break;
      case "Home":
        height = minLogHeight;
        break;
      case "End":
        height = maxLogHeight;
        break;
      default:
        return;
    }
    event.preventDefault();
    setLogHeight(height);
    savePreference();
  }

  function resetSplit() {
    preferredRatio.value = DEFAULT_LOG_RATIO;
    savePreference();
  }

  onMounted(() => {
    observer = new ResizeObserver(measure);
    refreshBounds();
  });
  onUnmounted(() => {
    observer?.disconnect();
    stopResize(undefined, false);
  });

  return {
    split,
    splitStyle,
    resizing,
    refreshBounds,
    startResize,
    moveResize,
    stopResize,
    resizeWithKeyboard,
    resetSplit,
  };
}
