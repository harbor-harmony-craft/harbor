#!/usr/bin/env python3
"""Scan craft-libs and upstream Craft apps for OS-specific code boundaries.

Produces a compact JSON report under `target/tmp/os-audit-raw.json` listing:
- OS-bound Cargo dependencies (`zbus`, `rfd`, `arboard`, `keyring`, `cups`, ...)
- Production `.rs` files containing non-wasm OS `#[cfg(...)]` / `cfg!(...)` branches
- Direct Linux/Unix runtime assumptions (`/usr/share/fonts`, `libfontconfig`, `xdg-open`,
  `org.freedesktop`, `Command::new`, `lpstat`, `speech-dispatcher`, `SecretService`, ...)
"""

import glob
import json
import os
import re
from collections import defaultdict

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CRAFT_LIBS_CANDIDATES = sorted(
    glob.glob(os.path.expanduser(r"~\.cargo\git\checkouts\craft-libs-*\*")),
    key=os.path.getmtime,
    reverse=True,
)

ROOTS = {
    "craft-libs": CRAFT_LIBS_CANDIDATES[0] if CRAFT_LIBS_CANDIDATES else "",
    "wordcraft": os.path.join(REPO_ROOT, "upstream", "wordcraft"),
    "gridcraft": os.path.join(REPO_ROOT, "upstream", "gridcraft"),
    "mailcraft": os.path.join(REPO_ROOT, "upstream", "mailcraft"),
    "photocraft": os.path.join(REPO_ROOT, "upstream", "photocraft"),
}

OS_CRATES_RE = re.compile(
    r"^\s*(zbus|rfd|arboard|keyring|secret-service|open|opener|webbrowser|notify-rust|"
    r"dirs|directories|xdg|fontconfig|font-kit|fontdb|ipp|cups|libloading|tts|speech|"
    r"wayland|x11|windows|windows-sys|winapi|objc2?|core-foundation|core-graphics|cocoa|"
    r"ashpd|dark-light|sys-locale|rustls-platform-verifier|rustls-native-certs|native-tls|"
    r"trash|tray-icon|rodio|cpal|wacom|tablet|lcms2|qcms|moxcms|notify|clipboard|"
    r"copypasta|ksni|gtk|gio|accesskit|atspi|fontique|swash|rustybuzz)\b",
    re.M,
)

CFG_RE = re.compile(
    r"(?:#\[cfg\([^]]*\b(?:target_os|unix|windows|linux|macos|wasm32|android|ios|target_env)\b[^]]*\)\]"
    r"|cfg!\([^)]*\b(?:target_os|unix|windows|linux|macos|wasm32|android|ios|target_env)\b[^)]*\))"
)

RUNTIME_RE = re.compile(
    r"(/usr/share/fonts|/usr/local/share/fonts|libfontconfig|xdg-open|dbus|org\.freedesktop|"
    r"zenity|kdialog|Command::new\(|wl-copy|xclip|xsel|notify-send|lpstat|\blpr\b|"
    r"speech-dispatcher|ssip|SecretService|/etc/fonts|/etc/ssl|ca-certificates|"
    r"XDG_CONFIG_HOME|XDG_DATA_HOME|XDG_CACHE_HOME|DISPLAY|WAYLAND_DISPLAY|osascript|"
    r"freedesktop\.portal|libcups|libX11|libwayland|libgtk)",
    re.I,
)


def scan_repo(root: str) -> dict:
    crates_found = set()
    cfg_files = defaultdict(set)
    runtime_hits = defaultdict(list)

    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = [
            d
            for d in dirnames
            if d not in (".git", "target", "node_modules", "tests", "benches", "examples")
        ]
        for fn in filenames:
            full = os.path.join(dirpath, fn)
            rel = os.path.relpath(full, root).replace("\\", "/")
            if fn == "Cargo.toml":
                try:
                    txt = open(full, "r", encoding="utf-8", errors="ignore").read()
                except OSError:
                    continue
                for m in OS_CRATES_RE.finditer(txt):
                    crates_found.add(m.group(1))
            elif fn.endswith(".rs") and "test" not in fn.lower() and "/tests/" not in rel.lower():
                try:
                    txt = open(full, "r", encoding="utf-8", errors="ignore").read()
                except OSError:
                    continue
                for m in CFG_RE.finditer(txt):
                    s = m.group(0)
                    for tag in ("linux", "windows", "macos", "unix", "android", "ios", "ohos", "wasm32"):
                        if tag in s:
                            cfg_files[rel].add(tag)
                for idx, line in enumerate(txt.splitlines(), 1):
                    stripped = line.lstrip()
                    if stripped.startswith("//"):
                        continue
                    m = RUNTIME_RE.search(line)
                    if m:
                        runtime_hits[rel].append((idx, m.group(1), stripped[:130]))

    non_wasm_cfg = {
        k: sorted(v)
        for k, v in sorted(cfg_files.items())
        if any(t in v for t in ("linux", "windows", "macos", "unix", "android", "ios", "ohos"))
    }
    return {
        "root": root,
        "os_crates": sorted(crates_found),
        "cfg_files_non_wasm": non_wasm_cfg,
        "runtime_hits": {k: v[:8] for k, v in sorted(runtime_hits.items())},
    }


def main() -> None:
    report = {}
    for name, root in ROOTS.items():
        if root and os.path.isdir(root):
            report[name] = scan_repo(root)

    out_path = os.path.join(REPO_ROOT, "target", "tmp", "os-audit-raw.json")
    os.makedirs(os.path.dirname(out_path), exist_ok=True)
    with open(out_path, "w", encoding="utf-8") as f:
        json.dump(report, f, indent=2, ensure_ascii=False)

    for name, data in report.items():
        n_cfg = len(data["cfg_files_non_wasm"])
        n_rt = len(data["runtime_hits"])
        print(f"=== {name} ===")
        print(f"  OS crates ({len(data['os_crates'])}): {', '.join(data['os_crates'])}")
        print(f"  Non-wasm OS cfg files: {n_cfg} | Runtime Linux/Unix hit files: {n_rt}")
    print(f"\nWrote {out_path}")


if __name__ == "__main__":
    main()
