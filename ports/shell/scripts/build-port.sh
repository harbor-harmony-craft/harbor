#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -lt 1 ]; then
  echo "Usage: $0 <port-id> [--upstream <name>] [--lib <lib_name>] [--out-dir <dir>] [--debug]" >&2
  exit 2
fi

id="$1"
shift

upstream_name="$id"
lib_name="${id//-/_}_ohos"
out_dir=""
profile="release"

while [ "$#" -gt 0 ]; do
  case "$1" in
    --upstream)
      upstream_name="$2"
      shift 2
      ;;
    --lib)
      lib_name="$2"
      shift 2
      ;;
    --out-dir)
      out_dir="$2"
      shift 2
      ;;
    --debug)
      profile="debug"
      shift
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
shell_root="$(cd -- "$script_dir/.." && pwd)"
repo_root="$(cd -- "$shell_root/../.." && pwd)"
port_root="$repo_root/ports/$id"
hap="$port_root/hap"
rust="$port_root/rust"
upstream_root="$repo_root/upstream/$upstream_name"
if [ -z "$out_dir" ]; then
  out_dir="$repo_root/dist"
fi

if [ ! -d "$port_root" ] || [ ! -d "$hap" ] || [ ! -d "$rust" ]; then
  echo "Unified port directory not found: $port_root" >&2
  exit 1
fi

# Locate HarmonyOS Command Line Tools SDK / NDK.
sdk_home="${DEVECO_SDK_HOME:-${HOS_SDK_HOME:-}}"
ndk="${OHOS_NDK_HOME:-}"

if [ -n "$ndk" ] && [ -d "$ndk/native/llvm/bin" ]; then
  ndk="$ndk/native"
fi
if [ -z "$ndk" ] && [ -n "$sdk_home" ] && [ -d "$sdk_home/default/openharmony/native/llvm/bin" ]; then
  ndk="$sdk_home/default/openharmony/native"
fi
if [ -z "$ndk" ] && [ -n "${DEVECO_HOME:-}" ] && [ -d "${DEVECO_HOME}/sdk/default/openharmony/native/llvm/bin" ]; then
  ndk="${DEVECO_HOME}/sdk/default/openharmony/native"
fi
if [ -z "$ndk" ] || [ ! -x "$ndk/llvm/bin/clang" ]; then
  echo "HarmonyOS NDK (llvm/bin/clang) not found. Set HOS_SDK_HOME / OHOS_NDK_HOME." >&2
  exit 1
fi

if [ -z "$sdk_home" ]; then
  sdk_home="$(cd -- "$ndk/../.." && pwd)"
fi
cli_root="$(cd -- "$sdk_home/.." && pwd)"

find_tool() {
  local name="$1"
  if command -v "$name" >/dev/null 2>&1; then
    command -v "$name"
    return 0
  fi
  local candidate
  for candidate in \
    "$cli_root/bin/$name" \
    "$cli_root/tools/ohpm/bin/$name" \
    "$cli_root/tools/hvigor/bin/$name" \
    "$cli_root/ohpm/bin/$name" \
    "$cli_root/hvigor/bin/$name"; do
    if [ -x "$candidate" ]; then
      echo "$candidate"
      return 0
    fi
  done
  return 1
}

ohpm_bin="$(find_tool ohpm)" || { echo "ohpm not found on PATH or under $cli_root" >&2; exit 1; }
hvigor_bin="$(find_tool hvigorw)" || { echo "hvigorw not found on PATH or under $cli_root" >&2; exit 1; }

export PATH="$ndk/llvm/bin:$ndk/build-tools/cmake/bin:$cli_root/tool/node/bin:$cli_root/tools/node/bin:$PATH"
export OHOS_NDK_HOME="$ndk"
export DEVECO_SDK_HOME="$sdk_home"
export HOS_SDK_HOME="$sdk_home"
export OHOS_CC="$ndk/llvm/bin/clang"
export OHOS_AR="$ndk/llvm/bin/llvm-ar"
export CMAKE_GENERATOR="Ninja"
export CMAKE_TOOLCHAIN_FILE_aarch64_unknown_linux_ohos="$ndk/build/cmake/ohos.toolchain.cmake"
export CC_SHELL_ESCAPED_FLAGS="1"
export HVIGOR_USER_HOME="${HVIGOR_USER_HOME:-$repo_root/target/hvigor/$id}"
export PROJECT_CACHE="$HVIGOR_USER_HOME"

if [ -d "$repo_root/target/deps/craft-i18n-$id/locales" ]; then
  export CRAFT_I18N_DIR="$repo_root/target/deps/craft-i18n-$id"
elif [ -d "$repo_root/target/deps/craft-i18n/locales" ]; then
  export CRAFT_I18N_DIR="$repo_root/target/deps/craft-i18n"
fi

version_name="$(python3 -c '
import json, re, sys
with open(sys.argv[1], "r", encoding="utf-8") as f:
    raw = re.sub(r"//.*", "", f.read())
    raw = re.sub(r",(\s*[}\]])", r"\1", raw)
data = json.loads(raw)
print(data["app"]["versionName"])
' "$hap/AppScope/app.json5")"
export HARBOR_APP_VERSION="$version_name"

cargo_target_dir="${CARGO_TARGET_DIR:-$repo_root/target/cargo/$id}"
mkdir -p "$cargo_target_dir"

patches_dir="$port_root/patches"
applied_any=0

cleanup() {
  if [ "$applied_any" -eq 1 ] && [ -d "$upstream_root" ]; then
    git -C "$upstream_root" checkout -- . >/dev/null 2>&1 || true
    git -C "$upstream_root" clean -fd >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

if [ -d "$patches_dir" ] && [ -d "$upstream_root" ]; then
  while IFS= read -r -d '' patch_file; do
    if git -C "$upstream_root" apply --reverse --ignore-whitespace --check "$patch_file" >/dev/null 2>&1; then
      applied_any=1
      continue
    fi
    git -C "$upstream_root" apply --ignore-whitespace "$patch_file"
    applied_any=1
    echo "applied patch: $(basename "$patch_file")"
  done < <(find "$patches_dir" -maxdepth 1 -name '*.patch' -print0 | sort -z)
fi

triple="aarch64-unknown-linux-ohos"
echo "building $id ($triple, $profile)"
(
  cd "$rust"
  export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_OHOS_LINKER="$ndk/llvm/bin/clang"
  export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_OHOS_RUSTFLAGS="-C link-arg=--target=aarch64-linux-ohos -C link-arg=--sysroot=$ndk/sysroot -C link-arg=--ld-path=$ndk/llvm/bin/ld.lld"
  export CC_aarch64_unknown_linux_ohos="$ndk/llvm/bin/clang"
  export CXX_aarch64_unknown_linux_ohos="$ndk/llvm/bin/clang++"
  export AR_aarch64_unknown_linux_ohos="$ndk/llvm/bin/llvm-ar"
  export CFLAGS_aarch64_unknown_linux_ohos="--target=aarch64-linux-ohos --sysroot=$ndk/sysroot"
  export CXXFLAGS_aarch64_unknown_linux_ohos="--target=aarch64-linux-ohos --sysroot=$ndk/sysroot"

  if [ "$profile" = "release" ]; then
    cargo build --release --target "$triple" --target-dir "$cargo_target_dir"
  else
    cargo build --target "$triple" --target-dir "$cargo_target_dir"
  fi
)

cleanup
applied_any=0

abi_dir="$hap/entry/libs/arm64-v8a"
rm -rf "$hap/entry/libs/x86_64"
mkdir -p "$abi_dir"
cp -f "$cargo_target_dir/$triple/$profile/lib$lib_name.so" "$abi_dir/lib$lib_name.so"

shell_arkts="$shell_root/arkts"
hap_shell_dir="$hap/entry/src/main/ets/shell"
mkdir -p "$hap_shell_dir" "$hap/entry/src/main/cpp/types/lib$lib_name"
cp -f "$shell_arkts/ShellHost.ets" "$hap_shell_dir/ShellHost.ets"
cp -f "$shell_arkts/Index.d.ts" "$hap/entry/src/main/cpp/types/lib$lib_name/Index.d.ts"

version_name="$(python3 -c '
import json, re, sys
with open(sys.argv[1], "r", encoding="utf-8") as f:
    raw = re.sub(r"//.*", "", f.read())
    raw = re.sub(r",(\s*[}\]])", r"\1", raw)
data = json.loads(raw)
print(data["app"]["versionName"])
' "$hap/AppScope/app.json5")"

if [ -f "$hap/entry/src/main/module.json5" ]; then
  python3 -c '
import re, sys
path, ver = sys.argv[1], sys.argv[2]
with open(path, "r", encoding="utf-8") as f:
    raw = f.read()
updated = re.sub(r"(\{\s*\"name\"\s*:\s*\"harbor\.version\"\s*,\s*\"value\"\s*:\s*\")[^\"]*(\"\s*\})", rf"\g<1>{ver}\g<2>", raw)
if updated != raw:
    with open(path, "w", encoding="utf-8", newline="") as f:
        f.write(updated)
' "$hap/entry/src/main/module.json5" "$version_name"
fi

(
  cd "$hap"
  if [ ! -d "$hap/entry/oh_modules/@ohos-rs" ] || [ ! -d "$hap/oh_modules" ]; then
    "$ohpm_bin" install --all
  fi
  rm -rf "$hap/entry/build"
  "$hvigor_bin" assembleHap --mode module -p product=default -p buildMode="$profile" --no-daemon
)

hap_out="$hap/entry/build/default/outputs/default/entry-default-unsigned.hap"
if [ ! -f "$hap_out" ]; then
  echo "Expected unsigned HAP not found at $hap_out" >&2
  exit 1
fi

mkdir -p "$out_dir"
dest_hap="$out_dir/${id}-${version_name}-harmonyos-universal.hap"
cp -f "$hap_out" "$dest_hap"
echo "built HAP: $dest_hap"
