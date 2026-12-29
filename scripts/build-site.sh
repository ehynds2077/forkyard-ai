#!/bin/sh
# Build the Astro landing page in target/site.
set -eu
cd "$(dirname "$0")/../site"
npm ci
npm run build
