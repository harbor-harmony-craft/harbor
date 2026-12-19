#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
shell_root="$(cd -- "$script_dir/.." && pwd)"
repo_root="$(cd -- "$shell_root/../.." && pwd)"
patches="$shell_root/deps/patches"
deps="$repo_root/target/deps"

winit_rev="a517b3846ee8457d84ee4975110bfda6797c44dc"
ohos_winit_branch="feat-ohos-3x"
ohos_winit_rev="a3b7acc155244ae2a8c66fdf9bbdeb403f52ff8d"
ability_rev="c912c93d9a618f5a5b2e0c635bbe66604309c447"
glutin_rev="20d1c103172aa4025f02cc94ca16a3169bea789c"
nix_026_rev="08d8ba9fc3b5a0b9f6211bc286e6bf336b7c3463"
i18n_rev="217f4130d7d3dbb21a160f23f6b0021918906cc0"

mkdir -p "$deps"

git_retry() {
  local max_attempts=4
  local attempt=1
  local delay=5
  until GIT_HTTP_LOW_SPEED_LIMIT=1000 GIT_HTTP_LOW_SPEED_TIME=60 "$@"; do
    if [ "$attempt" -ge "$max_attempts" ]; then
      echo "command failed after ${attempt} attempts: $*" >&2
      return 1
    fi
    echo "attempt ${attempt}/${max_attempts} failed; retrying in ${delay}s..." >&2
    sleep "$delay"
    attempt=$((attempt + 1))
    delay=$((delay + 5))
  done
}

get_checkout() {
  local url="$1" rev="$2" dest="$3" label="$4" branch="${5:-}"
  if [ -d "$dest/.git" ]; then
    local head
    head="$(git -C "$dest" rev-parse HEAD 2>/dev/null || true)"
    if [ "$head" != "$rev" ]; then
      git_retry git -C "$dest" fetch --quiet origin || true
      git -C "$dest" checkout --quiet "$rev"
    fi
    echo "$label ready at $dest ($rev)"
    return
  fi
  echo "cloning $label ($rev)"
  local max_attempts=4
  local attempt=1
  local delay=5
  while true; do
    rm -rf "$dest"
    if [ -n "$branch" ]; then
      if GIT_HTTP_LOW_SPEED_LIMIT=1000 GIT_HTTP_LOW_SPEED_TIME=60 git clone --quiet --branch "$branch" "$url" "$dest"; then
        break
      fi
    else
      if GIT_HTTP_LOW_SPEED_LIMIT=1000 GIT_HTTP_LOW_SPEED_TIME=60 git clone --quiet "$url" "$dest"; then
        break
      fi
    fi
    if [ "$attempt" -ge "$max_attempts" ]; then
      echo "failed to clone $label from $url after ${attempt} attempts" >&2
      return 1
    fi
    echo "clone attempt ${attempt}/${max_attempts} for $label failed; retrying in ${delay}s..." >&2
    sleep "$delay"
    attempt=$((attempt + 1))
    delay=$((delay + 5))
  done
  git -C "$dest" checkout --quiet "$rev"
}

apply_patch() {
  local dest="$1" patch_name="$2"
  local patch_file="$patches/$patch_name"
  if [ ! -f "$patch_file" ]; then
    echo "missing patch file: $patch_file" >&2
    exit 1
  fi
  (
    cd "$dest"
    git init --quiet
    git apply --ignore-space-change --whitespace=nowarn "$patch_file"
    rm -rf .git
  )
  echo "  applied $patch_name"
}

sync_tree() {
  local src="$1" dst="$2"
  mkdir -p "$dst"
  if command -v rsync >/dev/null 2>&1; then
    rsync -a --delete --checksum "$src/" "$dst/"
  else
    rm -rf "$dst"
    cp -a "$src" "$dst"
  fi
}

# --- winit: storytold/winit 0.30.13 + richerfu/winit OHOS backend + minimal patches ---
winit_merged="$deps/winit-merged"
winit_stage="$deps/.winit-stage"
winit_fork="$deps/winit-storytold"
ohos_winit="$deps/winit-ohos-backend"
get_checkout "https://github.com/storytold/winit.git" "$winit_rev" "$winit_fork" "winit (suite fork)"
get_checkout "https://github.com/richerfu/winit.git" "$ohos_winit_rev" "$ohos_winit" "winit (OHOS backend)" "$ohos_winit_branch"

rm -rf "$winit_stage"
cp -a "$winit_fork" "$winit_stage"
rm -rf "$winit_stage/.git"
mkdir -p "$winit_stage/src/platform_impl/ohos"
cp -a "$ohos_winit/src/platform_impl/ohos/." "$winit_stage/src/platform_impl/ohos/"
cp -a "$ohos_winit/src/platform/ohos.rs" "$winit_stage/src/platform/ohos.rs"
apply_patch "$winit_stage" "winit-storytold-ohos.patch"
apply_patch "$winit_stage" "winit-ohos-backend.patch"
sync_tree "$winit_stage" "$winit_merged"
rm -rf "$winit_stage"

# --- openharmony-ability 0.3.0 + focusable XComponent & native axis event patch ---
ability="$deps/ability-patched"
ability_stage="$deps/.ability-stage"
rm -rf "$ability_stage"
get_checkout "https://github.com/harmony-contrib/openharmony-ability.git" "$ability_rev" "$ability_stage" "openharmony-ability"
rm -rf "$ability_stage/.git"
apply_patch "$ability_stage" "openharmony-ability.patch"
sync_tree "$ability_stage" "$ability"
rm -rf "$ability_stage"

# --- glutin-winit 0.5.0 + OHOS free_unix guard ---
glutin="$deps/glutin-patched"
glutin_stage="$deps/.glutin-stage"
glutin_upstream="$deps/glutin-upstream"
get_checkout "https://github.com/rust-windowing/glutin.git" "$glutin_rev" "$glutin_upstream" "glutin (glutin-winit 0.5.0)"
rm -rf "$glutin_stage"
cp -a "$glutin_upstream" "$glutin_stage"
rm -rf "$glutin_stage/.git"
apply_patch "$glutin_stage" "glutin-winit-ohos.patch"
sync_tree "$glutin_stage" "$glutin"
rm -rf "$glutin_stage"

# --- nix 0.26.4 + OHOS musl-equivalent target_env guards (serialport) ---
nix_026="$deps/nix-0.26-patched"
nix_026_stage="$deps/.nix-0.26-stage"
nix_026_upstream="$deps/nix-0.26-upstream"
get_checkout "https://github.com/nix-rust/nix.git" "$nix_026_rev" "$nix_026_upstream" "nix 0.26.4"
rm -rf "$nix_026_stage"
cp -a "$nix_026_upstream" "$nix_026_stage"
rm -rf "$nix_026_stage/.git"
apply_patch "$nix_026_stage" "nix-0.26-ohos.patch"
sync_tree "$nix_026_stage" "$nix_026"
rm -rf "$nix_026_stage"

# --- shared craft-i18n locales (if used by app builds) ---
if [ ! -d "$deps/craft-i18n/locales" ]; then
  get_checkout "https://github.com/storytold/craft-i18n.git" "$i18n_rev" "$deps/craft-i18n" "craft-i18n"
fi

echo "ready: target/deps/{winit-merged,ability-patched,glutin-patched,nix-0.26-patched,craft-i18n}"
