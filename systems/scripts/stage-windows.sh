#!/usr/bin/env bash
# Prepares the Windows-only parts of Systems for the tuxhub installer in
# target/systems-windows/: the LibreHardwareMonitor companion (sensors and
# fans) and the PawnIO setup (fan driver), checked against its SHA-256.
# Runs on the Windows build machine before `tauri build`; needs dotnet.
set -euo pipefail

PAWNIO_VERSION=2.2.0
PAWNIO_SHA256=1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032

systems=$(cd "$(dirname "$0")/.." && pwd)
out="$systems/../target/systems-windows"
rm -rf "$out"
mkdir -p "$out/lhm"

dotnet build "$systems/windows/lhm" -c Release -f net472
bin="$systems/windows/lhm/bin/Release/net472/win-x64"
cp "$bin"/*.dll "$bin"/*.exe "$bin"/*.config "$out/lhm/"

curl -fsSL -o "$out/PawnIO_setup.exe" \
  "https://github.com/namazso/PawnIO.Setup/releases/download/$PAWNIO_VERSION/PawnIO_setup.exe"
echo "$PAWNIO_SHA256  $out/PawnIO_setup.exe" | sha256sum -c

# The helper installs only these files (build.rs).
(cd "$out" && sha256sum PawnIO_setup.exe lhm/* >SHA256SUMS)
touch "$systems/build.rs"
