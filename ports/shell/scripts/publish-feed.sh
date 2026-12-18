#!/usr/bin/env bash
set -euo pipefail

new_haps_dir="${1:-new-haps}"
repo="${REPO:?REPO environment variable must be set}"

mkdir -p "$new_haps_dir" release-haps
shopt -s nullglob
new_files=("$new_haps_dir"/*-harmonyos-universal.hap)
if [ "${#new_files[@]}" -eq 0 ]; then
  echo "No built HAPs succeeded in this run; skipping feed update."
  exit 0
fi

# Ensure target release exists.
if ! gh release view harbor-feed --repo "$repo" >/dev/null 2>&1; then
  gh release create harbor-feed \
    --repo "$repo" \
    --title "Harbor HarmonyOS Feed" \
    --notes "Unsigned arm64 HarmonyOS HAP builds and harbor-feed.json manifest for Craft Launcher."
fi

# Fetch existing HAPs so partial per-app builds preserve untouched apps in the feed.
gh release download harbor-feed \
  --repo "$repo" \
  --pattern '*-harmonyos-universal.hap' \
  --dir release-haps || true

# Remove superseded old-version assets locally and remotely for rebuilt apps.
remote_assets="$(gh release view harbor-feed --repo "$repo" --json assets --jq '.assets[].name' || true)"
for hap_path in "${new_files[@]}"; do
  fname="$(basename "$hap_path")"
  app_prefix="$(python3 -c '
import re, sys
m = re.match(r"^([a-z0-9-]+)-\d", sys.argv[1])
print(m.group(1) if m else "")
' "$fname")"
  if [ -n "$app_prefix" ]; then
    rm -f release-haps/"${app_prefix}"-[0-9]*-harmonyos-universal.hap
    while IFS= read -r existing_name; do
      if [[ "$existing_name" == "${app_prefix}"-[0-9]*-harmonyos-universal.hap ]] && [ "$existing_name" != "$fname" ]; then
        gh release delete-asset harbor-feed "$existing_name" --repo "$repo" --yes || true
      fi
    done <<< "$remote_assets"
  fi
  cp -f "$hap_path" release-haps/
done

cargo run \
  --manifest-path ports/craft-launcher/tools/feed/Cargo.toml \
  --release -- \
  --dir release-haps \
  --base-url "https://github.com/${repo}/releases/download/harbor-feed" \
  --out harbor-feed.json \
  --bundle mailcraft=io.github.zidan44.mailcraft

gh release upload harbor-feed "${new_files[@]}" harbor-feed.json --repo "$repo" --clobber
