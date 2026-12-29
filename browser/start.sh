#!/bin/bash
# All children run as the browser user. Docker restarts this service if a helper exits.
set -eu
umask 077
case "${OPRY_BROWSER:-${OPRY_DEFAULT_BROWSER:-chromium}}" in
  chrome) default=/opt/google/chrome/google-chrome ;;
  chromium) default=/usr/bin/chromium ;;
  *) default= ;;
esac
export OPRY_BROWSER_EXECUTABLE="${OPRY_BROWSER_EXECUTABLE:-$default}"
if [[ "$OPRY_BROWSER_EXECUTABLE" != /* || ! -f "$OPRY_BROWSER_EXECUTABLE" || ! -x "$OPRY_BROWSER_EXECUTABLE" ]]; then
  echo "Choose an installed browser or set OPRY_BROWSER_EXECUTABLE to its absolute path." >&2
  exit 1
fi
exec 9>/profile/.opry.lock
flock -n 9 || { echo "Browser profile is already in use." >&2; exit 1; }
mkdir -p "$HOME" "$XDG_RUNTIME_DIR"
chmod 700 "$HOME" "$XDG_RUNTIME_DIR"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus" PULSE_SINK=opry
children=()
agent=
stop() {
  trap - EXIT TERM INT
  if [[ -n "$agent" ]]; then
    kill -TERM "$agent" 2>/dev/null || :
    wait "$agent" || :
  fi
  for child in "${children[@]}"; do kill -TERM "$child" 2>/dev/null || :; done
  wait || :
}
trap stop EXIT
trap 'exit 0' TERM INT

dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --nofork --nopidfile 9>&- &
children+=("$!")
Xvfb :83 -screen 0 1280x1024x24 -nolisten tcp 9>&- >/dev/null 2>&1 &
children+=("$!")
pulseaudio --daemonize=no --exit-idle-time=-1 --disallow-exit --log-target=stderr 9>&- &
children+=("$!")
for ((i=0; i<50; i++)); do
  if pactl info >/dev/null 2>&1; then break; fi
  sleep 0.1
done
pactl load-module module-null-sink sink_name=opry rate=44100 channels=2 >/dev/null
pactl set-default-sink opry
# Every stream starts on that output, which nothing hears. The agent moves each tab's stream to
# its own output. The sound server must not send a new stream after the last one it moved.
pactl unload-module module-stream-restore >/dev/null 2>&1 || :
profile=/profile/browser
while :; do
  mkdir -p "$profile/Default"
  for name in Cookies Cookies-journal; do
    if [[ -s "/profile/chromium/$name" && ! -e "$profile/Default/$name" ]]; then
      mv "/profile/chromium/$name" "$profile/Default/$name"
    fi
  done
  # The profile lock is held before clearing any stale singleton from a former container.
  rm -f -- "$profile"/Singleton*
  opry browser-agent 9>&- &
  agent=$!
  result=0
  wait -n -p ended "$agent" "${children[@]}" || result=$?
  if [[ "$ended" != "$agent" ]]; then exit 1; fi
  agent=
  if [[ "$result" != 75 ]]; then exit 1; fi
  # Only the explicit, confirmed erase operation returns 75.
  rm -rf -- "$profile" /profile/chromium /tmp/browser-cache
  rm -f -- /profile/.opry-sites
done
