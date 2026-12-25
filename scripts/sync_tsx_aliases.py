#!/usr/bin/env python3
"""Sync the TSX app's `nsh.json` `resolve.alias` from the root tsconfig paths.

The repo-root `tsconfig.base.json` is the single place where TSX path mappings
are defined. NSH's bundler reads only `nsh.json` `resolve.alias`, so the app's
alias map is generated from that root definition:

    python3 scripts/sync_tsx_aliases.py          # rewrite nsh.json
    python3 scripts/sync_tsx_aliases.py --check  # fail when out of sync

Keys not starting with `@` (`nsh`, `nsh/*`, `*`) are NSH's own module paths and
stay only in tsconfig.
"""

from __future__ import annotations

import argparse
import collections
import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BASE = ROOT / "tsconfig.base.json"
APP_DIR = ROOT / "apps/morino-client"
NSH = APP_DIR / "nsh.json"


def relative_to_app(target: str) -> str:
    path = os.path.relpath(os.path.normpath(ROOT / target), APP_DIR)
    path = path.replace(os.sep, "/")
    if not path.startswith("."):
        path = f"./{path}"
    return path


def desired_text() -> str:
    base = json.loads(BASE.read_text(), object_pairs_hook=collections.OrderedDict)
    paths = base["compilerOptions"]["paths"]
    aliases = collections.OrderedDict()
    for key, value in paths.items():
        if not key.startswith("@"):
            continue
        aliases[key] = relative_to_app(value[0])

    app = json.loads(NSH.read_text(), object_pairs_hook=collections.OrderedDict)
    resolve = app.setdefault("resolve", collections.OrderedDict())
    resolve["alias"] = aliases
    return json.dumps(app, ensure_ascii=False, indent=2) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="only verify the generated file")
    args = parser.parse_args()

    expected = desired_text()
    actual = NSH.read_text()
    if args.check:
        if actual != expected:
            print(
                f"{NSH.relative_to(ROOT)} is out of sync with {BASE.relative_to(ROOT)}; "
                "run `python3 scripts/sync_tsx_aliases.py`",
                file=sys.stderr,
            )
            return 1
        print(f"{NSH.relative_to(ROOT)} matches {BASE.relative_to(ROOT)}")
        return 0

    if actual != expected:
        NSH.write_text(expected)
        print(f"updated {NSH.relative_to(ROOT)} from {BASE.relative_to(ROOT)}")
    else:
        print(f"{NSH.relative_to(ROOT)} is already in sync")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
