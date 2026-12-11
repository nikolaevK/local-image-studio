// Mirrors crates/studio-core/src/params.rs. The Rust side is the authority;
// this copy only keeps the UI from offering sizes the core would reject.
export const SIDE_STEP = 16;
export const SIDE_MIN = 256;
export const SIDE_MAX = 8192;
export const MAX_AREA = 4096 * 4096;
export const REF_TOKEN_BUDGET = 20480;

export const ASPECTS: { label: string; w: number; h: number }[] = [
  { label: "1:1", w: 1, h: 1 },
  { label: "4:5", w: 4, h: 5 },
  { label: "3:4", w: 3, h: 4 },
  { label: "2:3", w: 2, h: 3 },
  { label: "9:16", w: 9, h: 16 },
  { label: "4:3", w: 4, h: 3 },
  { label: "3:2", w: 3, h: 2 },
  { label: "16:9", w: 16, h: 9 },
  { label: "21:9", w: 21, h: 9 },
];

export const TIERS: { label: string; base: number }[] = [
  { label: "1K", base: 1024 },
  { label: "2K", base: 2048 },
  { label: "4K", base: 4096 },
];

const roundTo = (v: number, step: number) => Math.max(1, Math.round(v / step)) * step;
const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

export function sizeFor(aw: number, ah: number, base: number): [number, number] {
  const area = base * base;
  const ratio = clamp(aw / ah, 1 / 6, 6);
  let w = clamp(roundTo(Math.sqrt(area * ratio), SIDE_STEP), SIDE_MIN, SIDE_MAX);
  let h = clamp(roundTo(Math.sqrt(area / ratio), SIDE_STEP), SIDE_MIN, SIDE_MAX);
  const over = () => w * h > MAX_AREA || Math.max(w, h) / Math.min(w, h) > 6;
  while (over()) {
    if (w >= h) w -= SIDE_STEP;
    else h -= SIDE_STEP;
  }
  return [w, h];
}

// Whether two sizes have the same shape, give or take the rounding of sizes
// to the 16 px grid.
export function sameShape(a: [number, number], b: [number, number]): boolean {
  return Math.abs(a[0] / a[1] / (b[0] / b[1]) - 1) < 0.035;
}

// The size a reference is read at for a picture of `outputArea` pixels: its
// own, or scaled down to that area (at least a megapixel).
export function capReference(w: number, h: number, outputArea: number): [number, number] {
  const cap = Math.max(outputArea, 1024 * 1024);
  if (w * h <= cap * 1.25) return [w, h];
  const scale = Math.sqrt(cap / (w * h));
  const snap = (v: number) => Math.max(1, Math.floor(Math.floor(v * scale) / 32)) * 32;
  return [snap(w), snap(h)];
}

// Tokens a reference costs at the size the engine encodes it at: scaled down
// to at most 4096 x 4096 px of area, then snapped down to the 32 px grid.
export function referenceTokens(w: number, h: number): number {
  const scale = Math.min(1, Math.sqrt(MAX_AREA / (w * h)));
  const cells = (v: number) => Math.max(1, Math.floor(Math.floor(v * scale) / 32));
  return cells(w) * cells(h);
}
