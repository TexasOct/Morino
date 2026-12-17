#!/usr/bin/env python3
"""Compile third-party dist dependencies in CI without compiling workspace code.

Temporarily replaces workspace crate entrypoints with empty stubs while keeping
all Cargo.toml manifests and Cargo.lock intact so Cargo resolves identical
dependency graphs, feature unification, profiles, and build scripts.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LIB_KINDS = frozenset({"lib", "rlib", "dylib", "cdylib", "staticlib"})
MAIN_KINDS = frozenset({"bin", "custom-build"})

PROFILES: dict[str, tuple[tuple[str, ...], ...]] = {
    "dist-macos-arm64-appkit": (
        (
            "cargo",
            "build",
            "--profile",
            "dist",
            "--locked",
            "--no-default-features",
            "--features",
            "octarium-client/appkit",
            "-p",
            "octarium-client",
            "-p",
            "octarium-daemon",
            "-p",
            "octarium-supervisor",
            "--bin",
            "octarium",
            "--bin",
            "octarium-daemon",
            "--bin",
            "octarium-supervisor",
        ),
        (
            "cargo",
            "build",
            "--profile",
            "dist",
            "--locked",
            "--no-default-features",
            "--features",
            "octarium-client/appkit",
            "-p",
            "octarium-client",
            "--bin",
            "octarium",
        ),
        (
            "cargo",
            "build",
            "--profile",
            "dist",
            "--locked",
            "-p",
            "octarium-daemon",
            "--bin",
            "octarium-daemon",
        ),
    ),
    "dist-linux-x64": (
        (
            "cargo",
            "build",
            "--profile",
            "dist",
            "--locked",
            "-p",
            "octarium-client",
            "-p",
            "octarium-daemon",
            "-p",
            "octarium-supervisor",
            "--bin",
            "octarium",
            "--bin",
            "octarium-daemon",
            "--bin",
            "octarium-supervisor",
        ),
        (
            "cargo",
            "build",
            "--profile",
            "dist",
            "--locked",
            "-p",
            "octarium-daemon",
            "--bin",
            "octarium-daemon",
        ),
    ),
    "dist-linux-arm64-daemon": (
        (
            "cargo",
            "build",
            "--profile",
            "dist",
            "--locked",
            "-p",
            "octarium-daemon",
            "--bin",
            "octarium-daemon",
        ),
    ),
}


def collect_stub_targets(metadata: dict) -> dict[Path, str]:
    """Return {src_path: stub_source} for all workspace lib/bin/build.rs targets."""
    members = set(metadata.get("workspace_members", ()))
    stubs: dict[Path, str] = {}
    for package in metadata.get("packages", ()):
        if package.get("id") not in members:
            continue
        for target in package.get("targets", ()):
            kinds = set(target.get("kind", ()))
            if "proc-macro" in kinds:
                raise RuntimeError(
                    f"Workspace proc-macro crate is not supported by stub warmup: "
                    f"{package.get('name')} ({target.get('src_path')})"
                )
            src_path = Path(target["src_path"]).resolve()
            if kinds & LIB_KINDS:
                stubs[src_path] = ""
            elif kinds & MAIN_KINDS:
                stubs.setdefault(src_path, "fn main() {}\n")
    return stubs


def load_metadata(root: Path) -> dict:
    raw = subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"],
        cwd=root,
        text=True,
    )
    return json.loads(raw)


def ensure_clean_worktree(root: Path) -> None:
    status = subprocess.check_output(
        ["git", "status", "--porcelain"],
        cwd=root,
        text=True,
    ).strip()
    if status:
        raise RuntimeError(
            "Refusing to stub workspace files in a dirty worktree (pass --allow-dirty to override)"
        )


def run_with_stubs(
    root: Path,
    stubs: dict[Path, str],
    commands: tuple[tuple[str, ...], ...],
    *,
    env: dict[str, str] | None = None,
) -> None:
    backups: list[tuple[Path, bytes, int, int]] = []
    try:
        for path, stub_content in sorted(stubs.items()):
            stat_result = path.stat()
            backups.append(
                (path, path.read_bytes(), stat_result.st_atime_ns, stat_result.st_mtime_ns)
            )
            path.write_text(stub_content, encoding="utf-8")
        for command in commands:
            print("+", " ".join(command), flush=True)
            subprocess.run(command, cwd=root, env=env, check=True)
    finally:
        for path, original, atime_ns, mtime_ns in reversed(backups):
            path.write_bytes(original)
            os.utime(path, ns=(atime_ns, mtime_ns))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--scope",
        required=True,
        choices=sorted(PROFILES),
        help="Cache scope whose Cargo build commands should be warmed",
    )
    parser.add_argument(
        "--allow-dirty",
        action="store_true",
        help="Permit running against a dirty git worktree (intended for local verification)",
    )
    args = parser.parse_args(argv)
    if not args.allow_dirty:
        ensure_clean_worktree(ROOT)
    metadata = load_metadata(ROOT)
    stubs = collect_stub_targets(metadata)
    run_with_stubs(ROOT, stubs, PROFILES[args.scope])
    return 0


if __name__ == "__main__":
    sys.exit(main())
