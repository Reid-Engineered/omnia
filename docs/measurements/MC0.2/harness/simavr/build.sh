#!/usr/bin/env bash
# Fetch simavr at the pinned revision into a scratch directory, build libsimavr without libelf
# or avr-gcc, and link probe.c against it. Output: $WORK/simavr-probe.
# Usage: build.sh <work-dir>
set -euo pipefail
REV=13d4ed32433ad7a37bb757b7e0f7dbb5373396c0
HERE="$(cd "$(dirname "$0")" && pwd)"
WORK="${1:?work dir}"
mkdir -p "$WORK"
if [ ! -d "$WORK/simavr/.git" ]; then
  git clone -q https://github.com/buserror/simavr "$WORK/simavr"
fi
git -C "$WORK/simavr" checkout -q "$REV"
# HOMEBREW_PREFIX points away from Homebrew so the Makefile does not demand libelf; ELF
# loading is not used (the harness writes the raw image into flash).
make -C "$WORK/simavr/simavr" obj config HOMEBREW_PREFIX=/nonexistent >/dev/null 2>&1
make -C "$WORK/simavr/simavr" libsimavr -j8 HOMEBREW_PREFIX=/nonexistent >/dev/null 2>&1
LIB="$(ls -d "$WORK"/simavr/simavr/obj-*)"
cc -O2 -std=gnu99 -I"$WORK/simavr/simavr/sim" -o "$WORK/simavr-probe" "$HERE/probe.c" \
  "$LIB/libsimavr.a" -lm
echo "$WORK/simavr-probe"
