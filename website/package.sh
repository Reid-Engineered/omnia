#!/bin/sh
# Stage only the public files in a new directory, with index.html at the root.
set -eu
dest=${1:?Usage: package.sh NEW_DIRECTORY}
mkdir "$dest"
dest=$(cd "$dest" && pwd)
cd "$(dirname "$0")/.."
mkdir -p "$dest/brand" "$dest/design/mockups" "$dest/examples/circuits"
sed 's|\.\./||g' website/index.html > "$dest/index.html"
cp website/style.css website/filter.js "$dest/"
cp brand/omnia-app-icon.svg brand/omnia-wordmark-white.svg "$dest/brand/"
cp design/mockups/workspace-graphite.png design/mockups/workspace-gray.png "$dest/design/mockups/"
cp examples/circuits/resistor-bridge.omnia examples/circuits/rc-lowpass.omnia \
   examples/circuits/wien-bridge-oscillator.omnia "$dest/examples/circuits/"
