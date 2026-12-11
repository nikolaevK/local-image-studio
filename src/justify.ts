/** A row of the gallery: items `start` to `end` (exclusive), all `height` px tall. */
export interface Row {
  start: number;
  end: number;
  height: number;
}

/**
 * Lays pictures of any shape out in rows, the way photo libraries do: every
 * picture in a row has the same height, none is cropped, and each row fills
 * `width` exactly. `ratios` are width / height, in display order, which is
 * kept. A row ends where its height comes closest to `target`, so heights stay
 * near it whatever the mix of shapes. The last row is not stretched to fill,
 * unless it is all but full already.
 */
export function justify(ratios: number[], width: number, target: number, gap: number): Row[] {
  const rows: Row[] = [];
  if (width <= 0) return rows;
  // The height at which `count` items whose ratios add up to `sum` fill the width.
  const fill = (count: number, sum: number) => (width - gap * (count - 1)) / sum;
  let start = 0;
  let sum = 0;
  for (let i = 0; i < ratios.length; i++) {
    const without = i > start ? fill(i - start, sum) : Infinity;
    const withIt = fill(i - start + 1, sum + ratios[i]);
    if (withIt > target) {
      sum += ratios[i]; // still taller than wanted: the row takes more
    } else if (without - target < target - withIt) {
      rows.push({ start, end: i, height: without });
      start = i;
      sum = ratios[i];
    } else {
      rows.push({ start, end: i + 1, height: withIt });
      start = i + 1;
      sum = 0;
    }
  }
  if (start < ratios.length) {
    const full = fill(ratios.length - start, sum);
    rows.push({ start, end: ratios.length, height: full > target * 1.15 ? target : full });
  }
  return rows;
}
