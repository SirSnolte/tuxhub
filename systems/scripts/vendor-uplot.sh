#!/usr/bin/env bash
# Copies uPlot, the chart library of the live graphs, into ui/vendor/, so it
# loads from the tool itself and never from the network.
set -euo pipefail

UPLOT_VERSION=1.6.32

root=$(cd "$(dirname "$0")/.." && pwd)
out="$root/ui/vendor"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cd "$work"
npm init -y >/dev/null
npm install --silent --no-audit --no-fund "uplot@$UPLOT_VERSION"

mkdir -p "$out"
cp node_modules/uplot/dist/uPlot.iife.min.js "$out/uplot.js"
cp node_modules/uplot/dist/uPlot.min.css "$out/uplot.css"
cp node_modules/uplot/LICENSE "$out/LICENSE-uplot.txt"
echo "uPlot $UPLOT_VERSION" >"$out/VERSION-uplot"
ls -l "$out"
