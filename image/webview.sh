#!/bin/bash
# Get LineageOS's build of WebView, Android's web browser part, for the x86_64 image.
# usage: image/webview.sh <out.apk>
# To take a newer one: the three lines below, from webview.apk's newest commit in https://github.com/LineageOS/$repo, and
# the version in THIRD-PARTY.md.
set -euo pipefail
repo=android_external_chromium-webview_prebuilt_x86_64
version=159.0.8154.80
sha256=c66024c85de04313e96a9d79dda3f07b2f5251dc6329fcc0949369d5f1c80c85
size=362746269
out=$1
cache=${XDG_CACHE_HOME:-$HOME/.cache}/waydroid-pogue-build/webview-$version.apk
right() { echo "$sha256  $1" | sha256sum --check --status &>/dev/null; }
if ! right "$cache"; then
  mkdir -p "$(dirname "$cache")"
  # (the file itself is in LineageOS's store for large files, which gives an address for it)
  address=$(curl -fsS --proto '=https' -H 'Accept: application/vnd.git-lfs+json' -H 'Content-Type: application/vnd.git-lfs+json' \
    -d "{\"operation\":\"download\",\"transfers\":[\"basic\"],\"objects\":[{\"oid\":\"$sha256\",\"size\":$size}]}" \
    "https://review.lineageos.org/LineageOS/$repo.git/info/lfs/objects/batch" |
    python3 -Ic 'import json, sys; print(json.load(sys.stdin)["objects"][0]["actions"]["download"]["href"])')
  curl -fsSL --proto '=https' --proto-redir '=https' -o "$cache.part" -- "$address"
  right "$cache.part" || { echo "WebView $version: not the file it should be" >&2; rm -f "$cache.part"; exit 1; }
  mv "$cache.part" "$cache"
fi
cp "$cache" "$out"
chmod 644 "$out"
