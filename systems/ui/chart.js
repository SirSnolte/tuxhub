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
  // What the axes show; a live value moves them there.
  const view = { right: Date.now() / 1000, bottom: 0, top: 1 };
  const opts = {
    width: Math.max(container.clientWidth, 200),
    height: 220,
    legend: { show: false },
    cursor: { y: false, points: { size: 6 } },
    // The time axis always shows the whole period, also with few values.
    scales: { x: { time: true, range: () => [view.right - spanSeconds, view.right] }, y: { range: () => [view.bottom, view.top] } },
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
  let frame = 0;
  const draw = (smooth) => {
    cancelAnimationFrame(frame);
    const values = ys.filter((y) => y != null);
    const max = Math.max(0, ...values);
    const from = { ...view };
    const to = { right: Math.max(xs.at(-1) ?? 0, Date.now() / 1000), bottom: Math.min(0, ...values), top: max > 0 ? max * 1.1 : 1 };
    const began = performance.now();
    const step = (now) => {
      const at = smooth && !still() ? Math.min(1, Math.max(0, (now - began) / MOVE.duration)) : 1;
      for (const k of Object.keys(to)) view[k] = from[k] + (to[k] - from[k]) * (1 - (1 - at) ** 3);
      plot.setData([xs, ys]);
      if (at < 1) frame = requestAnimationFrame(step);
    };
    step(began);
  };
  return {
    // Points from the service: [ts_ms, value, max].
    setPoints(points) {
      xs = points.map((p) => p[0] / 1000);
      ys = points.map((p) => p[1]);
      draw(false);
      fadeIn(container, 0);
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
      draw(true);
    },
    destroy() {
      cancelAnimationFrame(frame);
      resize.disconnect();
      plot.destroy();
    },
  };
}
