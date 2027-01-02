#!/usr/bin/env python3
"""Resolve cache keys/paths and prune retained Cargo + NSH caches for CI.

NSH generates separate Cargo workspaces under `apps/morino-client/.nsh/rust`
and `apps/morino-client/.nsh/rust-describe` whose runner crates (for example
`nsh-js`, `nsh-platform-android`, `nsh-ios-host`, and `quickjs-jit-sys`) are
absent from the repository root `Cargo.lock`. Pruning against the union of
the root and generated workspaces keeps registry, workspace and NSH runner
artifacts together. Generated sources remain under NSH control.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import os
import platform
import re
import shutil
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable

try:
    import tomllib  # type: ignore[import-not-found]
except ModuleNotFoundError:  # pragma: no cover - Python < 3.11 fallback
    tomllib = None

DEFAULT_REPO_ROOT = Path(__file__).resolve().parents[3]
RESOLVE_NSH_VERSION_PATH = (
    Path(__file__).resolve().parents[1] / "setup-nsh" / "resolve_version.py"
)
NSH_WORKSPACES = (
    Path("apps/morino-client/.nsh/rust"),
    Path("apps/morino-client/.nsh/rust-describe"),
)
TARGET_STRIP_ROOT_DIRS = frozenset({"distribution", "prebuilt", "standalone"})
TARGET_KEEP_PROFILE_DIRS = frozenset({"build", ".fingerprint", "deps", "incremental"})
NSH_TOOL_CACHE_TRANSIENT_DIRS = frozenset({"dev-sessions", "updates"})
CACHE_PATHS_DELIMITER = "EOF_NSH_CACHE_PATHS"


@dataclass(frozen=True)
class KeptPackage:
    name: str
    version: str
    target_names: frozenset[str]
    manifest_path: str
    keep_src: bool


def _load_resolve_nsh_version():
    spec = importlib.util.spec_from_file_location(
        "morino_resolve_nsh_version", RESOLVE_NSH_VERSION_PATH
    )
    if spec is None or spec.loader is None:
        raise RuntimeError(f"Failed to load {RESOLVE_NSH_VERSION_PATH}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module.resolve_nsh_version


def _run_stdout(cmd: list[str], *, cwd: Path | None = None) -> str:
    return subprocess.check_output(cmd, cwd=cwd, text=True)


def _sha256_short(chunks: Iterable[bytes]) -> str:
    hasher = hashlib.sha256()
    for chunk in chunks:
        hasher.update(chunk)
    return hasher.hexdigest()[:8]


def _default_cargo_home(home: Path) -> Path:
    return Path(os.environ.get("CARGO_HOME") or (home / ".cargo"))


def _nsh_tool_cache_dir(home: Path, os_name: str, env: dict[str, str] | None = None) -> Path:
    source_env = os.environ if env is None else env
    if os_name == "Darwin":
        return home / "Library" / "Caches" / "nsh"
    xdg = source_env.get("XDG_CACHE_HOME")
    base = Path(xdg) if xdg else (home / ".cache")
    return base / "nsh"


def _font_cache_dir(home: Path, env: dict[str, str] | None = None) -> Path:
    source_env = os.environ if env is None else env
    xdg = source_env.get("XDG_CACHE_HOME")
    base = Path(xdg) if xdg else (home / ".cache")
    return base / "morino" / "fonts"


def _compute_cache_paths(
    repo_root: Path,
    cargo_home: Path,
    home: Path,
    os_name: str,
    env: dict[str, str] | None = None,
) -> list[str]:
    paths = [
        cargo_home / "registry",
        cargo_home / "git",
        repo_root / "target",
        # Preserve the legacy actions/cache path version. r2.sh expands each
        # generated workspace at save time, after NSH has populated it.
        *(repo_root / ws / "Cargo.lock" for ws in NSH_WORKSPACES),
        home / ".nsh",
        _nsh_tool_cache_dir(home, os_name, env),
        _font_cache_dir(home, env),
    ]
    return [str(p) for p in paths]


def _collect_dep_files(repo_root: Path, metadata: dict) -> list[Path]:
    files: set[Path] = set()
    for rel in (
        "Cargo.lock",
        "Cargo.toml",
        "rust-toolchain.toml",
        ".cargo/config.toml",
        "apps/morino-client/nsh.json",
        "ui/kit/fonts.json",
        ".github/actions/rust-dist-cache/nsh_cache.py",
        ".github/actions/rust-dist-cache/r2.sh",
        ".github/workflows/cache-warmup.yml",
        "packaging/warm_nsh.py",
        "packaging/release_plugins.py",
        "packaging/android_package.py",
        "packaging/ios_package.py",
        "packaging/distribute.py",
    ):
        candidate = repo_root / rel
        if candidate.is_file():
            files.add(candidate.resolve())

    member_ids = set(metadata.get("workspace_members", ()))
    for pkg in metadata.get("packages", ()):
        if pkg.get("id") in member_ids:
            manifest = Path(pkg["manifest_path"]).resolve()
            if manifest.is_file():
                files.add(manifest)

    return sorted(files, key=lambda p: p.relative_to(repo_root.resolve()).as_posix())


SOURCE_TIMES = ".morino-rust-inputs.json"


def rust_inputs(root: Path) -> dict[str, tuple[str, int]]:
    """Only trust paths from this checkout, never paths supplied by an archive."""
    patterns = (
        "*.rs", "Cargo.toml", "*/Cargo.toml", "*.ftl", "*.mjs",
        "assets/icons", "assets/syntax", "ui/kit/fonts.json",
    )
    files = subprocess.check_output(["git", "ls-files", "-z", "--", *patterns], cwd=root)
    inputs = {}
    for name in os.fsdecode(files).split("\0"):
        path = root / name
        if name and path.is_file() and not path.is_symlink():
            inputs[name] = (hashlib.sha256(path.read_bytes()).hexdigest(), path.stat().st_mtime_ns)
    # ui/kit and ui/syntax also watch directory mtimes via rerun-if-changed.
    # A rename, deletion or edit must invalidate the corresponding directory.
    for folder in ("assets/icons/catppuccin/icons", "assets/syntax"):
        base = root / folder
        if not base.is_dir():
            continue
        for directory, children, filenames in os.walk(base, topdown=False):
            path = Path(directory)
            names = sorted(children + filenames)
            entries = [inputs.get((path / n).relative_to(root).as_posix()) for n in names]
            if all(entries):
                contents = [(n, item[0]) for n, item in zip(names, entries)]
                digest = hashlib.sha256(json.dumps(contents).encode()).hexdigest()
                inputs[path.relative_to(root).as_posix()] = (digest, path.stat().st_mtime_ns)
    return inputs


def prepare_sources(root: Path) -> int:
    """Avoid touching changed files. Cargo compares source mtimes to dep-info."""
    manifest = root / "target" / SOURCE_TIMES
    previous = json.loads(manifest.read_text()) if manifest.is_file() else {}
    inputs = rust_inputs(root)
    count = 0
    for name, (digest, mtime) in inputs.items():
        old = previous.get(name)
        if old and old[0] == digest and 0 < old[1] < mtime:
            path = root / name
            os.utime(path, ns=(path.stat().st_atime_ns, old[1]))
            inputs[name] = (digest, old[1])
            count += 1
    manifest.parent.mkdir(parents=True, exist_ok=True)
    manifest.write_text(json.dumps(inputs))
    return count


def resolve_cache_config(
    *,
    scope: str,
    prefix: str,
    repo_root: Path,
    cargo_home: Path | None = None,
    home: Path | None = None,
    os_name: str | None = None,
    arch: str | None = None,
    env: dict[str, str] | None = None,
) -> dict[str, object]:
    repo_root = repo_root.resolve()
    source_env = os.environ if env is None else env
    resolved_home = (home or Path.home()).resolve()
    resolved_cargo_home = (cargo_home or _default_cargo_home(resolved_home)).resolve()
    resolved_os = os_name or platform.system()
    resolved_arch = arch or platform.machine()

    resolve_nsh_version = _load_resolve_nsh_version()
    nsh_version = resolve_nsh_version(repo_root)
    rustc_vv = _run_stdout(["rustc", "-Vv"]).strip()
    cargo_v = _run_stdout(["cargo", "-V"]).strip()
    deployment_target = source_env.get("MACOSX_DEPLOYMENT_TARGET", "")

    env_hash = _sha256_short(
        [
            (
                f"rustc={rustc_vv}\n"
                f"cargo={cargo_v}\n"
                f"nsh={nsh_version}\n"
                f"MACOSX_DEPLOYMENT_TARGET={deployment_target}\n"
                "runner-lto=thin;runner-cgu=4\n"
            ).encode("utf-8")
        ]
    )

    metadata = json.loads(
        _run_stdout(
            [
                "cargo",
                "metadata",
                "--no-deps",
                "--format-version",
                "1",
                "--locked",
                "--offline",
            ],
            cwd=repo_root,
        )
    )
    dep_chunks: list[bytes] = []
    for path in _collect_dep_files(repo_root, metadata):
        rel = path.relative_to(repo_root).as_posix()
        dep_chunks.append(rel.encode("utf-8"))
        dep_chunks.append(b"\0")
        dep_chunks.append(path.read_bytes())
        dep_chunks.append(b"\0")
    # New Rust sources refresh the rolling snapshot without losing fallback.
    for name, (digest, _) in sorted(rust_inputs(repo_root).items()):
        dep_chunks.extend((os.fsencode(name), b"\0", digest.encode()))
    deps_hash = _sha256_short(dep_chunks)

    restore_key = f"{prefix}-nsh2-{scope}-{resolved_os}-{resolved_arch}-{env_hash}-"
    cache_key = f"{restore_key}{deps_hash}"
    cache_paths = _compute_cache_paths(
        repo_root, resolved_cargo_home, resolved_home, resolved_os, source_env
    )
    return {
        "cache_key": cache_key,
        "restore_key": restore_key,
        "cache_paths": cache_paths,
        "nsh_version": nsh_version,
    }


_TOML_STRING_RE = re.compile(r'"((?:[^"\\]|\\.)*)"|\'([^\']*)\'')


def _strip_toml_comment(line: str) -> str:
    in_double = False
    in_single = False
    escaped = False
    for idx, ch in enumerate(line):
        if escaped:
            escaped = False
            continue
        if in_double:
            if ch == "\\":
                escaped = True
            elif ch == '"':
                in_double = False
        elif in_single:
            if ch == "'":
                in_single = False
        else:
            if ch == '"':
                in_double = True
            elif ch == "'":
                in_single = True
            elif ch == "#":
                return line[:idx]
    return line


def _parse_toml_string(raw: str) -> str | None:
    match = _TOML_STRING_RE.fullmatch(raw.strip())
    if not match:
        return None
    double_val, single_val = match.groups()
    if single_val is not None:
        return single_val
    return bytes(double_val, "utf-8").decode("unicode_escape")


def _parse_lockfile_packages_fallback(text: str) -> list[dict[str, str | None]]:
    packages: list[dict[str, str | None]] = []
    current: dict[str, str | None] | None = None
    in_package = False

    def flush() -> None:
        nonlocal current
        if current is not None and current.get("name") and current.get("version"):
            packages.append(current)
        current = None

    for raw_line in text.splitlines():
        line = _strip_toml_comment(raw_line).strip()
        if not line:
            continue
        if line == "[[package]]":
            flush()
            current = {"name": None, "version": None, "source": None}
            in_package = True
            continue
        if line.startswith("[") and line.endswith("]"):
            flush()
            in_package = False
            continue
        if not in_package or current is None or "=" not in line:
            continue
        key, value = line.split("=", 1)
        key = key.strip()
        if key in ("name", "version", "source"):
            parsed = _parse_toml_string(value)
            if parsed is not None:
                current[key] = parsed
    flush()
    return packages


def _parse_lockfile_packages(lock_path: Path) -> list[dict[str, str | None]]:
    if tomllib is not None:
        with lock_path.open("rb") as fh:
            data = tomllib.load(fh)
        result: list[dict[str, str | None]] = []
        for entry in data.get("package", ()):
            if not isinstance(entry, dict):
                continue
            name = entry.get("name")
            version = entry.get("version")
            if not name or not version:
                continue
            source = entry.get("source")
            result.append(
                {
                    "name": str(name),
                    "version": str(version),
                    "source": str(source) if source is not None else None,
                }
            )
        return result
    return _parse_lockfile_packages_fallback(lock_path.read_text(encoding="utf-8"))


def _parse_manifest_fallback(text: str) -> dict[str, object]:
    data: dict[str, object] = {"package": {}, "lib": {}, "bin": []}
    section: str | None = None
    current_bin: dict[str, object] | None = None

    for raw_line in text.splitlines():
        line = _strip_toml_comment(raw_line).strip()
        if not line:
            continue
        if line == "[[bin]]":
            section = "bin"
            current_bin = {}
            data["bin"].append(current_bin)  # type: ignore[union-attr]
            continue
        if line.startswith("[[") and line.endswith("]]"):
            section = None
            current_bin = None
            continue
        if line.startswith("[") and line.endswith("]"):
            header = line[1:-1].strip()
            section = header if header in ("package", "lib") else None
            current_bin = None
            continue
        if section is None or "=" not in line:
            continue
        key, value = line.split("=", 1)
        key = key.strip()
        val_stripped = value.strip()
        if section == "package" and key in ("name", "version", "build"):
            pkg = data["package"]
            if key == "build" and val_stripped in ("true", "false"):
                pkg[key] = val_stripped == "true"  # type: ignore[index]
            else:
                parsed = _parse_toml_string(val_stripped)
                if parsed is not None:
                    pkg[key] = parsed  # type: ignore[index]
        elif section == "lib" and key == "name":
            parsed = _parse_toml_string(val_stripped)
            if parsed is not None:
                data["lib"][key] = parsed  # type: ignore[index]
        elif section == "bin" and key == "name" and current_bin is not None:
            parsed = _parse_toml_string(val_stripped)
            if parsed is not None:
                current_bin[key] = parsed
    return data


def _load_manifest_data(manifest_path: Path) -> dict[str, object]:
    if tomllib is not None:
        with manifest_path.open("rb") as fh:
            data = tomllib.load(fh)
        return data if isinstance(data, dict) else {}
    return _parse_manifest_fallback(manifest_path.read_text(encoding="utf-8"))


def _inspect_manifest_data(
    data: dict[str, object], manifest_path: Path, pkg_name: str
) -> tuple[frozenset[str], bool]:
    target_names: set[str] = {pkg_name}
    lib = data.get("lib")
    if isinstance(lib, dict):
        lib_name = lib.get("name")
        if isinstance(lib_name, str) and lib_name:
            target_names.add(lib_name)
    bins = data.get("bin")
    if isinstance(bins, list):
        for entry in bins:
            if isinstance(entry, dict):
                bin_name = entry.get("name")
                if isinstance(bin_name, str) and bin_name:
                    target_names.add(bin_name)
    pkg = data.get("package")
    build = pkg.get("build") if isinstance(pkg, dict) else None
    if build is False:
        has_build_script = False
    elif isinstance(build, str):
        has_build_script = bool(build.strip())
    elif build is True or build is None:
        has_build_script = (manifest_path.parent / "build.rs").is_file()
    else:
        has_build_script = False
    return frozenset(target_names), has_build_script


def _inspect_package_manifest(manifest_path: Path, pkg_name: str) -> tuple[frozenset[str], bool]:
    try:
        data = _load_manifest_data(manifest_path)
    except (OSError, ValueError):
        return frozenset({pkg_name}), (manifest_path.parent / "build.rs").is_file()
    return _inspect_manifest_data(data, manifest_path, pkg_name)


def _index_registry_sources(cargo_home: Path) -> dict[str, Path]:
    index: dict[str, Path] = {}
    src_root = cargo_home / "registry" / "src"
    if not src_root.is_dir():
        return index
    for registry_dir in sorted(src_root.iterdir()):
        if not registry_dir.is_dir() or registry_dir.is_symlink():
            continue
        for pkg_dir in sorted(registry_dir.iterdir()):
            if not pkg_dir.is_dir() or pkg_dir.is_symlink():
                continue
            manifest = pkg_dir / "Cargo.toml"
            if manifest.is_file():
                index.setdefault(pkg_dir.name, manifest.resolve())
    return index


def _iter_git_manifests(rev_dir: Path) -> Iterable[Path]:
    skip_dirs = frozenset({".git", "target", "tests", "examples", "benches", "fixtures"})
    root_manifest = rev_dir / "Cargo.toml"
    if root_manifest.is_file():
        yield root_manifest
    for dirpath, dirnames, filenames in os.walk(rev_dir):
        rel = Path(dirpath).relative_to(rev_dir)
        depth = len(rel.parts)
        dirnames[:] = sorted(
            d for d in dirnames if d not in skip_dirs and not (Path(dirpath) / d).is_symlink()
        )
        if depth >= 3:
            dirnames[:] = []
        if depth == 0:
            continue
        if "Cargo.toml" in filenames:
            yield Path(dirpath) / "Cargo.toml"


def _index_git_sources(cargo_home: Path) -> dict[str, list[tuple[str, str | None, Path]]]:
    index: dict[str, list[tuple[str, str | None, Path]]] = {}
    checkouts_root = cargo_home / "git" / "checkouts"
    if not checkouts_root.is_dir():
        return index
    for repo_dir in sorted(checkouts_root.iterdir()):
        if not repo_dir.is_dir() or repo_dir.is_symlink():
            continue
        for rev_dir in sorted(repo_dir.iterdir()):
            if not rev_dir.is_dir() or rev_dir.is_symlink():
                continue
            for manifest in _iter_git_manifests(rev_dir):
                try:
                    data = _load_manifest_data(manifest)
                except (OSError, ValueError):
                    continue
                pkg = data.get("package")
                if not isinstance(pkg, dict):
                    continue
                pkg_name = pkg.get("name")
                if not isinstance(pkg_name, str) or not pkg_name:
                    continue
                pkg_version = pkg.get("version")
                version_str = str(pkg_version) if isinstance(pkg_version, str) else None
                index.setdefault(pkg_name, []).append(
                    (rev_dir.name, version_str, manifest.resolve())
                )
    return index


def _find_git_manifest(
    git_index: dict[str, list[tuple[str, str | None, Path]]],
    name: str,
    version: str,
    source: str,
) -> Path | None:
    candidates = git_index.get(name)
    if not candidates:
        return None
    rev = source.rsplit("#", 1)[1] if "#" in source else ""
    matching_rev = [entry for entry in candidates if not rev or rev.startswith(entry[0])]
    pool = matching_rev or candidates
    for _, ver, path in pool:
        if ver == version:
            return path
    return pool[0][2] if matching_rev else None


def collect_kept_packages(repo_root: Path, cargo_home: Path | None = None) -> list[KeptPackage]:
    repo_root = repo_root.resolve()
    resolved_cargo_home = (cargo_home or _default_cargo_home(Path.home())).resolve()
    root_meta = json.loads(
        _run_stdout(
            [
                "cargo",
                "metadata",
                "--no-deps",
                "--format-version",
                "1",
                "--locked",
                "--offline",
            ],
            cwd=repo_root,
        )
    )
    root_members = set(root_meta.get("workspace_members", ()))
    local_targets = {
        pkg["name"]: frozenset(target["name"] for target in pkg["targets"])
        for pkg in root_meta["packages"] if pkg["id"] in root_members
    }

    registry_index = _index_registry_sources(resolved_cargo_home)
    git_index = _index_git_sources(resolved_cargo_home)
    kept_by_key: dict[tuple[str, str], KeptPackage] = {}

    lockfiles = [repo_root / "Cargo.lock"]
    lockfiles.extend(repo_root / rel / "Cargo.lock" for rel in NSH_WORKSPACES)

    for lockfile in lockfiles:
        if not lockfile.is_file():
            continue
        for entry in _parse_lockfile_packages(lockfile):
            name = entry["name"]
            version = entry["version"]
            source = entry["source"]
            if not name or not version:
                continue
            if not source or source.startswith("path+"):
                kept_by_key[(name, version)] = KeptPackage(
                    name, version, local_targets.get(name, frozenset()), "", False
                )
                continue

            manifest: Path | None = None
            if source.startswith("registry+"):
                manifest = registry_index.get(f"{name}-{version}")
            elif source.startswith("git+"):
                manifest = _find_git_manifest(git_index, name, version, source)

            if manifest is not None:
                target_names, has_build_script = _inspect_package_manifest(manifest, name)
                item = KeptPackage(
                    name=name,
                    version=version,
                    target_names=target_names,
                    manifest_path=str(manifest),
                    keep_src=name.startswith("nsh-") or name.endswith("-sys") or has_build_script,
                )
            else:
                item = KeptPackage(
                    name=name,
                    version=version,
                    target_names=frozenset({name}),
                    manifest_path="",
                    keep_src=name.endswith("-sys"),
                )

            key = (item.name, item.version)
            prev = kept_by_key.get(key)
            if prev is None:
                kept_by_key[key] = item
            else:
                kept_by_key[key] = KeptPackage(
                    name=item.name,
                    version=item.version,
                    target_names=prev.target_names | item.target_names,
                    manifest_path=prev.manifest_path or item.manifest_path,
                    keep_src=prev.keep_src or item.keep_src,
                )

    return sorted(kept_by_key.values(), key=lambda p: (p.name, p.version, p.manifest_path))


def _remove_entry(path: Path) -> None:
    if path.is_symlink() or path.is_file():
        path.unlink(missing_ok=True)
    elif path.is_dir():
        shutil.rmtree(path)


def _matches_keep(entry_name: str, keep: set[str]) -> bool:
    if entry_name in keep or entry_name.partition(".")[0] in keep:
        return True
    if "-" in entry_name:
        stem = entry_name.rsplit("-", 1)[0]
        if stem in keep:
            return True
    return False


def _rm_except(directory: Path, keep: set[str], *, use_keep_match: bool = False) -> None:
    if directory.is_symlink() or not directory.is_dir():
        return
    for entry in list(directory.iterdir()):
        matched = _matches_keep(entry.name, keep) if use_keep_match else (entry.name in keep)
        if not matched:
            _remove_entry(entry)


def _clean_profile_dir(profile_dir: Path, keep_pkg: set[str], keep_deps: set[str]) -> None:
    if profile_dir.name == "tests":
        for sub in ("target", "trybuild"):
            sub_dir = profile_dir / sub
            if sub_dir.is_dir():
                _clean_target_tree(sub_dir, keep_pkg, keep_deps, is_root=False)
        _rm_except(profile_dir, {"target", "trybuild"})
        return

    # Preserve Cargo's top-level hard links as well as the hashed files in deps.
    outputs = {"libnsh.so", "libnsh.a"}
    for name in keep_pkg:
        if name.startswith("nsh-app-") or name in {"morino-daemon", "morino-supervisor"}:
            outputs.update((name, name + ".d"))
            if name.startswith("nsh-app-"):
                lib = "lib" + name.replace("-", "_")
                outputs.update((lib + ".so", lib + ".a", lib + ".dylib", lib + ".d"))
    _rm_except(profile_dir, outputs.union(TARGET_KEEP_PROFILE_DIRS))
    _rm_except(profile_dir / "build", keep_pkg, use_keep_match=True)
    _rm_except(profile_dir / ".fingerprint", keep_pkg, use_keep_match=True)
    _rm_except(profile_dir / "deps", keep_deps, use_keep_match=True)


def _is_profile_dir(directory: Path) -> bool:
    return directory.name in {"debug", "release", "describe", "runner", "dist", "tests"} or any(
        (directory / marker).is_dir() for marker in TARGET_KEEP_PROFILE_DIRS
    )


def _clean_target_tree(
    target_dir: Path, keep_pkg: set[str], keep_deps: set[str], *, is_root: bool
) -> None:
    if not target_dir.is_dir():
        return
    for entry in list(target_dir.iterdir()):
        if entry.is_dir() and not entry.is_symlink():
            if is_root and entry.name in TARGET_STRIP_ROOT_DIRS:
                _remove_entry(entry)
                continue
            if _is_profile_dir(entry):
                _clean_profile_dir(entry, keep_pkg, keep_deps)
            else:
                _clean_target_tree(entry, keep_pkg, keep_deps, is_root=False)
        elif entry.name not in {"CACHEDIR.TAG", SOURCE_TIMES}:
            _remove_entry(entry)


def _clean_registry_index_cache(cache_dir: Path, keep_names: set[str]) -> bool:
    is_empty = True
    for entry in list(cache_dir.iterdir()):
        if entry.is_dir() and not entry.is_symlink():
            if _clean_registry_index_cache(entry, keep_names):
                _remove_entry(entry)
            else:
                is_empty = False
        elif entry.name in keep_names:
            is_empty = False
        else:
            _remove_entry(entry)
    return is_empty


def _clean_registry(cargo_home: Path, packages: list[KeptPackage]) -> None:
    credentials = cargo_home / "credentials.toml"
    if credentials.exists() or credentials.is_symlink():
        _remove_entry(credentials)

    keep_names = {pkg.name for pkg in packages}
    index_root = cargo_home / "registry" / "index"
    if index_root.is_dir():
        for entry in list(index_root.iterdir()):
            if not entry.is_dir() or entry.is_symlink():
                continue
            cache_dir = entry / ".cache"
            if (entry / ".git").exists():
                if cache_dir.exists():
                    _remove_entry(cache_dir)
            elif cache_dir.is_dir():
                if _clean_registry_index_cache(cache_dir, keep_names):
                    _remove_entry(cache_dir)

    keep_src = {f"{pkg.name}-{pkg.version}" for pkg in packages if pkg.keep_src}
    src_root = cargo_home / "registry" / "src"
    if src_root.is_dir():
        for entry in list(src_root.iterdir()):
            if entry.is_dir() and not entry.is_symlink():
                _rm_except(entry, keep_src)

    keep_crates = {f"{pkg.name}-{pkg.version}.crate" for pkg in packages}
    cache_root = cargo_home / "registry" / "cache"
    if cache_root.is_dir():
        for entry in list(cache_root.iterdir()):
            if entry.is_dir() and not entry.is_symlink():
                _rm_except(entry, keep_crates)


def _clean_git(cargo_home: Path, packages: list[KeptPackage]) -> None:
    checkouts_root = (cargo_home / "git" / "checkouts").resolve()
    db_root = cargo_home / "git" / "db"
    kept_repos: dict[str, set[str]] = {}
    prefix = f"{checkouts_root}{os.sep}"
    for pkg in packages:
        if not pkg.manifest_path:
            continue
        manifest = Path(pkg.manifest_path)
        manifest_str = str(manifest.resolve()) if manifest.exists() else pkg.manifest_path
        if not manifest_str.startswith(prefix):
            continue
        parts = manifest_str[len(prefix) :].split(os.sep)
        if len(parts) >= 2:
            kept_repos.setdefault(parts[0], set()).add(parts[1])

    if db_root.is_dir():
        _rm_except(db_root, set(kept_repos))

    if checkouts_root.is_dir():
        for repo_dir in list(checkouts_root.iterdir()):
            refs = kept_repos.get(repo_dir.name)
            if not refs:
                _remove_entry(repo_dir)
                continue
            if repo_dir.is_dir() and not repo_dir.is_symlink():
                _rm_except(repo_dir, refs)


def _clean_nsh_tool_cache(home: Path, os_name: str, env: dict[str, str] | None = None) -> None:
    tool_cache = _nsh_tool_cache_dir(home, os_name, env)
    if not tool_cache.is_dir():
        return
    for name in NSH_TOOL_CACHE_TRANSIENT_DIRS:
        candidate = tool_cache / name
        if candidate.exists() or candidate.is_symlink():
            _remove_entry(candidate)


def prune_caches(
    *,
    repo_root: Path,
    cargo_home: Path | None = None,
    home: Path | None = None,
    os_name: str | None = None,
    env: dict[str, str] | None = None,
) -> dict[str, int]:
    repo_root = repo_root.resolve()
    resolved_home = (home or Path.home()).resolve()
    resolved_cargo_home = (cargo_home or _default_cargo_home(resolved_home)).resolve()
    resolved_os = os_name or platform.system()

    packages = collect_kept_packages(repo_root, cargo_home=resolved_cargo_home)
    keep_pkg: set[str] = set()
    for pkg in packages:
        for raw_name in (pkg.name, *pkg.target_names):
            keep_pkg.add(raw_name)
            keep_pkg.add(raw_name.replace("-", "_"))
    keep_deps: set[str] = set()
    for name in keep_pkg:
        keep_deps.add(name)
        keep_deps.add(f"lib{name}")

    for workspace in (Path("."), *NSH_WORKSPACES):
        target = repo_root / workspace / "target"
        if not target.is_symlink():
            _clean_target_tree(target, keep_pkg, keep_deps, is_root=True)
    _clean_registry(resolved_cargo_home, packages)
    _clean_git(resolved_cargo_home, packages)
    _clean_nsh_tool_cache(resolved_home, resolved_os, env)
    return {
        "kept_packages": len(packages),
        "kept_src_packages": sum(1 for pkg in packages if pkg.keep_src),
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)

    subparsers.add_parser("prepare-sources", help="Restore unchanged Rust input timestamps")
    resolve_parser = subparsers.add_parser("resolve", help="Compute NSH cache key and paths")
    resolve_parser.add_argument("--scope", required=True)
    resolve_parser.add_argument("--prefix", required=True)
    resolve_parser.add_argument("--repo-root", type=Path, default=DEFAULT_REPO_ROOT)
    resolve_parser.add_argument("--cargo-home", type=Path, default=None)
    resolve_parser.add_argument("--home", type=Path, default=None)
    resolve_parser.add_argument("--github-output", type=Path, default=None)
    resolve_parser.add_argument("--github-env", type=Path, default=None)

    prune_parser = subparsers.add_parser(
        "prune", help="Prune target, Cargo, and NSH caches against root + NSH workspaces"
    )
    prune_parser.add_argument("--repo-root", type=Path, default=DEFAULT_REPO_ROOT)
    prune_parser.add_argument("--cargo-home", type=Path, default=None)
    prune_parser.add_argument("--home", type=Path, default=None)

    args = parser.parse_args(argv)
    if args.command == "prepare-sources":
        print(f"Restored timestamps for {prepare_sources(DEFAULT_REPO_ROOT)} unchanged inputs")
        return 0
    if args.command == "resolve":
        result = resolve_cache_config(
            scope=args.scope,
            prefix=args.prefix,
            repo_root=args.repo_root,
            cargo_home=args.cargo_home,
            home=args.home,
        )
        if args.github_env is not None:
            with args.github_env.open("a", encoding="utf-8") as fh:
                fh.write("CARGO_INCREMENTAL=0\n")
        if args.github_output is not None:
            with args.github_output.open("a", encoding="utf-8") as fh:
                fh.write(f"cache-key={result['cache_key']}\n")
                fh.write(f"restore-key={result['restore_key']}\n")
                fh.write(f"cache-paths<<{CACHE_PATHS_DELIMITER}\n")
                for line in result["cache_paths"]:
                    fh.write(f"{line}\n")
                fh.write(f"{CACHE_PATHS_DELIMITER}\n")
        else:
            print(json.dumps(result, indent=2))
        return 0

    summary = prune_caches(
        repo_root=args.repo_root,
        cargo_home=args.cargo_home,
        home=args.home,
    )
    print(json.dumps(summary))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
