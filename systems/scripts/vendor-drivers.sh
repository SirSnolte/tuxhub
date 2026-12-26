#!/usr/bin/env bash
# Copies the sources of the out-of-tree fan drivers into drivers/, from a
# fixed commit whose archive must match its SHA-256. Systems ships them and
# builds them with DKMS on the PC (spec: tuxhub-intern/specs/systems-fans.md
# §8.5); nothing is downloaded at run time. Only the files needed to build
# are kept; each driver keeps its own license (GPL-2.0).
#
#   scripts/vendor-drivers.sh
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# name  repository  commit  sha256-of-archive  files
DRIVERS=(
  "nct6687d Fred78290/nct6687d 3e4861052c5d7931e66b6cb6a6484e733ff8a419 8f9cd5249225459a9a2d58b02e520b711ac0b0593183972e3206565ba68dd5a9 nct6687.c,Kbuild,Makefile,LICENSE"
  "it87 frankcrawford/it87 e4acfda0b104f63d92868ec628775923b1ad9da8 641526231ecdf04768e2686b936ab13b7dc02323d050bbd90891d5b946b6cef5 it87.c,compat.h,Makefile,COPYING"
)

for line in "${DRIVERS[@]}"; do
  read -r name repo commit sha files <<<"$line"
  archive="$work/$name.tar.gz"
  curl -fsSL "https://codeload.github.com/$repo/tar.gz/$commit" -o "$archive"
  echo "$sha  $archive" | sha256sum -c --quiet
  mkdir -p "$work/$name"
  tar xzf "$archive" -C "$work/$name" --strip-components=1
  out="$root/drivers/$name"
  rm -rf "$out"
  mkdir -p "$out"
  IFS=, read -ra keep <<<"$files"
  for f in "${keep[@]}"; do
    cp "$work/$name/$f" "$out/$f"
  done
  printf '%s %s %s\n' "$repo" "$commit" "$sha" >"$out/SOURCE"
  echo "$name: ${keep[*]}"
done
# The root program of the setup takes only these files.
(cd "$root/drivers" && sha256sum -- */[!S]* >SHA256SUMS)
