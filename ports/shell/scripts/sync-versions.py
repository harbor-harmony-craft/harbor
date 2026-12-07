#!/usr/bin/env python3
"""Sync versionName/versionCode/harbor.version across HarmonyOS ports from upstream Cargo.toml files."""

from __future__ import annotations

import argparse
import pathlib
import re
import sys

try:
    import tomllib  # type: ignore[import-not-found]
except ImportError:  # Python < 3.11 fallback
    tomllib = None


def parse_upstream_version(cargo_toml: pathlib.Path) -> str:
    text = cargo_toml.read_text(encoding="utf-8")
    if tomllib is not None:
        data = tomllib.loads(text)
        ws_ver = data.get("workspace", {}).get("package", {}).get("version")
        if isinstance(ws_ver, str) and ws_ver:
            return ws_ver
        pkg_ver = data.get("package", {}).get("version")
        if isinstance(pkg_ver, str) and pkg_ver:
            return pkg_ver
    # Regex fallback: look inside [workspace.package] or [package]
    section = ""
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            section = stripped
            continue
        if section in ("[workspace.package]", "[package]"):
            m = re.match(r'^version\s*=\s*"([^"]+)"', stripped)
            if m:
                return m.group(1)
    raise ValueError(f"Could not find version in {cargo_toml}")


def version_to_code(version: str) -> int:
    core = version.split("-", 1)[0].split("+", 1)[0]
    parts = [int(p) for p in core.split(".")[:3] if p.isdigit()]
    while len(parts) < 3:
        parts.append(0)
    major, minor, patch = parts[0], parts[1], parts[2]
    return major * 1_000_000 + minor * 10_000 + patch * 100


def sync_port(repo_root: pathlib.Path, port_name: str, check_only: bool) -> list[str]:
    port_dir = repo_root / "ports" / port_name
    cargo_toml = repo_root / "upstream" / port_name / "Cargo.toml"
    app_json5 = port_dir / "hap" / "AppScope" / "app.json5"
    mod_json5 = port_dir / "hap" / "entry" / "src" / "main" / "module.json5"

    if not cargo_toml.is_file() or not app_json5.is_file():
        return []

    upstream_ver = parse_upstream_version(cargo_toml)
    changes: list[str] = []

    app_text = app_json5.read_text(encoding="utf-8")
    m_name = re.search(r'("versionName"\s*:\s*")([^"]+)(")', app_text)
    m_code = re.search(r'("versionCode"\s*:\s*)(\d+)', app_text)
    if not m_name or not m_code:
        raise ValueError(f"Missing versionName or versionCode in {app_json5}")

    old_name = m_name.group(2)
    old_code = int(m_code.group(2))
    if old_name != upstream_ver:
        new_code = max(old_code + 1, version_to_code(upstream_ver))
        changes.append(f"{port_name} app.json5: {old_name} ({old_code}) -> {upstream_ver} ({new_code})")
        if not check_only:
            updated = re.sub(
                r'("versionName"\s*:\s*")([^"]+)(")',
                lambda m: f"{m.group(1)}{upstream_ver}{m.group(3)}",
                app_text,
                count=1,
            )
            updated = re.sub(
                r'("versionCode"\s*:\s*)(\d+)',
                lambda m: f"{m.group(1)}{new_code}",
                updated,
                count=1,
            )
            app_json5.write_text(updated, encoding="utf-8", newline="\n")

    if mod_json5.is_file():
        mod_text = mod_json5.read_text(encoding="utf-8")
        pattern = r'(\{\s*"name"\s*:\s*"harbor\.version"\s*,\s*"value"\s*:\s*")([^"]+)("\s*\})'
        m_mod = re.search(pattern, mod_text)
        if m_mod:
            old_mod_ver = m_mod.group(2)
            if old_mod_ver != upstream_ver:
                changes.append(f"{port_name} module.json5: harbor.version {old_mod_ver} -> {upstream_ver}")
                if not check_only:
                    updated_mod = re.sub(
                        pattern,
                        lambda m: f"{m.group(1)}{upstream_ver}{m.group(3)}",
                        mod_text,
                        count=1,
                    )
                    mod_json5.write_text(updated_mod, encoding="utf-8", newline="\n")

    return changes


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apps", default="all", help="Comma-separated port names or 'all'")
    parser.add_argument("--check", action="store_true", help="Fail with exit code 1 if any port differs")
    args = parser.parse_args()

    repo_root = pathlib.Path(__file__).resolve().parents[3]
    ports_dir = repo_root / "ports"

    if args.apps in ("", "all"):
        apps = sorted(
            p.name
            for p in ports_dir.iterdir()
            if p.is_dir() and (p / "hap" / "AppScope" / "app.json5").is_file()
        )
    else:
        apps = [a.strip() for a in args.apps.split(",") if a.strip()]

    all_changes: list[str] = []
    for app in apps:
        all_changes.extend(sync_port(repo_root, app, check_only=args.check))

    if all_changes:
        for line in all_changes:
            print(line)
        if args.check:
            return 1
    else:
        print("All checked ports match upstream Cargo.toml versions.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
