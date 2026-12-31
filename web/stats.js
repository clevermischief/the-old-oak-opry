// SuperAdmin-only 24h / 7d / 30d System Usage stats with inline-SVG sparklines.
// Uses CSS token classes exclusively (zero hardcoded colours, zero innerHTML).

const windowFieldset = document.getElementById("stats-window");
const metaLine = document.getElementById("stats-meta");
const cardsBox = document.getElementById("stats-cards");
const SVG_NS = "http://www.w3.org/2000/svg";

let activeWindow = "24h";

function el(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined && text !== null && text !== "") node.textContent = String(text);
  if (className) node.className = className;
  return node;
}

function fmt(val, unit = "") {
  if (val === null || val === undefined || Number.isNaN(val)) return "—";
  const rounded = Number.isInteger(val) ? String(val) : val.toFixed(1);
  return unit ? `${rounded} ${unit}` : rounded;
}

function sparkline(points, label) {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("class", "sparkline");
  svg.setAttribute("viewBox", "0 0 240 48");
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", label);
  if (!points || points.length < 2) {
    const line = document.createElementNS(SVG_NS, "line");
    line.setAttribute("x1", "0");
    line.setAttribute("y1", "40");
    line.setAttribute("x2", "240");
    line.setAttribute("y2", "40");
    line.setAttribute("class", "sparkline-empty");
    svg.append(line);
    return svg;
  }
  const values = points.map((p) => p.v);
  const max = Math.max(...values, 1);
  const min = Math.min(...values, 0);
  const span = Math.max(max - min, 0.001);
  const coords = points
    .map((p, i) => {
      const x = (i / (points.length - 1)) * 236 + 2;
      const y = 44 - ((p.v - min) / span) * 40;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");
  const poly = document.createElementNS(SVG_NS, "polyline");
  poly.setAttribute("points", coords);
  poly.setAttribute("class", "sparkline-line");
  svg.append(poly);
  return svg;
}

function metricCard(title, summary, unit, series) {
  const card = el("article", "", "card stat-card");
  card.append(el("h3", title));
  const dl = el("dl", "", "stat-metrics");
  for (const [label, value] of [
    ["Now", fmt(summary?.current, unit)],
    ["Median", fmt(summary?.median, unit)],
    ["P95", fmt(summary?.p95, unit)],
    ["Peak", fmt(summary?.peak, unit)],
  ]) {
    const row = el("div", "", "stat-pair");
    row.append(el("dt", label), el("dd", value));
    dl.append(row);
  }
  card.append(dl);
  if (series) card.append(sparkline(series, `${title} trend`));
  return card;
}

async function loadStats(win) {
  activeWindow = win;
  metaLine.textContent = "Loading…";
  try {
    const res = await fetch(`/api/v1/stats?window=${encodeURIComponent(win)}`, { cache: "no-store", signal: AbortSignal.timeout(8000) });
    if (res.status === 401) {
      location.replace("/signin");
      return;
    }
    if (res.status === 403) {
      cardsBox.replaceChildren();
      metaLine.textContent = "Only a super admin can view system usage stats.";
      return;
    }
    const data = await res.json();
    if (!res.ok) {
      metaLine.textContent = data.error || "Could not load system usage.";
      return;
    }
    const statusText = data.enabled
      ? `${data.samples} samples in the last ${data.window} · metrics stay on even if Activity history is off.`
      : "System usage is not being recorded. A super admin can turn it on under Settings, in System usage.";
    metaLine.textContent = statusText;

    const cards = [
      metricCard("Active streams", data.active_streams, "", data.series?.active_streams),
      metricCard("Active listeners", data.active_listeners, "", null),
      metricCard("Outbound audio", data.tx_kbps, "kbit/s", data.series?.tx_kbps),
      metricCard("Browser lanes in use", data.browser_lanes_used, "", null),
      metricCard("Memory (RSS)", data.rss_mb, "MiB", data.series?.rss_mb),
      metricCard("CPU usage", data.cpu_pct, "%", null),
      metricCard("HTTP P95 latency", data.http_p95_ms, "ms", data.series?.http_p95_ms),
      metricCard("HTTP requests / sec", data.http_req_rate, "/s", null),
      metricCard("HTTP 5xx errors", data.http_err_5xx, "", null),
      metricCard("Auth failures", data.auth_failures, "", null),
      metricCard("Account lockouts", data.auth_lockouts, "", null),
    ];
    cardsBox.replaceChildren(...cards);
  } catch (err) {
    metaLine.textContent = err?.message || "Could not load system usage.";
  }
}

windowFieldset.addEventListener("change", (event) => {
  if (event.target instanceof HTMLInputElement && event.target.name === "window") {
    loadStats(event.target.value);
  }
});

loadStats(activeWindow);
