<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, useId, useTemplateRef, watch } from "vue";
import AppButton from "../ui/AppButton.vue";
import { useI18n } from "../../i18n";
import { clampCrop, cropBetween, type CropRectangle } from "./screenshotEdit";

const props = withDefaults(defineProps<{ source: string; disabled?: boolean }>(), {
  disabled: false,
});
const emit = defineEmits<{
  save: [image: { dataUrl: string; suggestedName: string }];
  discard: [];
  error: [error: Error];
}>();
const { t } = useI18n();
const id = useId();
const toolbar = useTemplateRef<HTMLDivElement>("toolbar");
const displayedImage = useTemplateRef<HTMLImageElement>("displayedImage");
const cropX = useTemplateRef<HTMLInputElement>("cropX");
const editing = ref(false);
const loaded = ref(false);
const imageWidth = ref(0);
const imageHeight = ref(0);
const editedSource = ref("");
const modified = ref(false);
const crop = ref<CropRectangle>({ x: 0, y: 0, width: 1, height: 1 });
let original: HTMLImageElement | null = null;
let canvas: HTMLCanvasElement | null = null;
let drag: { pointer: number; start: { x: number; y: number } } | null = null;

const selection = computed(() => clampCrop(crop.value, imageWidth.value, imageHeight.value));
const cropChanged = computed(() => {
  const value = selection.value;
  return (
    value.x !== 0 ||
    value.y !== 0 ||
    value.width !== imageWidth.value ||
    value.height !== imageHeight.value
  );
});
const selectionStyle = computed(() => ({
  left: `${(selection.value.x / imageWidth.value) * 100}%`,
  top: `${(selection.value.y / imageHeight.value) * 100}%`,
  width: `${(selection.value.width / imageWidth.value) * 100}%`,
  height: `${(selection.value.height / imageHeight.value) * 100}%`,
}));

function report(error: unknown) {
  emit("error", error instanceof Error ? error : new Error(String(error)));
}
function validDimensions(width: number, height: number) {
  return (
    width >= 1 && height >= 1 && width <= 16_384 && height <= 16_384 && width * height <= 32_000_000
  );
}
function createCanvas(width: number, height: number) {
  if (!validDimensions(width, height)) {
    throw new Error(t("adb.screenshotEdit.imageTooLarge"));
  }
  const result = document.createElement("canvas");
  result.width = width;
  result.height = height;
  return result;
}
function context(value: HTMLCanvasElement) {
  const result = value.getContext("2d");
  if (!result) throw new Error(t("adb.screenshotEdit.canvasUnavailable"));
  return result;
}
function disposeCanvas() {
  if (canvas) {
    canvas.width = 0;
    canvas.height = 0;
    canvas = null;
  }
}
function commit(next: HTMLCanvasElement, isModified: boolean) {
  const source = next.toDataURL("image/png");
  disposeCanvas();
  canvas = next;
  imageWidth.value = next.width;
  imageHeight.value = next.height;
  crop.value = { x: 0, y: 0, width: next.width, height: next.height };
  editedSource.value = source;
  modified.value = isModified;
}
function reset() {
  if (!original || props.disabled) return;
  try {
    const next = createCanvas(original.naturalWidth, original.naturalHeight);
    context(next).drawImage(original, 0, 0);
    commit(next, false);
  } catch (error) {
    report(error);
  }
}
async function startEditing() {
  if (!loaded.value || props.disabled) return;
  if (!canvas) reset();
  if (!canvas) return;
  editing.value = true;
  await nextTick();
  cropX.value?.focus();
}
async function cancelEditing() {
  if (props.disabled) return;
  reset();
  editing.value = false;
  await nextTick();
  toolbar.value?.querySelector<HTMLButtonElement>("[data-edit-screenshot]")?.focus();
}
function rotate(direction: -1 | 1) {
  if (!canvas || props.disabled) return;
  try {
    const next = createCanvas(canvas.height, canvas.width);
    const draw = context(next);
    draw.translate(next.width / 2, next.height / 2);
    draw.rotate((direction * Math.PI) / 2);
    draw.drawImage(canvas, -canvas.width / 2, -canvas.height / 2);
    commit(next, true);
  } catch (error) {
    report(error);
  }
}
function applyCrop() {
  if (!canvas || !cropChanged.value || props.disabled) return;
  try {
    const { x, y, width, height } = selection.value;
    const next = createCanvas(width, height);
    context(next).drawImage(canvas, x, y, width, height, 0, 0, width, height);
    commit(next, true);
  } catch (error) {
    report(error);
  }
}
function save(edited: boolean) {
  if (!original || !loaded.value || props.disabled) return;
  if (!edited && props.source.startsWith("data:image/png;base64,")) {
    emit("save", { dataUrl: props.source, suggestedName: "screenshot-" + Date.now() + ".png" });
    return;
  }
  if (edited && cropChanged.value) applyCrop();
  let image: HTMLCanvasElement | null = null;
  try {
    if (edited && canvas) image = canvas;
    else {
      image = createCanvas(original.naturalWidth, original.naturalHeight);
      context(image).drawImage(original, 0, 0);
    }
    emit("save", {
      dataUrl: image.toDataURL("image/png"),
      suggestedName: `screenshot${edited && modified.value ? "-edited" : ""}-${Date.now()}.png`,
    });
  } catch (error) {
    report(error);
  } finally {
    if (image && image !== canvas) {
      image.width = 0;
      image.height = 0;
    }
  }
}
function discard() {
  if (!props.disabled) emit("discard");
}
function point(event: PointerEvent) {
  const bounds = displayedImage.value?.getBoundingClientRect();
  if (!bounds || !bounds.width || !bounds.height) return null;
  return {
    x: ((event.clientX - bounds.left) / bounds.width) * imageWidth.value,
    y: ((event.clientY - bounds.top) / bounds.height) * imageHeight.value,
  };
}
function startCrop(event: PointerEvent) {
  if (!editing.value || props.disabled || event.button !== 0 || !event.isPrimary) return;
  const start = point(event);
  if (!start) return;
  event.preventDefault();
  drag = { pointer: event.pointerId, start };
  (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
  crop.value = cropBetween(start, start, imageWidth.value, imageHeight.value);
}
function moveCrop(event: PointerEvent) {
  if (!drag || drag.pointer !== event.pointerId) return;
  const end = point(event);
  if (end) crop.value = cropBetween(drag.start, end, imageWidth.value, imageHeight.value);
}
function endCrop(event: PointerEvent) {
  if (!drag || drag.pointer !== event.pointerId) return;
  moveCrop(event);
  drag = null;
  const target = event.currentTarget as HTMLElement;
  if (target.hasPointerCapture(event.pointerId)) target.releasePointerCapture(event.pointerId);
}
function normalizeSelection() {
  crop.value = selection.value;
}

watch(
  () => props.source,
  (source, _previous, onCleanup) => {
    let disposed = false;
    const image = new Image();
    original = null;
    loaded.value = false;
    imageWidth.value = 0;
    imageHeight.value = 0;
    editing.value = false;
    modified.value = false;
    editedSource.value = "";
    disposeCanvas();
    onCleanup(() => {
      disposed = true;
      image.onload = null;
      image.onerror = null;
      image.src = "";
    });
    if (!source.startsWith("blob:") && !source.startsWith("data:image/png;base64,")) {
      report(new Error(t("adb.screenshotEdit.invalidImage")));
      return;
    }
    image.onload = () => {
      if (disposed) return;
      if (!validDimensions(image.naturalWidth, image.naturalHeight)) {
        report(new Error(t("adb.screenshotEdit.imageTooLarge")));
        return;
      }
      original = image;
      imageWidth.value = image.naturalWidth;
      imageHeight.value = image.naturalHeight;
      crop.value = { x: 0, y: 0, width: image.naturalWidth, height: image.naturalHeight };
      loaded.value = true;
    };
    image.onerror = () => {
      if (!disposed) report(new Error(t("adb.screenshotEdit.invalidImage")));
    };
    image.src = source;
  },
  { immediate: true },
);

onBeforeUnmount(() => {
  drag = null;
  original = null;
  disposeCanvas();
});
</script>

<template>
  <section
    class="adb-shot"
    :aria-label="t('adb.screenPreview')"
    @keydown.esc="editing && cancelEditing()"
  >
    <div ref="toolbar" class="adb-shot__toolbar">
      <span class="adb-shot__dimensions" aria-live="polite"
        >{{ imageWidth }} × {{ imageHeight }} px</span
      >
      <span class="adb-shot__spacer" />
      <AppButton
        :disabled="disabled"
        :title="t('adb.screenshotEdit.discardHint')"
        @click="discard"
        >{{ t("adb.screenshotEdit.discard") }}</AppButton
      >
      <template v-if="!editing">
        <AppButton data-edit-screenshot :disabled="disabled || !loaded" @click="startEditing">
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="m16 3 5 5M4 20l4-1L21 6l-5-5L3 14l-1 8Z" />
          </svg>
          {{ t("adb.screenshotEdit.edit") }}
        </AppButton>
        <AppButton variant="primary" :disabled="disabled || !loaded" @click="save(false)">{{
          t("adb.screenshotEdit.saveOriginal")
        }}</AppButton>
      </template>
      <template v-else>
        <AppButton
          :disabled="disabled"
          :title="t('adb.screenshotEdit.rotateLeft')"
          :aria-label="t('adb.screenshotEdit.rotateLeft')"
          @click="rotate(-1)"
        >
          <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 10a9 9 0 1 1 2 8M3 4v6h6" /></svg>
        </AppButton>
        <AppButton
          :disabled="disabled"
          :title="t('adb.screenshotEdit.rotateRight')"
          :aria-label="t('adb.screenshotEdit.rotateRight')"
          @click="rotate(1)"
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M21 10a9 9 0 1 0-2 8M21 4v6h-6" />
          </svg>
        </AppButton>
        <AppButton :disabled="disabled || !modified" @click="reset">{{
          t("adb.screenshotEdit.reset")
        }}</AppButton>
        <AppButton :disabled="disabled" @click="cancelEditing">{{
          t("adb.screenshotEdit.cancel")
        }}</AppButton>
        <AppButton variant="primary" :disabled="disabled || !loaded" @click="save(true)">{{
          t("adb.screenshotEdit.saveEdited")
        }}</AppButton>
      </template>
    </div>
    <fieldset v-if="editing" class="adb-shot__crop" :disabled="disabled">
      <legend>{{ t("adb.screenshotEdit.crop") }}</legend>
      <label :for="`${id}-x`"
        >X<input
          :id="`${id}-x`"
          ref="cropX"
          v-model.number="crop.x"
          type="number"
          min="0"
          :max="imageWidth - 1"
          step="1"
          @change="normalizeSelection"
      /></label>
      <label :for="`${id}-y`"
        >Y<input
          :id="`${id}-y`"
          v-model.number="crop.y"
          type="number"
          min="0"
          :max="imageHeight - 1"
          step="1"
          @change="normalizeSelection"
      /></label>
      <label :for="`${id}-width`"
        >{{ t("adb.screenshotEdit.width")
        }}<input
          :id="`${id}-width`"
          v-model.number="crop.width"
          type="number"
          min="1"
          :max="imageWidth - selection.x"
          step="1"
          @change="normalizeSelection"
      /></label>
      <label :for="`${id}-height`"
        >{{ t("adb.screenshotEdit.height")
        }}<input
          :id="`${id}-height`"
          v-model.number="crop.height"
          type="number"
          min="1"
          :max="imageHeight - selection.y"
          step="1"
          @change="normalizeSelection"
      /></label>
      <AppButton :disabled="disabled || !cropChanged" @click="applyCrop">{{
        t("adb.screenshotEdit.applyCrop")
      }}</AppButton>
      <p :id="`${id}-hint`">{{ t("adb.screenshotEdit.cropHint") }}</p>
    </fieldset>
    <div class="adb-shot__preview">
      <div
        class="adb-shot__surface"
        :class="{ 'adb-shot__surface--editing': editing }"
        :aria-describedby="editing ? `${id}-hint` : undefined"
        @pointerdown="startCrop"
        @pointermove="moveCrop"
        @pointerup="endCrop"
        @pointercancel="endCrop"
      >
        <img
          v-if="loaded"
          ref="displayedImage"
          :src="editedSource || source"
          :alt="t('adb.screenPreview')"
          draggable="false"
        />
        <div
          v-if="editing && loaded"
          class="adb-shot__selection"
          :style="selectionStyle"
          aria-hidden="true"
        />
      </div>
    </div>
  </section>
</template>

<style scoped>
.adb-shot {
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-width: 0;
}
.adb-shot__toolbar {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 8px;
}
.adb-shot__dimensions {
  color: var(--color-text-secondary);
  font-size: 12px;
  font-variant-numeric: tabular-nums;
}
.adb-shot__spacer {
  flex: 1;
}
.adb-shot__toolbar svg {
  width: 16px;
  height: 16px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.8;
  stroke-linecap: round;
  stroke-linejoin: round;
  margin-inline-end: 6px;
}
.adb-shot__toolbar button[aria-label] {
  padding-inline: 10px;
}
.adb-shot__toolbar button[aria-label] svg {
  margin: 0;
}
.adb-shot__crop {
  display: flex;
  align-items: flex-end;
  flex-wrap: wrap;
  gap: 10px;
  min-width: 0;
  padding: 12px;
  margin: 0;
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-md);
  background: var(--color-surface);
}
.adb-shot__crop legend {
  padding: 0 4px;
  color: var(--color-text-secondary);
  font-size: 12px;
}
.adb-shot__crop label {
  display: flex;
  flex-direction: column;
  gap: 4px;
  color: var(--color-text-secondary);
  font-size: 12px;
}
.adb-shot__crop input {
  width: 82px;
  height: 36px;
  box-sizing: border-box;
  padding: 6px 8px;
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-md);
  background: var(--color-surface);
  color: var(--color-text-primary);
  font: inherit;
  font-variant-numeric: tabular-nums;
}
.adb-shot__crop input:focus-visible {
  outline: 2px solid var(--color-primary);
  outline-offset: 2px;
}
.adb-shot__crop p {
  flex-basis: 100%;
  margin: 0;
  color: var(--color-text-secondary);
  font-size: 12px;
}
.adb-shot__preview {
  display: flex;
  justify-content: center;
  min-width: 0;
  padding: 16px;
  border: 1px solid var(--color-border);
  border-radius: var(--border-radius-md);
  background-color: var(--color-surface);
  overflow: hidden;
}
.adb-shot__surface {
  position: relative;
  display: inline-block;
  max-width: 100%;
  line-height: 0;
  overflow: hidden;
}
.adb-shot__surface img {
  display: block;
  max-width: 100%;
  max-height: 60vh;
  width: auto;
  height: auto;
  object-fit: contain;
}
.adb-shot__surface--editing {
  touch-action: none;
  cursor: crosshair;
  user-select: none;
}
.adb-shot__selection {
  position: absolute;
  box-sizing: border-box;
  border: 2px solid var(--color-primary);
  box-shadow: 0 0 0 9999px #0007;
  pointer-events: none;
}
</style>
