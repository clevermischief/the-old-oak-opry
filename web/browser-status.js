const service = document.querySelector("[data-service]");
const browser = document.querySelector("[data-window]");
const services = {healthy:"Healthy", failed:"Failed or unreachable", unconfigured:"Not configured"};
const windows = {open:"Open", closed:"Closed", opening:"Opening", closing:"Closing", failed:"Failed to run"};
let timer;
let pending;

function show(node, value, labels) {
  const label = labels[value] ?? "Unknown";
  if (node.textContent !== label) node.textContent = label;
  node.dataset.value = value;
}

async function refresh() {
  clearTimeout(timer);
  pending?.abort();
  if (document.hidden) return;
  const request = new AbortController();
  pending = request;
  const deadline = setTimeout(() => request.abort(), 5000);
  let result = {};
  try {
    const response = await fetch("/api/browser/status", {cache:"no-store", signal:request.signal});
    if (response.ok) result = await response.json();
  } catch {
    // An unreachable Opry cannot report either state.
  } finally {
    clearTimeout(deadline);
  }
  if (pending !== request || document.hidden) return;
  show(service, result.service, services);
  show(browser, result.browser, windows);
  timer = setTimeout(refresh, 5000);
}

document.addEventListener("visibilitychange", refresh);
window.addEventListener("online", refresh);
window.addEventListener("offline", refresh);
refresh();
