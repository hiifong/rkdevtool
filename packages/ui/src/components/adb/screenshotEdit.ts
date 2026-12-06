export interface CropRectangle {
  x: number;
  y: number;
  width: number;
  height: number;
}

function integer(value: number, fallback: number): number {
  return Number.isFinite(value) ? Math.trunc(value) : fallback;
}

/** Keep pixel selections inside the current image, including manual input. */
export function clampCrop(
  crop: CropRectangle,
  imageWidth: number,
  imageHeight: number,
): CropRectangle {
  const width = Math.max(1, integer(imageWidth, 1));
  const height = Math.max(1, integer(imageHeight, 1));
  const x = Math.max(0, Math.min(width - 1, integer(crop.x, 0)));
  const y = Math.max(0, Math.min(height - 1, integer(crop.y, 0)));
  return {
    x,
    y,
    width: Math.max(1, Math.min(width - x, integer(crop.width, width - x))),
    height: Math.max(1, Math.min(height - y, integer(crop.height, height - y))),
  };
}

/** A drag can begin at any corner and extend beyond the displayed image. */
export function cropBetween(
  start: { x: number; y: number },
  end: { x: number; y: number },
  width: number,
  height: number,
): CropRectangle {
  const x1 = Math.min(width, Math.max(0, start.x));
  const x2 = Math.min(width, Math.max(0, end.x));
  const y1 = Math.min(height, Math.max(0, start.y));
  const y2 = Math.min(height, Math.max(0, end.y));
  const x = Math.floor(Math.min(x1, x2));
  const y = Math.floor(Math.min(y1, y2));
  return clampCrop(
    { x, y, width: Math.ceil(Math.max(x1, x2)) - x, height: Math.ceil(Math.max(y1, y2)) - y },
    width,
    height,
  );
}
