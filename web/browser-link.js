// HTTP control for isolated test builds only. The default build embeds the WebRTC client.
import { inSession } from "/browser-sessions.js";

export const protectedView = false;

export function connectView() {
  document.querySelector("main").inert = false;
}

export function gesture(payload, lane) {
  return fetch(inSession("/api/browser", lane), {method:"POST", cache:"no-store", redirect:"error",
    signal:AbortSignal.timeout(["focus", "text", "key"].includes(payload.action) ? 10000 : 60000),
    headers:{"Content-Type":"application/json"}, body:JSON.stringify(payload)});
}
