#!/usr/bin/env python3
"""Package Morino Android APK via `nsh package` with provenance and SHA256SUMS."""

import argparse
import base64
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import tomllib

import bundle_ids
from release_plugins import release_tsx_catalog_scope

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_OUT = ROOT / "target/distribution/morino-only/android-arm64"
DEFAULT_BUNDLE_ID = bundle_ids.DEFAULT_MOBILE_BUNDLE_ID
DEFAULT_ABI = "arm64-v8a"
GITHUB_REPO = "TexasOct/Morino"
NIGHTLY_MANIFEST_URL = (
    f"https://github.com/{GITHUB_REPO}/releases/download/nightly/latest.json"
)
ABI_TO_ARCH = {
    "arm64-v8a": "aarch64",
    "armeabi-v7a": "arm",
    "x86_64": "x86_64",
}
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"][
    "package"
]["version"]

KEYSTORE_ENV_KEYS = (
    "MORINO_ANDROID_KEYSTORE_BASE64",
    "MORINO_ANDROID_KEYSTORE_PASSWORD",
    "MORINO_ANDROID_KEY_ALIAS",
    "MORINO_ANDROID_KEY_PASSWORD",
)


def run(*args, env=None, cwd=None):
    return subprocess.check_output(
        [str(a) for a in args],
        text=True,
        env=env,
        cwd=cwd,
    ).strip()


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def find_nsh() -> str:
    for candidate in (
        os.environ.get("NSH_BIN"),
        shutil.which("nsh"),
        str(Path.home() / ".local/bin/nsh"),
        str(Path.home() / ".cargo/bin/nsh"),
    ):
        if candidate and Path(candidate).is_file() and os.access(candidate, os.X_OK):
            return candidate
    raise RuntimeError(
        "Could not find `nsh` CLI executable; install `nsh-cli` or set NSH_BIN"
    )


def git_source_info(root: Path = ROOT) -> tuple[str, bool]:
    commit = run("git", "rev-parse", "HEAD", cwd=root)
    dirty = bool(run("git", "status", "--porcelain", "--untracked-files=normal", cwd=root))
    return commit, dirty


def resolve_keystore_config(env: dict[str, str]) -> dict[str, str] | None:
    """Return release keystore config when all required env vars are set.

    Raises RuntimeError if only a subset of keystore env vars are set so CI
    never silently falls back to debug signing on a misconfigured secret.
    """
    present = [k for k in KEYSTORE_ENV_KEYS if env.get(k, "").strip()]
    if not present:
        return None
    missing = [k for k in ("MORINO_ANDROID_KEYSTORE_BASE64", "MORINO_ANDROID_KEYSTORE_PASSWORD", "MORINO_ANDROID_KEY_ALIAS") if not env.get(k, "").strip()]
    if missing:
        raise RuntimeError(
            "Incomplete Android release signing configuration; missing: "
            + ", ".join(missing)
        )
    return {
        "keystore_b64": env["MORINO_ANDROID_KEYSTORE_BASE64"].strip(),
        "keystore_password": env["MORINO_ANDROID_KEYSTORE_PASSWORD"],
        "key_alias": env["MORINO_ANDROID_KEY_ALIAS"].strip(),
        "key_password": env.get("MORINO_ANDROID_KEY_PASSWORD")
        or env["MORINO_ANDROID_KEYSTORE_PASSWORD"],
    }


def write_private_file(path: Path, data: bytes) -> None:
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(data)
    except BaseException:
        if path.exists():
            path.unlink()
        raise


def write_checksums(out_dir: Path, artifact_names: list[str]) -> dict[str, str]:
    digests = {name: sha256_file(out_dir / name) for name in artifact_names}
    (out_dir / "SHA256SUMS").write_text(
        "".join(f"{digest}  {name}\n" for name, digest in digests.items()),
        encoding="utf-8",
    )
    return digests


def resolve_version_code(env: dict[str, str]) -> int:
    raw = env.get("MORINO_ANDROID_VERSION_CODE", "").strip()
    if raw:
        code = int(raw)
        if code <= 0 or code > 2_100_000_000:
            raise RuntimeError(f"Invalid MORINO_ANDROID_VERSION_CODE: {code}")
        return code
    return int(time.time() // 60)


def apply_updater_config_to_nsh_json(nsh_json_path: Path, env: dict[str, str]) -> bytes | None:
    """Temporarily inject OTA publicKey and nightly channel into `nsh.json`.

    Returns the original raw bytes so callers restore exact bytes in `finally:`.
    """
    raw_keys = env.get("MORINO_OTA_PUBLIC_KEYS", "")
    keys = [key.strip() for key in raw_keys.split(",") if key.strip()]
    if not keys or not nsh_json_path.is_file():
        return None
    original = nsh_json_path.read_bytes()
    doc = json.loads(original.decode("utf-8"))
    updater = dict(doc.get("updater") or {})
    updater.setdefault("github", GITHUB_REPO)
    updater["publicKey"] = keys[0]
    channels = dict(updater.get("channels") or {})
    channels["nightly"] = NIGHTLY_MANIFEST_URL
    updater["channels"] = channels
    doc["updater"] = updater
    nsh_json_path.write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8")
    return original


def build_package_command(
    nsh_bin: str,
    entry: Path,
    stage_dir: Path,
    bundle_id: str,
    version: str,
    abi: str,
    keystore_path: Path | None = None,
    key_alias: str | None = None,
    version_code: int | None = None,
) -> list[str]:
    cmd = [
        nsh_bin,
        "package",
        "--target",
        "android",
        "--format",
        "apk",
        "--abi",
        abi,
        str(entry),
        "--out",
        str(stage_dir),
        "--id",
        bundle_id,
        "--app-version",
        version,
    ]
    if version_code is not None:
        cmd.extend(["--build", str(version_code)])
    if keystore_path is not None:
        if not key_alias:
            raise RuntimeError("key_alias is required when keystore_path is set")
        cmd.extend(["--keystore", str(keystore_path), "--key-alias", key_alias])
    return cmd


def package_android(
    out_dir: Path = DEFAULT_OUT,
    abi: str = DEFAULT_ABI,
    bundle_id: str | None = None,
    version: str = VERSION,
    env: dict[str, str] | None = None,
    nsh_bin: str | None = None,
    root: Path = ROOT,
    run_cmd=None,
) -> dict:
    environ = dict(os.environ if env is None else env)
    resolved_bundle_id = bundle_ids.resolve_mobile_bundle_id(
        "android", override=bundle_id, env=environ
    )
    updater_version = environ.get("MORINO_OTA_NIGHTLY_IDENTITY", "").strip() or version
    version_code = resolve_version_code(environ)
    arch = ABI_TO_ARCH.get(abi, abi)
    keystore_cfg = resolve_keystore_config(environ)
    signing_mode = "release" if keystore_cfg is not None else "debug"
    commit, dirty = git_source_info(root) if run_cmd is None else (
        environ.get("GITHUB_SHA", "0" * 40),
        False,
    )
    exec_cmd = run_cmd or (lambda cmd, cwd, e: subprocess.run(cmd, cwd=cwd, env=e, check=True))
    resolved_nsh = nsh_bin or find_nsh()

    out_dir.mkdir(parents=True, exist_ok=True)
    target_apk_name = f"Morino-{version}-android-{arch}.apk"
    entry_dir = root / "apps/morino-client"
    nsh_json_path = entry_dir / "nsh.json"

    with tempfile.TemporaryDirectory(prefix="morino-android-pkg-") as tmp:
        tmp_path = Path(tmp)
        nsh_stage = tmp_path / "nsh-stage"
        nsh_stage.mkdir()
        keystore_path: Path | None = None
        nsh_env = environ.copy()
        nsh_env.setdefault("CARGO_TARGET_DIR", str(root / "target"))
        nsh_env.setdefault("CARGO_PROFILE_RUNNER_LTO", "thin")
        nsh_env.setdefault("CARGO_PROFILE_RUNNER_CODEGEN_UNITS", "4")
        nsh_env.pop("MORINO_OTA_NIGHTLY_IDENTITY", None)
        nsh_env["MORINO_ANDROID_BUNDLE_ID"] = resolved_bundle_id
        nsh_env["MORINO_BUNDLE_ID"] = resolved_bundle_id
        if keystore_cfg is not None:
            keystore_path = tmp_path / "release.keystore"
            write_private_file(
                keystore_path,
                base64.b64decode(keystore_cfg["keystore_b64"], validate=True),
            )
            nsh_env["NSH_KEYSTORE_PASSWORD"] = keystore_cfg["keystore_password"]
        original_nsh_json = apply_updater_config_to_nsh_json(nsh_json_path, environ)
        cmd = build_package_command(
            nsh_bin=resolved_nsh,
            entry=entry_dir,
            stage_dir=nsh_stage,
            bundle_id=resolved_bundle_id,
            version=updater_version,
            abi=abi,
            keystore_path=keystore_path,
            key_alias=keystore_cfg["key_alias"] if keystore_cfg else None,
            version_code=version_code,
        )
        try:
            with release_tsx_catalog_scope(root):
                exec_cmd(cmd, cwd=root, e=nsh_env)
            primary_apk = nsh_stage / "Morino.apk"
            if primary_apk.is_file():
                selected_apk = primary_apk
            else:
                apks = sorted(nsh_stage.glob("*.apk"))
                if len(apks) != 1:
                    raise RuntimeError(
                        f"Expected Morino.apk or 1 APK from `nsh package`, found {len(apks)}: {apks}"
                    )
                selected_apk = apks[0]
            dest = out_dir / target_apk_name
            shutil.copy2(selected_apk, dest)
        finally:
            if original_nsh_json is not None:
                nsh_json_path.write_bytes(original_nsh_json)
            if keystore_path is not None and keystore_path.exists():
                keystore_path.unlink()

    digests = write_checksums(out_dir, [target_apk_name])
    provenance = {
        "schema_version": 1,
        "built_at": datetime.now(timezone.utc).isoformat(),
        "source_commit": commit,
        "source_dirty": dirty,
        "target": "android-arm64",
        "abi": abi,
        "version": version,
        "updater_version": updater_version,
        "version_code": version_code,
        "bundle_id": resolved_bundle_id,
        "signing_mode": signing_mode,
        "artifacts": digests,
    }
    (out_dir / "build-provenance.json").write_text(
        json.dumps(provenance, indent=2) + "\n",
        encoding="utf-8",
    )
    return provenance


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--abi", default=DEFAULT_ABI)
    parser.add_argument("--bundle-id", default=None)
    parser.add_argument("--version", default=VERSION)
    args = parser.parse_args(argv)
    provenance = package_android(
        out_dir=args.out,
        abi=args.abi,
        bundle_id=args.bundle_id,
        version=args.version,
    )
    print(json.dumps(provenance, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
