#!/usr/bin/env bash
# Installs the extension package to DIR. It does not enable the extension.
# Also installs the desktop entry of the window, so that GNOME Shell shows its
# name and icon.
#
#   ext-install.sh ZIP DIR
set -euo pipefail

if [[ $# -ne 2 || ! -f $1 ]]; then
  echo "usage: ext-install.sh ZIP DIR" >&2
  exit 2
fi
zip=$1
dir=$2
installed=$dir/harava@repo.pet

mkdir -p "$dir"
new=$(mktemp -d "$dir/.harava-new.XXXXXX")
trap 'rm -rf "$new"' EXIT
chmod 0755 "$new"
# -DD: the time of a file is the time of the installation. A file that does
# not change keeps its time, because ext-replace.sh compares it with the start
# of GNOME Shell.
unzip -q -DD "$zip" -d "$new"
for file in extension.js metadata.json; do
  if cmp -s "$installed/$file" "$new/$file"; then
    touch -r "$installed/$file" "$new/$file"
  fi
done
rm -rf "$installed"
mv "$new" "$installed"

# The file name is the application ID of window/app.js.
applications=${XDG_DATA_HOME:-$HOME/.local/share}/applications
mkdir -p "$applications"
/usr/bin/cat > "$applications/pet.repo.harava.desktop" << EOF
[Desktop Entry]
Type=Application
Name=Harava
Comment=Disk cleaner for developer machines
Exec=gjs -m "$installed/window/main.js"
Icon=$installed/icons/harava.svg
Categories=System;Utility;
StartupNotify=true
EOF
