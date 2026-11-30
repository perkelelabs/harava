#!/usr/bin/env bash
# Installs the extension package to DIR and replaces the extension that runs
# in GNOME Shell, with no logout (docs/extension.md).
#
#   ext-replace.sh ZIP DIR
set -euo pipefail

if [[ $# -ne 2 || ! -f $1 ]]; then
  echo "usage: ext-replace.sh ZIP DIR" >&2
  exit 2
fi
zip=$1
dir=$2
uuid=harava@repo.pet
installed=$dir/$uuid

state() {
  LC_ALL=C gnome-extensions info "$uuid" 2> /dev/null | sed -n 's/^ *State: //p' || true
}

wait_for_state() {
  for _ in $(seq 100); do
    [[ $(state) == "$1" ]] && return
    sleep 0.1
  done
  echo "the state of the extension is $(state), not $1" >&2
  return 1
}

shell_start() {
  local pid
  pid=$(/usr/bin/gdbus call --session --dest org.freedesktop.DBus \
    --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.GetConnectionUnixProcessID org.gnome.Shell |
    sed 's/.*uint32 \([0-9]*\).*/\1/')
  echo $(($(date +%s) - $(ps -o etimes= -p "$pid")))
}

# The running menu does not read the installed files again before an enable.
"$(dirname "$(readlink -f "$0")")/ext-install.sh" "$zip" "$dir"

if [[ $(state) != ACTIVE ]]; then
  echo "The extension is not active in GNOME Shell. The new files are installed."
  echo "If the extension is new, log out and log in."
  echo "Then run: gnome-extensions enable $uuid"
  exit 0
fi
start=$(shell_start)
if [[ $(stat -c %Y "$installed/extension.js") -ge $start ]]; then
  echo "The new files are installed, but GNOME Shell started before this extension.js."
  echo "Log out and log in to use the new version."
  exit 0
fi

trap 'gnome-extensions enable "$uuid"' EXIT
gnome-extensions disable "$uuid"
wait_for_state INACTIVE
trap - EXIT
gnome-extensions enable "$uuid"
wait_for_state ACTIVE
echo "The extension is replaced."
if [[ $(stat -c %Y "$installed/metadata.json") -ge $start ]]; then
  echo "GNOME Shell reads the new metadata.json at the next login."
fi
