#!/usr/bin/env python3
"""Canonical OCI-ready prebuilt bundle contract shared by build and assemble steps."""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path

SCHEMA_VERSION = 1
MANIFEST_NAME = "prebuilt-manifest.json"
DAEMON_TO_PREBUILT_TARGET = {
    "macos-arm64": "darwin-arm64",
    "linux-amd64": "linux-x64",
    "linux-arm64": "linux-arm64",
}
CHANNEL_ENV_VARS = (
    "MORINO_OTA_NIGHTLY_IDENTITY",
    "MORINO_OTA_PUBLIC_KEYS",
    "MORINO_BUNDLE_ID",
    "MORINO_DESKTOP_BUNDLE_ID",
    "MORINO_MOBILE_BUNDLE_ID",
    "MORINO_IOS_BUNDLE_ID",
    "MORINO_ANDROID_BUNDLE_ID",
    "MORINO_OTA_NIGHTLY_BUILD",
    "MORINO_SIGN_IDENTITY",
    "MORINO_EXPECTED_TEAM_ID",
    "MORINO_NOTARY_PROFILE",
    "MORINO_SELF_SIGNED_FINGERPRINT",
    "MORINO_SELF_SIGNED_KEYCHAIN",
)


def clean_build_env(base_env: dict[str, str] | None = None) -> dict[str, str]:
    """Return a copy of the environment stripped of channel and signing variables."""
    env = dict(os.environ if base_env is None else base_env)
    for key in CHANNEL_ENV_VARS:
        env.pop(key, None)
    return env


def sha256_file(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def _ensure_within(root: Path, candidate: Path, *, label: str) -> Path:
    resolved_root = root.resolve()
    resolved = candidate.resolve()
    if not resolved.is_relative_to(resolved_root):
        raise RuntimeError(f"Prebuilt {label} escapes bundle root: {candidate}")
    return resolved


def tree_digest(root: Path) -> str:
    """Compute a deterministic SHA-256 over all files and relative symlinks in `root`."""
    resolved_root = root.resolve()
    if not resolved_root.is_dir():
        raise RuntimeError(f"Expected prebuilt directory: {root}")
    digest = hashlib.sha256()
    entries = sorted(
        resolved_root.rglob("*"),
        key=lambda p: p.relative_to(resolved_root).as_posix(),
    )
    for path in entries:
        rel = path.relative_to(resolved_root).as_posix()
        if path.is_symlink():
            _ensure_within(resolved_root, path, label=f"symlink {rel}")
            target = os.readlink(path)
            digest.update(f"symlink\0{rel}\0{target}\n".encode("utf-8"))
        elif path.is_file():
            file_hash = sha256_file(path)
            digest.update(f"{rel}\0{file_hash}\n".encode("utf-8"))
    return digest.hexdigest()


def _safe_child(root: Path, rel: str) -> Path:
    rel_path = Path(rel)
    if rel_path.is_absolute() or ".." in rel_path.parts or not rel_path.parts:
        raise RuntimeError(f"Invalid prebuilt component path: {rel!r}")
    candidate = root / rel_path
    _ensure_within(root, candidate, label=f"component {rel}")
    return candidate


def write_manifest(
    root: Path,
    *,
    target: str,
    triple: str,
    version: str,
    source_commit: str,
    source_dirty: bool,
    cargo_lock_sha256: str,
    rustc: str,
    components: dict[str, dict[str, str]],
) -> Path:
    """Write `prebuilt-manifest.json` describing the unsigned payload under `root`."""
    manifest = {
        "schema_version": SCHEMA_VERSION,
        "target": target,
        "triple": triple,
        "version": version,
        "source_commit": source_commit,
        "source_dirty": bool(source_dirty),
        "cargo_lock_sha256": cargo_lock_sha256,
        "rustc": rustc,
        "components": components,
    }
    manifest_path = root / MANIFEST_NAME
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    return manifest_path


def load_and_verify_manifest(
    root: Path,
    *,
    expected_target: str,
    required_components: tuple[str, ...],
) -> dict:
    """Load and cryptographically verify a prebuilt bundle directory."""
    resolved_root = root.resolve()
    manifest_path = resolved_root / MANIFEST_NAME
    if not manifest_path.is_file():
        raise RuntimeError(f"Missing prebuilt manifest: {manifest_path}")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if manifest.get("schema_version") != SCHEMA_VERSION:
        raise RuntimeError(
            f"Unsupported prebuilt manifest schema_version: {manifest.get('schema_version')!r}"
        )
    if manifest.get("target") != expected_target:
        raise RuntimeError(
            f"Prebuilt target mismatch: expected {expected_target!r}, got {manifest.get('target')!r}"
        )
    components = manifest.get("components")
    if not isinstance(components, dict):
        raise RuntimeError("Prebuilt manifest is missing components map")
    missing = [name for name in required_components if name not in components]
    if missing:
        raise RuntimeError(f"Prebuilt manifest missing required components: {', '.join(missing)}")

    resolved: dict[str, Path] = {}
    for name, entry in components.items():
        if not isinstance(entry, dict):
            raise RuntimeError(f"Invalid prebuilt component entry: {name}")
        kind = entry.get("kind")
        rel = entry.get("path")
        expected_sha = entry.get("sha256")
        if not isinstance(rel, str) or not isinstance(expected_sha, str):
            raise RuntimeError(f"Malformed prebuilt component metadata: {name}")
        path = _safe_child(resolved_root, rel)
        if kind == "file":
            if not path.is_file():
                raise RuntimeError(f"Missing prebuilt file component {name}: {path}")
            actual_sha = sha256_file(path)
        elif kind == "tree":
            if not path.is_dir():
                raise RuntimeError(f"Missing prebuilt directory component {name}: {path}")
            actual_sha = tree_digest(path)
        else:
            raise RuntimeError(f"Unsupported prebuilt component kind for {name}: {kind!r}")
        if actual_sha != expected_sha:
            raise RuntimeError(
                f"Prebuilt digest mismatch for {name}: expected {expected_sha}, got {actual_sha}"
            )
        resolved[name] = path

    result = dict(manifest)
    result["resolved"] = resolved
    result["manifest_sha256"] = sha256_file(manifest_path)
    return result
