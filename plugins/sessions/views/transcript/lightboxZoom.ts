export const LIGHTBOX_MIN_ZOOM_DESKTOP = 0.5;
export const LIGHTBOX_MIN_ZOOM_MOBILE = 1.0;
export const LIGHTBOX_MAX_ZOOM = 6.0;
export const LIGHTBOX_DOUBLE_TAP_ZOOM = 2.5;
export const LIGHTBOX_STEP_FACTOR = 1.25;
export const LIGHTBOX_ARROW_PAN_STEP = 48;

export interface LightboxSize {
  width: number;
  height: number;
}

export interface LightboxPoint {
  x: number;
  y: number;
}

export function clampZoomScale(
  scale: number,
  minZoom: number,
  maxZoom: number = LIGHTBOX_MAX_ZOOM,
): number {
  if (!Number.isFinite(scale)) return minZoom;
  return Math.max(minZoom, Math.min(maxZoom, scale));
}

export function fitImageSize(
  natural: LightboxSize | null,
  maxW: number,
  maxH: number,
): LightboxSize {
  const safeMaxW = Math.max(1, maxW);
  const safeMaxH = Math.max(1, maxH);
  if (
    !natural ||
    !Number.isFinite(natural.width) ||
    !Number.isFinite(natural.height) ||
    natural.width <= 0 ||
    natural.height <= 0
  ) {
    return { width: safeMaxW, height: safeMaxH };
  }
  const scale = Math.min(safeMaxW / natural.width, safeMaxH / natural.height);
  return {
    width: Math.max(1, natural.width * scale),
    height: Math.max(1, natural.height * scale),
  };
}

export function wheelZoomFactor(
  deltaY: number,
  deltaMode: "points" | "lines",
): number {
  if (!Number.isFinite(deltaY) || deltaY === 0) return 1;
  const pointsY = deltaMode === "lines" ? deltaY * 24 : deltaY;
  const exponent = Math.max(-0.5, Math.min(0.5, -pointsY * 0.004));
  return Math.exp(exponent);
}

/**
 * Returns the unzoomed scroll-content center point to pass to `ScrollRef.zoomTo`
 * so `cursorContent` remains aligned under `cursorViewport` at `nextScale`.
 */
export function anchoredZoomTarget(
  cursorContent: LightboxPoint,
  cursorViewport: LightboxPoint,
  viewport: LightboxSize,
  nextScale: number,
): LightboxPoint {
  const safeScale = Math.max(0.01, nextScale);
  return {
    x: cursorContent.x - (cursorViewport.x - viewport.width / 2) / safeScale,
    y: cursorContent.y - (cursorViewport.y - viewport.height / 2) / safeScale,
  };
}
