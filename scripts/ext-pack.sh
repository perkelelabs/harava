#!/usr/bin/env bash
# Makes the extension package, with no test files.
#
#   ext-pack.sh SOURCE ZIP
#
# GNOME Shell imports a module one time in a session. Thus the package has
# the modules of the menu in a directory code-<hash>, with a new name for each
# version, and the name in the file code-dir (docs/extension.md). prefs.js
# runs in its own process and uses the modules in the top directory.
set -euo pipefail

if [[ $# -ne 2 || ! -f $1/extension.js ]]; then
  echo "usage: ext-pack.sh SOURCE ZIP" >&2
  exit 2
fi
source=$(readlink -f "$1")
zip=$(readlink -m "$2")

mkdir -p "$(dirname "$zip")"
stage=$(mktemp -d "$(dirname "$zip")/ext-pack.XXXXXX")
trap 'rm -rf "$stage"' EXIT

cp -r "$source/." "$stage"
rm -rf "$stage/test"

cd "$stage"
modules=()
for module in *.js; do
  [[ $module == extension.js || $module == prefs.js ]] || modules+=("$module")
done
hash=$(sha256sum "${modules[@]}" | sha256sum)
code=code-${hash:0:16}
mkdir "$code"
cp "${modules[@]}" "$code"
echo "$code" > code-dir

rm -f "$zip"
zip -q -r "$zip" .
