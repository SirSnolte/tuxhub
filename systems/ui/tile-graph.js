// The shape of the small graph of an overview tile, in pixels of the graph.
// Tested in tests/systems-tile-graph.test.mjs.

"use strict";

const TileGraph = (() => {
  // `values` oldest first; the newest one sits at the right edge, earlier ones
  // one step apart. `floor` is the smallest top of the scale. Returns null
  // when there is nothing to draw.
  function shape(values, { width, height, points, floor }) {
    if (values.length < 2 || !(width > 0) || !(height > 0)) return null;
    const max = Math.max(floor, ...values) * 1.05;
    const step = width / (points - 1);
    // One pixel of room at the top and bottom keeps the stroke inside.
    const xy = values.map((v, i) => [
      Number((width - (values.length - 1 - i) * step).toFixed(2)),
      Number((height - 1 - (v / max) * (height - 3)).toFixed(2)),
    ]);
    const line = `M${xy.map((p) => p.join(",")).join("L")}`;
    const area = `${line}L${width},${height}L${xy[0][0]},${height}Z`;
    return { line, area, step };
  }

  return { shape };
})();
