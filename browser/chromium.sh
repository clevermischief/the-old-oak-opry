#!/bin/sh
# Chromium reserves descriptors 3 and 4 for its local control pipe.
exec 3<&0 4>&1
if [ "${OPRY_WEB_GATEWAY:-}" = 1 ]; then
  set -- --proxy-server=http://127.0.0.1:7499 '--proxy-bypass-list=<-loopback>' --disable-quic
else
  set --
fi
exec "${OPRY_BROWSER_EXECUTABLE:-/usr/bin/chromium}" --remote-debugging-pipe --user-data-dir=/profile/browser --hide-crash-restore-bubble \
  --disk-cache-dir=/tmp/browser-cache --disable-background-networking --disable-sync \
  --disable-extensions --disable-breakpad --disable-crash-reporter --no-first-run \
  --no-default-browser-check --disable-dev-shm-usage --ozone-platform=x11 \
  "$@" file:///opt/opry/fixture.html </dev/null >/dev/null
