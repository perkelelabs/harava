#!/usr/bin/env bash
# Runs the extension tests in an isolated headless GNOME Shell (see
# docs/extension.md, "Tests"). The shell has its own session bus, its own
# XDG directories and a keyfile GSettings backend in a temporary directory.
# It never uses the session bus, the settings or the extensions of the user.
#
#   run-shell-test.sh ZIP [ONLY]
#
# ZIP is the package from `just ext-pack`. ONLY runs only the shell tests
# whose names contain this text. HARAVA_KEEP_SANDBOX=1 keeps the temporary
# directory (logs, screenshots, report) also when all tests pass.
set -euo pipefail

if [[ $# -lt 1 || ! -f $1 ]]; then
  echo "usage: run-shell-test.sh ZIP [ONLY]" >&2
  exit 2
fi
zip=$(readlink -f "$1")
only=${2:-}
here=$(dirname "$(readlink -f "$0")")
uuid=harava@repo.pet
driver=harava-test-driver@repo.pet

# /tmp can be mounted noexec, so the sandbox is below ~/tmp.
mkdir -p "$HOME/tmp"
sandbox=$(mktemp -d "$HOME/tmp/harava-ext-test.XXXXXX")
display=harava-test-$$
extensions=$sandbox/data/gnome-shell/extensions
log=$sandbox/shell.log

# The processes that have the sandbox marker in their environment: the shell,
# its session bus and every program that they started.
sandbox_pids() {
  local environ pid
  for environ in /proc/[0-9]*/environ; do
    pid=${environ#/proc/}
    pid=${pid%/environ}
    if { tr "\0" "\n" < "$environ"; } 2> /dev/null | grep -qxF "HARAVA_TEST_DIR=$sandbox"; then
      echo "$pid"
    fi
  done
}

stop_sandbox() {
  local pids pid shell='' i
  # First the shell, so that it can stop its own programs.
  for pid in $(sandbox_pids); do
    [[ $(/usr/bin/cat "/proc/$pid/comm" 2> /dev/null) == gnome-shell ]] && shell+=" $pid"
  done
  if [[ -n $shell ]]; then
    kill -TERM $shell 2> /dev/null || true
    for i in $(seq 1 50); do
      kill -0 $shell 2> /dev/null || break
      sleep 0.1
    done
  fi
  for signal in TERM KILL; do
    pids=$(sandbox_pids)
    [[ -z $pids ]] && break
    kill -$signal $pids 2> /dev/null || true
    sleep 1
  done
  pids=$(sandbox_pids)
  if [[ -n $pids ]]; then
    echo "ERROR: sandbox processes are still running: $pids" >&2
    return 1
  fi
  echo "sandbox stopped: no sandbox process is running"
}

finish() {
  local status=$?
  trap - EXIT INT TERM
  stop_sandbox || status=1
  if [[ $status -eq 0 && ${HARAVA_KEEP_SANDBOX:-} != 1 ]]; then
    rm -rf "$sandbox"
  else
    echo "logs, screenshots and report: $sandbox"
  fi
  exit $status
}
trap finish EXIT
trap 'exit 130' INT TERM

mkdir -p "$sandbox"/{home,data,config/glib-2.0/settings,cache,state,run,bin,tmp,fake,fake-prefs,fake-window,fake-quit}
chmod 700 "$sandbox/run"
ln -s "$here/fake-harava" "$sandbox/bin/harava"
# The other programs of the sandbox: links to the programs of /usr/bin and
# /bin, but not to harava. Thus no real harava is in PATH, and the test of a
# missing binary is correct also on a machine with harava installed.
sandbox_path=$sandbox/bin
for dir in /usr/bin /bin; do
  links=$sandbox/programs${dir//\//-}
  mkdir "$links"
  find "$dir/" -mindepth 1 -maxdepth 1 ! -type d ! -name harava -exec ln -s -t "$links" {} +
  sandbox_path+=:$links
done
echo error > "$sandbox/fake-prefs/scenario"
mkdir -p "$extensions/$uuid"
unzip -q "$zip" -d "$extensions/$uuid"
# Older than the shell, as after a login (scripts/ext-replace.sh).
touch -d '1 hour ago' "$extensions/$uuid"/{extension.js,metadata.json}
# For the tests of install-replace: the scripts, and a copy of the source.
cp -r "$here/../../scripts" "$sandbox/scripts"
cp -r "$here/.." "$sandbox/source"
rm -rf "$sandbox/source/test"
cp -r "$here/driver" "$extensions/$driver"

# The driver comes first: a disable of harava then does not disable it too.
/usr/bin/cat > "$sandbox/config/glib-2.0/settings/keyfile" << EOF
[org/gnome/shell]
enabled-extensions=['$driver', '$uuid']
disable-user-extensions=false
welcome-dialog-last-shown-version='999'

[org/gnome/desktop/screensaver]
lock-enabled=false

[org/gnome/desktop/session]
idle-delay=uint32 0
EOF

sandbox_env=(
  HOME="$sandbox/home"
  PATH="$sandbox_path"
  USER="$USER"
  LOGNAME="$USER"
  LANG=C.UTF-8
  TMPDIR="$sandbox/tmp"
  XDG_DATA_HOME="$sandbox/data"
  XDG_CONFIG_HOME="$sandbox/config"
  XDG_CACHE_HOME="$sandbox/cache"
  XDG_STATE_HOME="$sandbox/state"
  XDG_RUNTIME_DIR="$sandbox/run"
  XDG_SESSION_ID=harava-sandbox-none
  XDG_CURRENT_DESKTOP=GNOME
  GSETTINGS_BACKEND=keyfile
  GNOME_SHELL_SESSION_MODE=user
  WAYLAND_DISPLAY="$display"
  GDK_DEBUG=no-portals
  GTK_USE_PORTAL=0
  ADW_DISABLE_PORTAL=1
  NO_AT_BRIDGE=1
  HARAVA_SANDBOX=1
  HARAVA_TEST_DIR="$sandbox"
  HARAVA_FAKE_STATE="$sandbox/fake"
)

echo "sandbox: $sandbox"
# setsid: the shell gets no terminal of the caller. dbus-run-session starts a
# new session bus, writes its address to a file and runs the shell on it.
setsid env -i "${sandbox_env[@]}" /usr/bin/dbus-run-session -- /usr/bin/bash -c '
  echo "$DBUS_SESSION_BUS_ADDRESS" > "$1.new" && mv "$1.new" "$1"
  exec /usr/bin/gnome-shell --headless --wayland --no-x11 --sm-disable --mode=user \
    --virtual-monitor 1600x1400 --wayland-display="$2"' bash "$sandbox/bus" "$display" \
  > "$log" 2>&1 < /dev/null &

for i in $(seq 1 100); do
  [[ -s $sandbox/bus ]] && break
  sleep 0.1
done
bus=$(/usr/bin/cat "$sandbox/bus" 2> /dev/null || true)
# Stop before the first call when the address can be the bus of the user.
if [[ -z $bus || $bus == "${DBUS_SESSION_BUS_ADDRESS:-}" || $bus == *"/run/user/"* ]]; then
  echo "ERROR: the sandbox bus address '$bus' is empty or is the bus of the user" >&2
  exit 1
fi
echo "sandbox bus: $bus (user bus: ${DBUS_SESSION_BUS_ADDRESS:-none})"
/usr/bin/gdbus call --address "$bus" --dest org.freedesktop.DBus \
  --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.GetId > /dev/null

call() {
  local timeout=$1 method=$2
  shift 2
  /usr/bin/gdbus call --address "$bus" --timeout "$timeout" --dest org.gnome.Shell \
    --object-path /org/gnome/Shell/Extensions/HaravaTest \
    --method "org.gnome.Shell.Extensions.HaravaTest.$method" "$@"
}

ready=no
for i in $(seq 1 120); do
  if call 2 Eval 'return 1' > /dev/null 2>&1; then
    ready=yes
    break
  fi
  sleep 0.5
done
if [[ $ready != yes ]]; then
  echo "ERROR: the test driver did not start. The end of $log:" >&2
  tail -n 30 "$log" >&2
  exit 1
fi

failed=0
echo "== shell tests"
result=$(call 600 RunTests "$only" || echo "('no answer',)")
if [[ -f $sandbox/report.json ]]; then
  jq -r '.[] | (if .ok then "ok   " else "FAIL " end) + .name + " (\(.ms) ms)"
    + (if .ok then "" else "\n     " + (.error | split("\n")[0]) end)' "$sandbox/report.json"
  jq -r '"\(map(select(.ok)) | length) of \(length) shell tests passed"' "$sandbox/report.json"
fi
[[ $result == "('pass',)" ]] || failed=1

if [[ -z $only ]]; then
  echo "== preferences check"
  env -i "${sandbox_env[@]}" DBUS_SESSION_BUS_ADDRESS="$bus" HARAVA_FAKE_STATE="$sandbox/fake-prefs" \
    timeout 120 /usr/bin/gjs -m "$here/prefs-launcher.js" --check "$extensions/$uuid" \
    > "$sandbox/prefs.log" 2>&1 || failed=1
  grep -E '^(ok|FAIL|     |prefs check)' "$sandbox/prefs.log" || true

  echo "== window check"
  env -i "${sandbox_env[@]}" DBUS_SESSION_BUS_ADDRESS="$bus" HARAVA_FAKE_STATE="$sandbox/fake-window" \
    timeout 240 /usr/bin/gjs -m "$here/window-check.js" "$extensions/$uuid" \
    > "$sandbox/window.log" 2>&1 || failed=1
  grep -E '^(ok|FAIL|     |window check)' "$sandbox/window.log" || true

  echo "== window quit check"
  env -i "${sandbox_env[@]}" DBUS_SESSION_BUS_ADDRESS="$bus" HARAVA_FAKE_STATE="$sandbox/fake-quit" \
    timeout 180 /usr/bin/gjs -m "$here/window-check.js" "$extensions/$uuid" quit \
    > "$sandbox/window-quit.log" 2>&1 || failed=1
  grep -E '^(ok|FAIL|     |window check)' "$sandbox/window-quit.log" || true
fi

echo "== log check"
log_errors=no
# An error block is the error line and the stack lines after it. A block of
# the extension, the driver or the preferences has "harava" in a path of its
# stack or in its message. Errors of other components are only shown.
# A stack line is "name@file:///..." (JS ERROR, a rejected promise) or, after
# a Gjs-CRITICAL such as "has been already disposed", the line
# "== Stack trace for context ... ==" and the lines "#0 ... file:///...".
error_blocks() {
  awk '
    function flush(  i, tag) {
      if (n == 0) return
      tag = (block ~ /harava/) ? "HARAVA" : "OTHER"
      for (i = 1; i <= n; i++) print tag ": " lines[i]
      n = 0; block = ""
    }
    /JS ERROR|Gjs-CRITICAL|Gjs-Console-CRITICAL|Unhandled promise rejection/ {
      flush(); n = 1; lines[1] = $0; block = $0; next
    }
    n > 0 && (/@(file|resource):\/\// || /^== Stack trace/ || /^#[0-9]+ /) {
      lines[++n] = $0; block = block "\n" $0; next
    }
    { flush() }
    END { flush() }
  ' "$1"
}
for file in "$log" "$sandbox/prefs.log" "$sandbox/window.log" "$sandbox/window-quit.log"; do
  [[ -f $file ]] || continue
  errors=$(error_blocks "$file")
  # Each error of the window process is an error of harava.
  [[ $file == */window*.log ]] && errors=${errors//OTHER: /HARAVA: }
  [[ -z $errors ]] && continue
  echo "$(basename "$file"):"
  echo "$errors"
  if grep -q "^HARAVA: " <<< "$errors"; then
    echo "FAIL errors of harava in $(basename "$file")"
    log_errors=yes
  fi
done
if [[ $log_errors == yes ]]; then
  failed=1
else
  echo "no error of harava in the logs"
fi
if grep -n -E "Extension $uuid|Extension $driver" "$log"; then
  echo "FAIL the extension manager reports an error"
  failed=1
fi

if [[ $failed -eq 0 ]]; then
  echo "ext-test: all passed"
else
  echo "ext-test: FAILED"
fi
exit $failed
