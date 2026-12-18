#!/usr/bin/env bash
# Builds the website into one folder: bash site/build.sh [out-dir]
# Needs mdbook on PATH (0.5.4, the version pages.yml pins). Run from anywhere.
# Output:
#   index.html, style.css, editor.js, camera.js, img/   the home page (site/)
#   media/                        promo video, posters, logo, fonts (from assets/)
#   guide/                        the user guide (mdBook, site/guide)
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:-$root/_site}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"

# The output folder is emptied first, so never let it be the repo or a folder
# with a checkout in it.
if [ "$out" = "$root" ] || [ -e "$out/.git" ] || [ -e "$out/Cargo.toml" ]; then
  echo "refusing to build into $out: pick an empty folder such as _site" >&2
  exit 1
fi
rm -rf "${out:?}"/*
cp "$root/site/index.html" "$root/site/style.css" "$root/site/editor.js" "$root/site/camera.js" "$out/"
cp -r "$root/site/img" "$out/img"

mkdir -p "$out/media"
cp "$root/assets/promo/sightline-promo-1920x1080.mp4" \
   "$root/assets/promo/sightline-promo-1080x1920.mp4" \
   "$root/assets/promo/sightline-promo-1920x1080.jpg" \
   "$root/assets/promo/sightline-promo-preview.webp" \
   "$root/assets/branding/sightline-logo.svg" \
   "$root/assets/branding/sightline-icon.svg" \
   "$root/assets/fonts/Inter-Regular.ttf" \
   "$root/assets/fonts/Inter-SemiBold.ttf" \
   "$root/assets/fonts/Inter-LICENSE.txt" \
   "$out/media/"

mdbook build "$root/site/guide" --dest-dir "$out/guide"

echo "Site built in $out"
