#!/usr/bin/env bash
# Copies the Lucide icons the interface uses into ui/icons/, so they load
# from the tool itself and never from the network. tuxhub uses the same
# icon set. List the icons in ICONS and run the script again after a change.
set -euo pipefail

LUCIDE_VERSION=1.61.0
ICONS=(activity cpu gauge hard-drive layout-grid plus search settings workflow)

root=$(cd "$(dirname "$0")/.." && pwd)
out="$root/ui/icons"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cd "$work"
npm init -y >/dev/null
npm install --silent --no-audit --no-fund "lucide-static@$LUCIDE_VERSION"

rm -rf "$out"
mkdir -p "$out"
for icon in "${ICONS[@]}"; do
  cp "node_modules/lucide-static/icons/$icon.svg" "$out/"
done
cp node_modules/lucide-static/LICENSE "$out/LICENSE-lucide.txt"
echo "Lucide $LUCIDE_VERSION: ${ICONS[*]}" >"$out/VERSION"
ls "$out"
