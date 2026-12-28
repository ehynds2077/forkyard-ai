#!/bin/sh
# Package only public landing page assets, using the same images as the README.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml)
test -n "$version"
out=target/site
mkdir -p "$out/media"
sed "s/@VERSION@/$version/g" site/index.html > "$out/index.html"
cp site/style.css site/skyline.svg site/tour.js "$out/"
cp assets/fonts/Geist.ttf assets/fonts/Geist-OFL.txt assets/logo/mark-night.png \
    assets/agents/headphones.png assets/agents/sunglasses.png assets/agents/propeller-beanie.png \
    docs/images/dashboard.png docs/images/workflow.png docs/images/changes.png \
    docs/images/question.png docs/images/merge-queue.png "$out/media/"
echo "Built Forkyard $version in $out/"
