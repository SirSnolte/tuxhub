#!/usr/bin/env bash
# Runs the tests as Windows programs under Wine, in a Wine prefix of their
# own, so nothing touches ~/.wine. Needs the Rust standard library for
# x86_64-pc-windows-gnu, MinGW and Wine.
#
#   scripts/test-windows.sh [cargo test arguments]
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
target=x86_64-pc-windows-gnu
cd "$root"
build=$(cargo metadata --format-version 1 --no-deps | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
export WINEPREFIX="${WINEPREFIX:-$build/wine-prefix}"
export WINEDEBUG="${WINEDEBUG:--all}"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine

cargo test --target "$target" --no-run
# GNU builds load WebView2Loader.dll at run time; Wine finds it on WINEPATH.
loader=$(find "$build/$target/debug/build" -path '*webview2-com-sys*/out/x64/WebView2Loader.dll' | head -n 1)
export WINEPATH="$(winepath -w "$(dirname "$loader")")"
cargo test --target "$target" "$@" -- --test-threads=1
