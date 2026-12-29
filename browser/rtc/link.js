// Only this module is embedded in the WebRTC build. There is no HTTP
// command implementation here. The offer contains no browser gestures.
export const protectedView = true;
let dispatch;
export function gesture(payload, lane) {
  return dispatch(payload, lane);
}

export function connectView(disconnect) {
  const panel = document.getElementById("connection");
  const main = document.querySelector("main");
  panel.hidden = false;
  panel.textContent = "Connecting to WebRTC...";
  const link = {state:"starting", lastAck:0};
  const paths = [], sets = 3;
  let expectLarge = false, lastComplete = 0, unchanged = 0;
  let open, closed, pending, queue = Promise.resolve();
  const ready = new Promise((resolve, reject) => { open = resolve; closed = reject; });
  ready.catch(() => {});
  const failure = () => new Error("Protected view unavailable. Reload the page to reconnect.");
  const timeout = setTimeout(stop, 6000);

  function stop() {
    if (link.state === "closed") return;
    link.state = "closed";
    clearTimeout(timeout);
    closed(failure());
    if (pending) pending.reject(failure());
    pending = null;
    main.inert = true;
    disconnect();
    const retry = document.createElement("button");
    retry.textContent = "Reconnect";
    retry.onclick = () => location.reload();
    panel.replaceChildren("WebRTC unavailable. Check HTTPS and your home network. ", retry);
    for (const path of paths) {
      forget(path);
      path.peer.close();
    }
  }

  // The page normally queues edits behind its live refresh. Let input preempt
  // a pending refresh. Never fabricate a picture or reuse a different frame ID.
  function discard(expired) {
    if (!pending?.picture) return;
    clearTimeout(pending.grace);
    // The existing refresh queue renders the error message above the screen.
    // Preserve the line so cancelling a refresh never moves the next tap target.
    const error = new Error(document.getElementById("status").textContent);
    error.name = expired === true ? "TimeoutError" : "AbortError";
    pending.reject(error);
    pending = null;
  }

  function reply(path, {data}) {
    try {
      if (link.state === "joining") {
        if (path !== paths[0] || data !== "ready") return stop();
        return connected();
      }
      const [id, status, body] = JSON.parse(data);
      if (status === 401 || status === 403) {
        if (pending?.path === path && id === path.sequence) pending.resolve(new Response(null, {status}));
        return stop();
      }
      if (id < path.sequence || pending?.path !== path) return; // refused refresh already abandoned
      if (id !== path.sequence || (pending.picture && status === 200)) return stop();
      pending.resolve(new Response(body || null, {status}));
      pending = null;
    } catch {
      stop();
    }
  }

  function forget(path) {
    clearTimeout(path.expiry);
    path.previous = null;
  }

  function displayed(path, lane) {
    const screen = document.getElementById("screen");
    const old = path.previous;
    return old && old.lane === lane && !document.hidden && !screen.hidden && screen.complete &&
      screen.dataset.picture === String(old.id) && screen.naturalWidth === old.width && screen.naturalHeight === old.height;
  }

  // Draw only into a temporary canvas. A partial response must never update
  // the displayed image, field locations, or the next reference.
  function patch(screen, packet, offset, width, height) {
    if (offset === packet.length) return screen.src;
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext("2d");
    ctx.drawImage(screen, 0, 0);
    const columns = Math.ceil(width / 8);
    const header = new DataView(packet.buffer);
    let last = -1;
    while (offset < packet.length) {
      const code = header.getUint16(offset);
      const index = code & 0x3fff, format = code >>> 14;
      offset += 2;
      const x = index % columns * 8, y = Math.floor(index / columns) * 8;
      const w = Math.min(8, width - x), h = Math.min(8, height - y);
      // Top bits select RGB, greyscale or one solid RGB triple.
      const stride = [3, 1, 0][format];
      const size = stride === 0 ? 3 : w * h * stride;
      if (format === 3 || index <= last || h <= 0 || offset + size > packet.length) throw failure();
      last = index;
      const tile = ctx.createImageData(w, h);
      for (let i = 0; i < tile.data.length; i += 4) {
        const start = offset + i / 4 * stride;
        tile.data[i] = packet[start];
        tile.data[i + 1] = packet[stride === 1 ? start : start + 1];
        tile.data[i + 2] = packet[stride === 1 ? start : start + 2];
        tile.data[i + 3] = 255;
      }
      offset += size;
      ctx.putImageData(tile, x, y);
    }
    return canvas.toDataURL("image/png");
  }

  function restore(path, packet) {
    const header = new DataView(packet.buffer);
    const base = header.getUint32(0), width = header.getUint32(4), height = header.getUint32(8);
    const offset = 16 + header.getUint32(12);
    const old = path.previous;
    if (offset > packet.length || width > 1280 || height > 1600) throw failure();
    const info = JSON.parse(new TextDecoder("utf-8", {fatal:true}).decode(packet.subarray(16, offset)));
    const scope = JSON.stringify([info.origin, info.frame, width, height]);
    delete info.reusePicture;
    delete info.idle;
    if (!base || offset !== packet.length) unchanged = 0;
    info.pictureId = path.sequence;
    info.moving = Boolean(base && offset < packet.length);
    if (base) {
      if (base !== old?.id || old.scope !== scope || !displayed(path, pending.lane)) throw failure();
      if (offset === packet.length) {
        // The metadata and picture number are fresh even when the pixels match.
        info.reusePicture = base;
        info.idle = ++unchanged >= 3;
      } else {
        const src = patch(document.getElementById("screen"), packet, offset, width, height);
        info.format = src.startsWith("data:image/png;base64,") ? "png" : "jpeg";
        info.image = src.split(",")[1];
      }
    } else {
      if (offset >= packet.length) throw failure();
      info.format = "jpeg";
      if (packet.toBase64) info.image = packet.subarray(offset).toBase64();
      else {
        const chunks = [];
        for (let i = offset; i < packet.length; i += 8192) chunks.push(String.fromCharCode(...packet.subarray(i, i + 8192)));
        info.image = btoa(chunks.join(""));
      }
    }
    const body = new Blob([JSON.stringify(info)]);
    if (body.size > 4 * 1024 * 1024) throw failure();
    forget(path);
    path.previous = {id:path.sequence, lane:pending.lane, scope, width, height};
    path.expiry = setTimeout(() => forget(path), 3500);
    return body;
  }

  // The parity block can arrive first or last. Reconstruct only after all
  // but one data block in this group have arrived for this exact picture.
  function collectBlock(header, index, count) {
    const length = header.getUint32(8);
    const extra = Math.floor(count / 12) * sets + Math.min(sets, count % 12);
    if (length < 4096 || length > 262144 || Math.ceil(length / 1024) !== count ||
        index >= count + extra || (pending.length && pending.length !== length)) throw failure();
    const size = index === count - 1 ? length - 1024 * index : 1024;
    if (header.byteLength !== size + 12) throw failure();
    pending.length = length;
    const group = index >= count ? index - count : Math.floor(index / 12) * sets + index % sets;
    pending.parity ??= [];
    if (index >= count) {
      pending.parity[group] ??= new Uint8Array(header.buffer.slice(12));
    } else if (!pending.parts[index]) {
      pending.parts[index] = header.buffer.slice(12);
      pending.received++;
    }
    const parity = pending.parity[group];
    if (!parity || pending.received === count) return;
    const first = Math.floor(group / sets) * 12;
    const start = first + group % sets, end = Math.min(first + 12, count);
    let gap;
    for (let i = start; i < end; i += sets) {
      if (pending.parts[i]) continue;
      if (gap !== undefined) return;
      gap = i;
    }
    if (gap === undefined) return;
    for (let i = start; i < end; i += sets) {
      if (gap === i) continue;
      const bytes = new Uint8Array(pending.parts[i]);
      for (let j = 0; j < bytes.length; j++) parity[j] ^= bytes[j];
    }
    pending.parts[gap] = parity.buffer.slice(0, Math.min(1024, length - 1024 * gap));
    pending.received++;
  }

  async function frame(path, {data}) {
    if (!(data instanceof ArrayBuffer) || data.byteLength <= 8 || data.byteLength > 12296) return stop();
    const header = new DataView(data);
    if (!pending?.picture || pending.decoding || header.getUint32(0) !== pending.path.sequence) return;
    const index = header.getUint16(4), code = header.getUint16(6);
    const count = code & 0x7fff;
    if ((code & 0x8000)) {
      const position = index < count ? Math.floor(index / 12) + Math.floor(index % 12 / sets) : Math.floor((index - count) / sets) + 12 / sets;
      if (paths[1 + position % (paths.length - 1)] !== path) return stop();
    } else if (pending.path !== path) return;
    path = pending.path;
    if (!count || count > 342 || (pending.code && pending.code !== code)) return stop();
    pending.code = code;
    pending.progress = performance.now();
    if (code & 0x8000) {
      try { collectBlock(header, index, count); } catch { return stop(); }
    } else {
      if (index >= count) return stop();
      if (pending.parts[index]) return;
      pending.parts[index] = data.slice(8);
      pending.received++;
    }
    if (pending.received < count) return;
    const length = pending.parts.reduce((n, part) => n + part.byteLength, 0);
    if (length > 4 * 1024 * 1024) return stop();
    let packet = new Uint8Array(length);
    let offset = 0;
    for (const part of pending.parts) {
      packet.set(new Uint8Array(part), offset);
      offset += part.byteLength;
    }
    const request = pending;
    let body;
    try {
      if (packet[4] & 128) {
        request.decoding = true;
        packet = await inflate(packet);
        if (pending !== request) return;
      }
      body = restore(path, packet);
    } catch {
      if (pending === request) stop();
      return;
    }
    lastComplete = performance.now();
    pending.resolve(new Response(body));
    pending = null;
  }

  function connected() {
    clearTimeout(timeout);
    link.state = "open";
    open();
    panel.textContent = "WebRTC connected. Input and pictures encrypted.";
    main.inert = false;
  }

  function createPath() {
    const peer = new RTCPeerConnection({iceServers:[]});
    const channelAt = (id, name, options) => peer.createDataChannel(name, {...options, negotiated:true, id});
    const control = channelAt(0, "opry-view", {ordered:true});
    const pictures = channelAt(1, "opry-pictures", {ordered:false, maxRetransmits:2});
    const path = {peer, control, pictures, sequence:0};
    {
      path.probe = channelAt(2, "opry-probe", {ordered:false, maxRetransmits:0});
      path.probe.binaryType = "arraybuffer";
      path.probe.onmessage = ({data}) => {
        if (!(data instanceof ArrayBuffer) || data.byteLength !== 1 || new DataView(data).getUint8(0) !== 0) stop();
      };
    }
    paths.push(path);
    pictures.binaryType = "arraybuffer";
    pictures.onmessage = event => frame(path, event);
    control.onmessage = event => reply(path, event);
    for (const channel of [control, pictures, path.probe].filter(Boolean)) {
      channel.onclose = channel.onerror = stop;
      channel.onopen = () => {
        if (link.state !== "starting" || paths.some(p => [p.control, p.pictures, p.probe].some(c => c && c.readyState !== "open"))) return;

        link.state = "joining";
        link.joined = performance.now();
        const join = new Uint8Array(33);
        crypto.getRandomValues(join.subarray(1));
        paths.forEach(({control}, index) => {
          join[0] = index;
          control.send(join);
        });
        checkJoin(link, paths, stop);
      };
    }
    peer.onconnectionstatechange = () => {
      if (["disconnected", "failed", "closed"].includes(peer.connectionState)) stop();
    };
  }

  async function connect(replacement = false) {
    for (let i = 0; i < 6; i++) createPath();
    const offers = await Promise.all(paths.map(async ({peer}) => {
      const offer = await peer.createOffer();
      await peer.setLocalDescription(offer);
      return offer;
    }));
    if (link.state === "closed") return;
    const answer = await fetch("/api/browser/offer", {
      method:"POST", cache:"no-store", redirect:"error", signal:AbortSignal.timeout(5000),
      headers:{"Content-Type":"application/json"}, body:JSON.stringify(offers)
    });
    if (!answer.ok || link.state === "closed") return stop();
    const answers = await answer.json();
    if (answers.length !== paths.length) return stop();
    await Promise.all(paths.map(({peer}, index) => peer.setRemoteDescription(answers[index])));
    if (!replacement) retrySetup(link, paths, () => connect(true).catch(stop));
  }

  // Disposable probes prompt gap reports without repeating a command.
  function recover(request, slot = 0) {
    const channel = request.path.probe;
    if (!channel || slot >= (request.picture ? 72 : (expectLarge || request.edit) ? 24 : 12)) return;
    // Keep probes available for slow edit replies as well as early gap reports.
    const urgent = (expectLarge || request.edit) && slot < 10;
    const interval = urgent ? 4 : slot >= 48 ? 20 : 12;
    request.wake = setTimeout(() => {
      if (pending !== request || channel.readyState !== "open") return;
      // While data is arriving keep only one slot in three for gap reports.
      if (request.decoding) return;
      if (slot % 3 && performance.now() - request.progress < 16) return recover(request, slot + 1);
      try {
        if (!channel.bufferedAmount) {
          channel.send(new ArrayBuffer(1));
        }
        if ((expectLarge || (request.code & 0x8000))) {
          const end = !request.picture && slot % 3 ? 2 : undefined;
          for (const helper of paths.slice(request.picture ? 2 : 1, end)) {
            if (helper.probe.bufferedAmount) continue;
            helper.probe.send(new ArrayBuffer(1));
          }
        }
        recover(request, slot + 1);
      } catch {
        stop();
      }
    }, slot ? interval : urgent ? 1 : 28);
  }

  async function exchange(lane, gesture) {
    await ready;
    if (link.state !== "open") throw failure();
    const picture = gesture.action === "picture";
    if (!picture) unchanged = 0;
    const timer = setTimeout(picture ? () => discard(true) : stop, picture ? 1200 : 8000);
    let request;
    try {
      const path = paths[picture ? 1 : 0];
      const requestData = {id:++path.sequence, lane, gesture};
      if (picture) {
        if (!gesture.live || !displayed(path, lane)) forget(path);
        requestData.reference = path.previous?.id ?? 0;
        // Hold only the identity of the on-screen image during this request.
        if (path.previous) {
          clearTimeout(path.expiry);
          path.expiry = setTimeout(() => forget(path), 3500);
        }
      }
      const message = JSON.stringify(requestData);
      if (new TextEncoder().encode(message).length > 16384) throw failure();
      const start = performance.now();
      if (!picture) expectLarge = gesture.action === "scroll" || gesture.action === "tap";
      const result = await new Promise((resolve, reject) => {
        const edit = (picture ? link.lastAck && start - link.lastAck < 100 : ["text", "key"].includes(gesture.action));
        pending = request = {resolve, reject, path, picture, lane, edit, parts:[], received:0};
        path.control.send(message);
        recover(request);
      });
      if (result.ok && ["text", "key"].includes(gesture.action)) link.lastAck = performance.now();
      return result;
    } catch (error) {
      if (picture && link.state === "open" && !pending) throw error;
      stop();
      throw failure();
    } finally {
      if (picture) expectLarge = false;
      clearTimeout(timer);
      clearTimeout(request?.wake);
      clearTimeout(request?.grace);
    }
  }

  dispatch = (payload, lane) => {
    const next = queue.then(() => exchange(lane, payload));
    queue = next.catch(() => {});
    return next;
  };
  document.addEventListener("focusin", discard, true);
  document.addEventListener("pointerdown", event => {
    if (event.target.closest("#down,#up,#screen")) discard();
  }, true);
  let lastKey = -Infinity;
  for (const event of ["keydown", "beforeinput"]) {
    document.addEventListener(event, () => {
      const now = performance.now();
      const isolated = now - lastKey >= 100;
      lastKey = now;
      if (!pending?.picture) return discard();
      // An isolated edit will immediately ask for a fresh picture.
      if (isolated && now - lastComplete <= 1050) return discard();
      // Give a small update already in flight a single, bounded chance to
      // reach the screen. Additional keys must not extend this deadline.
      const request = pending;
      const grace = now - lastComplete > 1050 ? 160 : 65;
      request.grace ??= setTimeout(() => { if (pending === request) discard(); }, grace);
    }, true);
  }
  window.addEventListener("pagehide", stop);
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) {
      discard();
      for (const path of paths) forget(path);
    }
  });
  window.addEventListener("pageshow", event => {
    if (event.persisted) location.reload();
  });
  if (location.protocol !== "https:" || !isSecureContext) return stop();
  connect().catch(stop);
}
