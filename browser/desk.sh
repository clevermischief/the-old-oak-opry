#!/bin/sh
# The same browser with no control interface. The agent watches its display,
# uses its keyboard and mouse, and reads it as a screen reader would.
# Run again with an address while it is up, and the running browser opens that address.
if [ "$1" = about:blank ]; then
  # Chrome exposes no document to the screen reader for an empty tab.
  set -- file:///opt/opry/fixture.html
  set -- --proxy-server=http://127.0.0.1:1 '--proxy-bypass-list=<-loopback>' '--host-resolver-rules=MAP * ~NOTFOUND' --disable-quic "$@"
elif [ "${OPRY_WEB_GATEWAY:-}" = 1 ]; then
  set -- --proxy-server=http://127.0.0.1:7499 '--proxy-bypass-list=<-loopback>' --disable-quic "$@"
fi
exec "${OPRY_BROWSER_EXECUTABLE:-/usr/bin/chromium}" --user-data-dir=/profile/browser --hide-crash-restore-bubble \
  --disk-cache-dir=/profile/browser/Cache --disk-cache-size=134217728 --disable-background-networking --disable-sync \
  --disable-extensions --disable-breakpad --disable-crash-reporter --no-first-run \
  --no-default-browser-check --disable-dev-shm-usage --ozone-platform=x11 \
  --force-renderer-accessibility --window-position=0,0 --window-size=1280,1000 \
  "$@" </dev/null >/dev/null 2>&1
