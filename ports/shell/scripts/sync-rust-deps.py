#!/usr/bin/env python3
"""Sync Rust git revisions, [patch.crates-io], and Cargo.lock across Harbor ports from upstream."""

from __future__ import annotations

import argparse
import contextlib
import json
import pathlib
import re
import subprocess
import sys
import tomllib
from collections import Counter

STORYTOLD_RE = re.compile(r"^https://github\.com/storytold/([A-Za-z0-9_.-]+?)(?:\.git)?/?$")
SKIP_REPOS = {"winit"}


def canonical_repo(url: str) -> str | None:
    m = STORYTOLD_RE.match(url.strip())
    return m.group(1) if m else None


def iter_dep_dicts(table: dict) -> list[tuple[str, dict]]:
    out: list[tuple[str, dict]] = []
    for k, v in table.items():
        if isinstance(v, dict):
            out.append((k, v))
    return out


def collect_upstream_revs(upstream_dir: pathlib.Path) -> dict[str, str]:
    """Collect canonical storytold/<repo> -> rev mappings from upstream manifests & Cargo.lock."""
    repo_revs: dict[str, str] = {}
    root_toml = upstream_dir / "Cargo.toml"
    if not root_toml.is_file():
        return repo_revs

    data = tomllib.loads(root_toml.read_text(encoding="utf-8"))

    # 1. Explicit `craft` crate rev wins for `craft-libs` when multiple revs coexist.
    candidate_sources: list[dict] = []
    ws_deps = data.get("workspace", {}).get("dependencies", {})
    root_deps = data.get("dependencies", {})
    candidate_sources.extend([ws_deps, root_deps])

    for group_name in ("apps", "crates"):
        group_dir = upstream_dir / group_name
        if group_dir.is_dir():
            for child in sorted(group_dir.iterdir()):
                mpath = child / "Cargo.toml"
                if mpath.is_file():
                    try:
                        cdata = tomllib.loads(mpath.read_text(encoding="utf-8"))
                        candidate_sources.append(cdata.get("dependencies", {}))
                    except Exception:
                        pass

    for dep_map in candidate_sources:
        for name, spec in iter_dep_dicts(dep_map):
            url = spec.get("git")
            rev = spec.get("rev")
            if not isinstance(url, str) or not isinstance(rev, str):
                continue
            repo = canonical_repo(url)
            if not repo or repo in SKIP_REPOS:
                continue
            if name == "craft" and repo == "craft-libs":
                repo_revs[repo] = rev

    # 2. Fill remaining repos from workspace/root/member dependencies (most frequent rev wins).
    counts: dict[str, Counter[str]] = {}
    for dep_map in candidate_sources:
        for _, spec in iter_dep_dicts(dep_map):
            url = spec.get("git")
            rev = spec.get("rev")
            if not isinstance(url, str) or not isinstance(rev, str):
                continue
            repo = canonical_repo(url)
            if not repo or repo in SKIP_REPOS or repo in repo_revs:
                continue
            counts.setdefault(repo, Counter())[rev] += 1

    # 3. Also check upstream [patch.crates-io].
    up_patches = data.get("patch", {}).get("crates-io", {})
    for _, spec in iter_dep_dicts(up_patches):
        url = spec.get("git")
        rev = spec.get("rev")
        if not isinstance(url, str) or not isinstance(rev, str):
            continue
        repo = canonical_repo(url)
        if not repo or repo in SKIP_REPOS or repo in repo_revs:
            continue
        counts.setdefault(repo, Counter())[rev] += 1

    for repo, counter in counts.items():
        if repo not in repo_revs and counter:
            repo_revs[repo] = counter.most_common(1)[0][0]

    # 4. Fallback to upstream Cargo.lock if any repo rev is still missing.
    up_lock = upstream_dir / "Cargo.lock"
    if up_lock.is_file():
        lock_text = up_lock.read_text(encoding="utf-8", errors="replace")
        lock_counts: dict[str, Counter[str]] = {}
        for m in re.finditer(
            r'source\s*=\s*"git\+https://github\.com/storytold/([A-Za-z0-9_.-]+?)(?:\.git)?(?:\?[^"#]*)?#([0-9a-fA-F]{7,40})"',
            lock_text,
        ):
            repo, rev = m.group(1), m.group(2)
            if repo not in SKIP_REPOS and len(rev) == 40:
                lock_counts.setdefault(repo, Counter())[rev] += 1
        for repo, counter in lock_counts.items():
            if repo not in repo_revs and counter:
                repo_revs[repo] = counter.most_common(1)[0][0]

    return repo_revs


def format_inline_table(spec: dict) -> str:
    preferred = ["version", "package", "git", "branch", "tag", "rev"]
    keys = [k for k in preferred if k in spec] + [k for k in spec if k not in preferred]
    parts: list[str] = []
    for k in keys:
        v = spec[k]
        if isinstance(v, bool):
            parts.append(f"{k} = {'true' if v else 'false'}")
        elif isinstance(v, (int, float)):
            parts.append(f"{k} = {v}")
        elif isinstance(v, str):
            parts.append(f"{k} = {json.dumps(v)}")
        elif isinstance(v, list):
            items = ", ".join(json.dumps(str(x)) for x in v)
            parts.append(f"{k} = [{items}]")
        else:
            raise ValueError(f"Unsupported value type in [patch.crates-io] for {k}: {type(v)}")
    return "{ " + ", ".join(parts) + " }"


def sync_patch_crates_io(port_text: str, up_patches: dict) -> tuple[str, list[str]]:
    if not up_patches:
        return port_text, []

    port_data = tomllib.loads(port_text)
    port_patches = port_data.get("patch", {}).get("crates-io", {})
    if not isinstance(port_patches, dict):
        port_patches = {}

    local_keys = [
        k for k, v in port_patches.items() if isinstance(v, dict) and "path" in v
    ]
    local_set = set(local_keys)

    desired: dict[str, dict] = {k: port_patches[k] for k in local_keys}
    for k, v in up_patches.items():
        if k in SKIP_REPOS or k in local_set:
            continue
        if isinstance(v, dict):
            desired[k] = v

    if desired == port_patches:
        return port_text, []

    lines = port_text.splitlines()
    sec_start = None
    sec_end = len(lines)
    for idx, line in enumerate(lines):
        stripped = line.strip()
        if re.match(r"^\[patch\.crates-io\]\s*(?:#.*)?$", stripped):
            sec_start = idx
            for j in range(idx + 1, len(lines)):
                s2 = lines[j].strip()
                if s2.startswith("[") and s2.endswith("]") and not s2.startswith("[["):
                    sec_end = j
                    break
            break

    preserved_local_lines: list[str] = []
    seen_local: set[str] = set()
    if sec_start is not None:
        i = sec_start + 1
        while i < sec_end:
            raw = lines[i]
            m = re.match(r"^\s*([A-Za-z0-9_-]+)\s*=", raw)
            if m and m.group(1) in local_set:
                preserved_local_lines.append(raw)
                seen_local.add(m.group(1))
            i += 1

    for k in local_keys:
        if k not in seen_local:
            preserved_local_lines.append(f"{k} = {format_inline_table(port_patches[k])}")

    upstream_lines = [
        f"{k} = {format_inline_table(v)}"
        for k, v in desired.items()
        if k not in local_set
    ]
    new_body = preserved_local_lines + upstream_lines

    if sec_start is not None:
        new_lines = lines[: sec_start + 1] + new_body + lines[sec_end:]
    else:
        new_lines = lines + ["", "[patch.crates-io]"] + new_body

    new_text = "\n".join(new_lines) + "\n"
    return new_text, [f"[patch.crates-io] synced ({len(upstream_lines)} upstream entries)"]


def update_storytold_git_revs(toml_text: str, repo_revs: dict[str, str]) -> tuple[str, list[str]]:
    changes: list[str] = []

    def replace_inline(m: re.Match[str]) -> str:
        block = m.group(0)
        m_git = re.search(r'\bgit\s*=\s*"([^"]+)"', block)
        m_rev = re.search(r'(\brev\s*=\s*")([0-9a-fA-F]+)(")', block)
        if not m_git or not m_rev:
            return block
        repo = canonical_repo(m_git.group(1))
        if not repo or repo not in repo_revs:
            return block
        target_rev = repo_revs[repo]
        old_rev = m_rev.group(2)
        if old_rev == target_rev:
            return block
        changes.append(f"{repo} rev {old_rev[:8]} -> {target_rev[:8]}")
        return block[: m_rev.start(2)] + target_rev + block[m_rev.end(2) :]

    # Inline tables `{ ... }` (no nested braces expected in TOML dependency tables)
    new_text = re.sub(r"\{[^{}]*\}", replace_inline, toml_text, flags=re.DOTALL)
    return new_text, changes


@contextlib.contextmanager
def apply_patches_temp(upstream_dir: pathlib.Path, patches_dir: pathlib.Path):
    applied_any = False
    if patches_dir.is_dir() and upstream_dir.is_dir():
        for patch_file in sorted(patches_dir.glob("*.patch")):
            rev_check = subprocess.run(
                ["git", "-C", str(upstream_dir), "apply", "--reverse", "--ignore-whitespace", "--check", str(patch_file)],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            if rev_check.returncode == 0:
                continue
            subprocess.check_call(
                ["git", "-C", str(upstream_dir), "apply", "--ignore-whitespace", str(patch_file)]
            )
            applied_any = True
    try:
        yield
    finally:
        if applied_any:
            subprocess.run(["git", "-C", str(upstream_dir), "checkout", "--", "."], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            subprocess.run(["git", "-C", str(upstream_dir), "clean", "-fd"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def sync_lockfile(port_rust: pathlib.Path) -> list[str]:
    manifest = port_rust / "Cargo.toml"
    lockfile = port_rust / "Cargo.lock"
    backup = lockfile.read_bytes() if lockfile.is_file() else None
    notes: list[str] = []

    def run_metadata() -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["cargo", "metadata", "--manifest-path", str(manifest), "--format-version", "1"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )

    res = run_metadata()
    for _ in range(5):
        if res.returncode == 0:
            break
        err = res.stderr
        m_pkg = re.search(r"failed to select a version for `([^`]+)`", err)
        if not m_pkg:
            break
        pkg = m_pkg.group(1)
        # Look for exact compatible versions listed in the conflict message
        m_vers = re.search(
            rf"failed to select a version for `{re.escape(pkg)}`.*?versions that meet the requirements [^\n]+ are:\s*([^\n]+)",
            err,
            flags=re.DOTALL,
        )
        cmd = ["cargo", "update", "--manifest-path", str(manifest), "-p", pkg]
        if m_vers:
            candidates = [v.strip() for v in m_vers.group(1).split(",") if v.strip()]
            if len(candidates) == 1:
                cmd.extend(["--precise", candidates[0]])
                notes.append(f"Cargo.lock pinned {pkg}={candidates[0]}")
            else:
                notes.append(f"Cargo.lock updated {pkg}")
        else:
            notes.append(f"Cargo.lock updated {pkg}")
        upd = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if upd.returncode != 0:
            break
        res = run_metadata()

    if res.returncode != 0:
        if lockfile.is_file():
            lockfile.unlink()
        gen = subprocess.run(
            ["cargo", "generate-lockfile", "--manifest-path", str(manifest)],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        if gen.returncode == 0:
            res = run_metadata()
        if res.returncode != 0:
            if backup is not None:
                lockfile.write_bytes(backup)
            raise RuntimeError(f"Failed to resolve dependencies for {manifest}:\n{res.stderr}")
        notes.append("Cargo.lock regenerated")

    if backup is None or (lockfile.is_file() and lockfile.read_bytes() != backup):
        if not notes:
            notes.append("Cargo.lock updated")
    return notes


def sync_port(repo_root: pathlib.Path, port_name: str, sync_lock: bool, check_only: bool) -> list[str]:
    port_rust = repo_root / "ports" / port_name / "rust"
    port_root_toml = port_rust / "Cargo.toml"
    port_app_toml = port_rust / "app" / "Cargo.toml"
    upstream_dir = repo_root / "upstream" / port_name
    up_root_toml = upstream_dir / "Cargo.toml"

    if not port_root_toml.is_file() or not up_root_toml.is_file():
        return []

    changes: list[str] = []
    up_data = tomllib.loads(up_root_toml.read_text(encoding="utf-8"))
    up_patches = up_data.get("patch", {}).get("crates-io", {})
    repo_revs = collect_upstream_revs(upstream_dir)

    # 1. Sync root Cargo.toml ([patch.crates-io] + any non-patch storytold git deps)
    old_root_text = port_root_toml.read_text(encoding="utf-8")
    new_root_text, patch_notes = sync_patch_crates_io(old_root_text, up_patches if isinstance(up_patches, dict) else {})
    if patch_notes:
        changes.extend(f"{port_name} root Cargo.toml: {n}" for n in patch_notes)
    if new_root_text != old_root_text and not check_only:
        port_root_toml.write_text(new_root_text, encoding="utf-8", newline="\n")

    # 2. Sync app/Cargo.toml storytold/* git revisions
    if port_app_toml.is_file():
        old_app_text = port_app_toml.read_text(encoding="utf-8")
        new_app_text, rev_notes = update_storytold_git_revs(old_app_text, repo_revs)
        if rev_notes:
            changes.extend(f"{port_name} app/Cargo.toml: {n}" for n in rev_notes)
        if new_app_text != old_app_text and not check_only:
            port_app_toml.write_text(new_app_text, encoding="utf-8", newline="\n")

    # 3. Sync Cargo.lock
    if sync_lock and not check_only:
        patches_dir = repo_root / "ports" / port_name / "patches"
        with apply_patches_temp(upstream_dir, patches_dir):
            lock_notes = sync_lockfile(port_rust)
            changes.extend(f"{port_name}: {n}" for n in lock_notes)

    return changes


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apps", default="all", help="Comma-separated port names or 'all'")
    parser.add_argument("--sync-lock", action="store_true", help="Also run cargo metadata / resolve Cargo.lock")
    parser.add_argument("--check", action="store_true", help="Fail with exit code 1 if any Cargo.toml needs syncing")
    args = parser.parse_args()

    repo_root = pathlib.Path(__file__).resolve().parents[3]
    ports_dir = repo_root / "ports"

    if args.apps in ("", "all"):
        apps = sorted(
            p.name
            for p in ports_dir.iterdir()
            if p.is_dir() and (p / "rust" / "Cargo.toml").is_file()
        )
    else:
        apps = [a.strip() for a in args.apps.split(",") if a.strip()]

    all_changes: list[str] = []
    for app in apps:
        all_changes.extend(sync_port(repo_root, app, sync_lock=args.sync_lock, check_only=args.check))

    if all_changes:
        for line in all_changes:
            print(line)
        if args.check:
            return 1
    else:
        print("All selected Rust dependencies are already in sync.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
