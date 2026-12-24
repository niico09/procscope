#!/bin/sh
# Builds procscope with the dashboard inside: one program that needs no other file.
#
# The WebAssembly module is always compiled here from the current sources and is removed again
# afterwards, so any other `blood build` has no dashboard instead of an old one.
#
# Usage, from the workspace root: packages/dashboard/tools/build.sh <output>
# Needs wasm-ld and Clang 19 or newer.
set -eu

output=${1:?usage: packages/dashboard/tools/build.sh <output>}
embed=packages/dashboard/web/embed

if ! printf '#ifndef __has_embed\n#error no #embed\n#endif\n' | "${BLOOD_CC:-clang}" -std=c23 -fsyntax-only -xc - 2>/dev/null; then
  echo "error: embedding the dashboard needs Clang 19 or newer" >&2
  exit 1
fi
# The directory is also the lock: two builds at once would embed each other's module.
mkdir "$embed" || { echo "error: another build is running, or one was killed: remove $embed" >&2; exit 1; }
trap 'rm -f "$embed/surface.wasm"; rmdir "$embed"' EXIT
trap 'exit 130' INT TERM

blood build procscope.dashboard --cdylib --target wasm32-unknown-unknown -o "$embed/surface.wasm"
blood build procscope.cli.main --release -o "$output"
