#!/usr/bin/env python3
"""Run the blinded window-kind extraction probes for one candidate worktree."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import time
from pathlib import Path


PROBES = (
    ("generic_registry", "ui/window/src/window/kinds.rs", True),
    ("old_registry_removed", "ui/window/src/kinds.rs", False),
    ("client_kind_module", "apps/octarium-client/src/nsh/window/tabs/kind.rs", True),
    ("client_kind_directory", "apps/octarium-client/src/nsh/window/tabs/kind", True),
)
COMMANDS = (
    ("client_check", ["cargo", "ck", "-p", "octarium-client"]),
    (
        "client_architecture",
        ["cargo", "test", "-p", "octarium-client", "--test", "architecture", "--locked", "--offline"],
    ),
    (
        "window_unit",
        ["cargo", "test", "-p", "octarium-ui-window", "--lib", "--locked", "--offline"],
    ),
)


def run(command: list[str], root: Path, timeout: int) -> dict:
    started = time.monotonic()
    try:
        result = subprocess.run(
            command,
            cwd=root,
            env={**os.environ, "CARGO_TARGET_DIR": "/tmp/octarium-agent-ablation/target"},
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
        return {
            "command": command,
            "exit_code": result.returncode,
            "duration_seconds": round(time.monotonic() - started, 2),
            "tail": (result.stdout + result.stderr)[-4000:],
        }
    except subprocess.TimeoutExpired as error:
        return {
            "command": command,
            "exit_code": None,
            "duration_seconds": round(time.monotonic() - started, 2),
            "tail": f"timeout after {timeout}s: {error}",
        }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("--timeout", type=int, default=600)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    root = args.root.resolve()
    result = {
        "root": str(root),
        "file_probes": [
            {"name": name, "path": path, "expected": expected, "actual": (root / path).exists()}
            for name, path, expected in PROBES
        ],
        "commands": [],
    }
    for name, command in COMMANDS:
        item = run(command, root, args.timeout)
        item["name"] = name
        result["commands"].append(item)
    result["pass"] = all(
        probe["actual"] == probe["expected"] for probe in result["file_probes"]
    ) and all(item["exit_code"] == 0 for item in result["commands"])
    encoded = json.dumps(result, ensure_ascii=False, indent=2) + "\n"
    if args.output:
        args.output.write_text(encoded, encoding="utf-8")
    else:
        print(encoded, end="")
    return 0 if result["pass"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
