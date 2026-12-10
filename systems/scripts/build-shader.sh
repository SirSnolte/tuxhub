#!/usr/bin/env bash
# Compiles the compute shader of the GPU load (gpuload/burn.comp) to SPIR-V.
# The result is committed, so builds need no shader compiler.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
glslangValidator -V --target-env vulkan1.0 -o "$root/gpuload/burn.spv" "$root/gpuload/burn.comp"
