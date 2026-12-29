// Prompt SCTP gap reports for the page binding and its acknowledgement.
// Never repeat the binding or send anything from the application queue.
const checkJoin = (link, paths, stop) => {
  const first = paths[0];
  function check(remaining) {
    if (link.state !== "joining" || paths[0] !== first) return;
    try {
      for (const {probe} of paths) {
        if (probe.bufferedAmount) continue;
        probe.send(new ArrayBuffer(1));
      }
      if (remaining > 1) setTimeout(() => check(remaining - 1), 12);
    } catch {
      stop();
    }
  }
  setTimeout(() => check(12), 45);
};

// One fresh setup after evidence that UDP works. Keep the
// original deadline and ready promise. No application request has left yet.
const retrySetup = (link, paths, reconnect) => {
  function check() {
    if (link.state !== "starting" && link.state !== "joining") return;
    if (document.hidden) return;
    const joining = link.state === "joining" && performance.now() - link.joined < 250;
    if (joining || !paths.some(p => ["connected", "completed"].includes(p.peer.iceConnectionState))) {
      setTimeout(check, 100);
      return;
    }
    link.state = "starting";
    for (const path of paths.splice(0)) {
      path.peer.onconnectionstatechange = null;
      for (const channel of [path.control, path.pictures, path.probe].filter(Boolean)) {
        channel.onclose = channel.onerror = channel.onmessage = channel.onopen = null;
      }
      path.peer.close();
    }
    reconnect();
  }
  setTimeout(check, 1350);
};
