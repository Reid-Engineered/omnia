#!/usr/bin/env bash
# Peak resident memory of each harness for one 10,000,000-cycle MCTC3 run (macOS /usr/bin/time -l).
# Usage: bash rss.sh <work-dir>  > rss.txt
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"; W="${1:?work dir}"; R="$W/rust-target/release"
for c in "avr8js:node $HERE/harness/avr8js/probe.mjs" "simavr:$W/simavr-probe" "litz-avr:$R/litz" \
         "avr8rs:$R/avr8rs" "avr-emulator:$R/avremu"; do
  name="${c%%:*}"; cmd="${c#*:}"
  rss=$( { /usr/bin/time -l $cmd "$HERE/probes/mctc3.bin" 10000000 --bench >/dev/null; } 2>&1 \
        | awk '/maximum resident set size/ {print $1}')
  echo "$name max_rss_bytes=$rss"
done
