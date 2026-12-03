#!/usr/bin/env python3
"""Check that each macOS host resolves only its own NSH backend."""

import subprocess
from pathlib import Path


ROOT = Path(__file__).resolve().parent.parent


def check(host, backend, excluded, edges, packages):
    command = [
        "cargo", "tree", "--locked", "--offline",
        "--target", "aarch64-apple-darwin", "--edges", edges,
        "--no-default-features", "--features", f"octarium-client/{host}",
        "--prefix", "none", "--format", "{p}",
    ]
    for package in packages:
        command.extend(["-p", package])
    tree = subprocess.check_output(command, cwd=ROOT, text=True)
    names = {line.split()[0] for line in tree.splitlines() if line}
    unexpected = sorted(name for name in names if name.startswith(excluded))
    if backend not in names or unexpected:
        raise SystemExit(f"{host} ({edges}): expected {backend}, unexpected {unexpected}")
    print(f"{host} ({edges}): {backend}")


if __name__ == "__main__":
    for host, backend, excluded in (
        ("appkit", "nsh-platform-macos", ("nsh-platform-gpui", "gpui-fast")),
        ("gpui", "nsh-platform-gpui", ("nsh-platform-macos",)),
    ):
        check(host, backend, excluded, "normal,build", (
            "octarium-client", "octarium-daemon", "octarium-supervisor",
        ))
        check(host, backend, excluded, "normal,build,dev", ("octarium-client",))
