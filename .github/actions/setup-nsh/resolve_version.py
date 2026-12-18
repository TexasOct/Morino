#!/usr/bin/env python3
"""Resolve the single locked NSH version declared in Cargo.toml and Cargo.lock."""

from pathlib import Path
import re
import sys
import tomllib

VERSION_PATTERN = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?$")


def workspace_nsh_crates(cargo_toml: Path) -> set[str]:
    data = tomllib.loads(cargo_toml.read_text(encoding="utf-8"))
    deps = data.get("workspace", {}).get("dependencies", {})
    crates = set()
    for alias, spec in deps.items():
        package = spec.get("package", alias) if isinstance(spec, dict) else alias
        if isinstance(package, str) and package.startswith("nsh-"):
            crates.add(package)
    if not crates:
        raise RuntimeError(f"No nsh-* workspace dependencies found in {cargo_toml}")
    return crates


def resolve_nsh_version(root: Path) -> str:
    expected = workspace_nsh_crates(root / "Cargo.toml")
    tracked = set(expected)
    lock_path = root / "Cargo.lock"
    lock_data = tomllib.loads(lock_path.read_text(encoding="utf-8"))

    versions_by_crate: dict[str, set[str]] = {}
    for package in lock_data.get("package", []):
        name = package.get("name")
        version = package.get("version")
        if not isinstance(name, str) or not isinstance(version, str):
            continue
        if name in tracked or name == "nsh-engine":
            versions_by_crate.setdefault(name, set()).add(version)

    missing = sorted(expected - versions_by_crate.keys())
    if missing:
        raise RuntimeError(
            f"Workspace nsh-* crates missing from {lock_path}: {', '.join(missing)}"
        )

    duplicates = {
        name: sorted(versions)
        for name, versions in versions_by_crate.items()
        if len(versions) > 1
    }
    if duplicates:
        summary = ", ".join(f"{name}={versions}" for name, versions in sorted(duplicates.items()))
        raise RuntimeError(f"Multiple versions found in {lock_path}: {summary}")

    distinct_versions = {next(iter(versions)) for versions in versions_by_crate.values()}
    if len(distinct_versions) != 1:
        summary = ", ".join(
            f"{name}={next(iter(versions))}"
            for name, versions in sorted(versions_by_crate.items())
        )
        raise RuntimeError(f"Mismatched nsh-* versions in {lock_path}: {summary}")

    version = next(iter(distinct_versions))
    if not VERSION_PATTERN.fullmatch(version):
        raise RuntimeError(f"Invalid resolved nsh version: {version!r}")
    return version


def main(argv: list[str]) -> int:
    if len(argv) > 2:
        print(f"usage: {argv[0]} [REPO_ROOT]", file=sys.stderr)
        return 2
    root = Path(argv[1]) if len(argv) == 2 else Path.cwd()
    try:
        print(resolve_nsh_version(root))
    except RuntimeError as error:
        print(str(error), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
