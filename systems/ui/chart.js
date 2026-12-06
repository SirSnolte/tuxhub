// Line charts of the live values and the history, drawn with uPlot in the
// colors of the theme. Gaps (null values) stay gaps.

"use strict";

// A theme token as [r, g, b], resolved by the browser (tokens may use
// oklch(), which not every canvas understands).
function themeRgb(name, fallback) {
  const probe = document.createElement("span");
  probe.style.color = `var(${name})`;
  document.body.append(probe);
  const color = getComputedStyle(probe).color;
  probe.remove();
  const ctx = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  ctx.fillStyle = fallback;
  ctx.fillStyle = color;
  ctx.fillRect(0, 0, 1, 1);
  return [...ctx.getImageData(0, 0, 1, 1).data.slice(0, 3)];
}

function rgba([r, g, b], a = 1) {
  return `rgba(${r}, ${g}, ${b}, ${a})`;
}

// Creates a chart in `container` over the last `spanSeconds`.
// `format(value)` writes the axis labels.
function createChart(container, format, spanSeconds) {
  const brand = themeRgb("--wa-color-brand-fill-loud", "#36a466");
  const quiet = rgba(themeRgb("--wa-color-text-quiet", "#888888"));
  const grid = rgba(themeRgb("--wa-color-surface-border", "#dddddd"));
  const axis = {
    stroke: quiet,
    grid: { stroke: grid, width: 1 },
    ticks: { stroke: grid, width: 1 },
    font: "12px system-ui, sans-serif",
  };
  const opts = {
    width: Math.max(container.clientWidth, 200),
    height: 220,
    legend: { show: false },
    cursor: { y: false, points: { size: 6 } },
    // The time axis always shows the whole period, also with few values.
    scales: { x: { time: true, range: (u, min, max) => [Math.max(max, Date.now() / 1000) - spanSeconds, Math.max(max, Date.now() / 1000)] }, y: { range: (u, min, max) => [Math.min(0, min), max > 0 ? max * 1.1 : 1] } },
    axes: [axis, { ...axis, size: 72, values: (u, ticks) => ticks.map((v) => format(v)) }],
    series: [
      {},
      {
        stroke: rgba(brand),
        width: 2,
        fill: rgba(brand, 0.18),
        spanGaps: false,
        points: { show: false },
      },
    ],
  };
  const plot = new uPlot(opts, [[], []], container);
  const resize = new ResizeObserver(() => {
    plot.setSize({ width: Math.max(container.clientWidth, 200), height: 220 });
  });
  resize.observe(container);
  let xs = [];
  let ys = [];
  return {
    // Points from the service: [ts_ms, value, max].
    setPoints(points) {
      xs = points.map((p) => p[0] / 1000);
      ys = points.map((p) => p[1]);
      plot.setData([xs, ys]);
    },
    // A live value; points older than `keepSeconds` drop out.
    append(tsMs, value, keepSeconds) {
      xs.push(tsMs / 1000);
      ys.push(value);
      const cutoff = tsMs / 1000 - keepSeconds;
      while (xs.length && xs[0] < cutoff) {
        xs.shift();
        ys.shift();
      }
      plot.setData([xs, ys]);
    },
    destroy() {
      resize.disconnect();
      plot.destroy();
    },
  };
}
