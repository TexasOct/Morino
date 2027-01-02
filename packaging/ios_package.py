#!/usr/bin/env python3
"""Package Morino iOS app via `nsh package` with provenance and SHA256SUMS.

When all iOS signing secrets are configured, provisions an isolated temporary
keychain and builds a signed device `.ipa` (`Morino-<version>-ios-arm64.ipa`).
Otherwise builds an unsigned iOS device `.ipa` (`Morino-<version>-ios-arm64.ipa`)
via `nsh package --target ios` wrapped as a standard `Payload/<App>.app/` ZIP archive.
"""

import argparse
import base64
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import stat
import subprocess
import tempfile
import tomllib
import zipfile

import apple_icons
import bundle_ids
from release_plugins import release_tsx_catalog_scope

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_OUT = ROOT / "target/distribution/morino-only/ios-arm64"
DEFAULT_BUNDLE_ID = bundle_ids.DEFAULT_MOBILE_BUNDLE_ID
GITHUB_REPO = "TexasOct/Morino"
NIGHTLY_MANIFEST_URL = (
    f"https://github.com/{GITHUB_REPO}/releases/download/nightly/latest.json"
)
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"][
    "package"
]["version"]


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

IOS_SIGNING_ENV_KEYS = (
    "MORINO_IOS_SIGN_IDENTITY",
    "MORINO_IOS_CERTIFICATE_P12_BASE64",
    "MORINO_IOS_CERTIFICATE_PASSWORD",
    "MORINO_IOS_PROVISIONING_PROFILE_BASE64",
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


def resolve_ios_signing_config(env: dict[str, str]) -> dict[str, str] | None:
    """Return signed-IPA config when all signing env vars are present.

    Raises RuntimeError if only a subset are set so CI never silently ships a
    simulator tarball when release signing was misconfigured.
    """
    present = [k for k in IOS_SIGNING_ENV_KEYS if env.get(k, "").strip()]
    if not present:
        return None
    missing = [k for k in IOS_SIGNING_ENV_KEYS if not env.get(k, "").strip()]
    if missing:
        raise RuntimeError(
            "Incomplete iOS signing configuration; missing: " + ", ".join(missing)
        )
    return {
        "identity": env["MORINO_IOS_SIGN_IDENTITY"].strip(),
        "p12_b64": env["MORINO_IOS_CERTIFICATE_P12_BASE64"].strip(),
        "p12_password": env["MORINO_IOS_CERTIFICATE_PASSWORD"],
        "profile_b64": env["MORINO_IOS_PROVISIONING_PROFILE_BASE64"].strip(),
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


def package_unsigned_ipa(app_dir: Path, dest_ipa: Path) -> None:
    if not app_dir.is_dir():
        raise RuntimeError(f"Expected app bundle directory at {app_dir}")
    resolved_app = app_dir.resolve()
    prefix = Path("Payload") / app_dir.name
    with zipfile.ZipFile(dest_ipa, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for path in sorted(app_dir.rglob("*"), key=lambda p: p.relative_to(app_dir).as_posix()):
            rel = path.relative_to(app_dir)
            arcname = (prefix / rel).as_posix()
            st = path.lstat()
            if stat.S_ISLNK(st.st_mode):
                if not path.resolve().is_relative_to(resolved_app):
                    raise RuntimeError(f"Escaping symlink in iOS app bundle: {path}")
                info = zipfile.ZipInfo(arcname)
                info.create_system = 3
                info.external_attr = (stat.S_IFLNK | 0o777) << 16
                zf.writestr(info, os.readlink(path))
            elif stat.S_ISREG(st.st_mode):
                info = zipfile.ZipInfo(arcname)
                info.create_system = 3
                info.compress_type = zipfile.ZIP_DEFLATED
                info.external_attr = (st.st_mode & 0xFFFF) << 16
                zf.writestr(info, path.read_bytes())


def list_user_keychains() -> list[str]:
    output = run("security", "list-keychains", "-d", "user")
    return [line.strip().strip('"') for line in output.splitlines() if line.strip()]


def build_package_command(
    nsh_bin: str,
    entry: Path,
    stage_dir: Path,
    bundle_id: str,
    version: str,
    signing_identity: str | None = None,
    profile_path: Path | None = None,
    icon_path: Path | None = None,
) -> list[str]:
    cmd = [
        nsh_bin,
        "package",
        "--target",
        "ios",
        str(entry),
        "--out",
        str(stage_dir),
        "--id",
        bundle_id,
        "--app-version",
        version,
    ]
    if icon_path is not None:
        cmd.extend(["--icon", str(icon_path)])
    if signing_identity is not None and profile_path is not None:
        cmd.extend(["--sign", signing_identity, "--profile", str(profile_path)])
    return cmd


def provision_temp_keychain(
    tmp_path: Path,
    p12_bytes: bytes,
    p12_password: str,
    security_run=None,
) -> tuple[Path, list[str]]:
    p12_path = tmp_path / "ios-cert.p12"
    keychain_path = tmp_path / "ios-signing.keychain-db"
    keychain_password = secrets.token_urlsafe(24)
    exec_sec = security_run or (
        lambda cmd: subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)
    )
    previous_keychains = list_user_keychains() if security_run is None else []
    write_private_file(p12_path, p12_bytes)
    try:
        exec_sec(["security", "create-keychain", "-p", keychain_password, str(keychain_path)])
        exec_sec(["security", "set-keychain-settings", "-lut", "21600", str(keychain_path)])
        exec_sec(["security", "unlock-keychain", "-p", keychain_password, str(keychain_path)])
        exec_sec(
            [
                "security",
                "import",
                str(p12_path),
                "-k",
                str(keychain_path),
                "-P",
                p12_password,
                "-T",
                "/usr/bin/codesign",
                "-T",
                "/usr/bin/security",
            ]
        )
        exec_sec(
            [
                "security",
                "set-key-partition-list",
                "-S",
                "apple-tool:,apple:",
                "-s",
                "-k",
                keychain_password,
                str(keychain_path),
            ]
        )
        exec_sec(
            [
                "security",
                "list-keychains",
                "-d",
                "user",
                "-s",
                str(keychain_path),
                *previous_keychains,
            ]
        )
    finally:
        if p12_path.exists():
            p12_path.unlink()
    return keychain_path, previous_keychains


def cleanup_temp_keychain(
    keychain_path: Path | None,
    previous_keychains: list[str],
    security_run=None,
) -> None:
    if keychain_path is None:
        return
    exec_sec = security_run or (
        lambda cmd: subprocess.run(cmd, check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    )
    if previous_keychains:
        exec_sec(["security", "list-keychains", "-d", "user", "-s", *previous_keychains])
    exec_sec(["security", "delete-keychain", str(keychain_path)])
    if keychain_path.exists():
        keychain_path.unlink()


def package_ios(
    out_dir: Path = DEFAULT_OUT,
    bundle_id: str | None = None,
    version: str = VERSION,
    env: dict[str, str] | None = None,
    nsh_bin: str | None = None,
    root: Path = ROOT,
    run_cmd=None,
    security_run=None,
    icon_run=None,
) -> dict:
    environ = dict(os.environ if env is None else env)
    resolved_bundle_id = bundle_ids.resolve_mobile_bundle_id(
        "ios", override=bundle_id, env=environ
    )
    updater_version = environ.get("MORINO_OTA_NIGHTLY_IDENTITY", "").strip() or version
    signing_cfg = resolve_ios_signing_config(environ)
    signing_mode = "signed-ipa" if signing_cfg is not None else "unsigned-ipa"
    commit, dirty = git_source_info(root) if run_cmd is None else (
        environ.get("GITHUB_SHA", "0" * 40),
        False,
    )
    exec_cmd = run_cmd or (lambda cmd, cwd, e: subprocess.run(cmd, cwd=cwd, env=e, check=True))
    resolved_nsh = nsh_bin or find_nsh()

    out_dir.mkdir(parents=True, exist_ok=True)
    target_name = f"Morino-{version}-ios-arm64.ipa"
    entry_dir = root / "apps/morino-client"
    nsh_json_path = entry_dir / "nsh.json"

    with tempfile.TemporaryDirectory(prefix="morino-ios-pkg-") as tmp:
        tmp_path = Path(tmp)
        nsh_stage = tmp_path / "nsh-stage"
        nsh_stage.mkdir()
        nsh_env = environ.copy()
        nsh_env.setdefault("CARGO_TARGET_DIR", str(root / "target"))
        nsh_env.setdefault("CARGO_PROFILE_RUNNER_LTO", "thin")
        nsh_env.setdefault("CARGO_PROFILE_RUNNER_CODEGEN_UNITS", "4")
        nsh_env.pop("MORINO_OTA_NIGHTLY_IDENTITY", None)
        nsh_env["NSH_RUSTC_CACHE"] = "0"
        nsh_env["MORINO_IOS_BUNDLE_ID"] = resolved_bundle_id
        nsh_env["MORINO_BUNDLE_ID"] = resolved_bundle_id

        keychain_path: Path | None = None
        previous_keychains: list[str] = []
        profile_path: Path | None = None
        original_nsh_json = None
        try:
            if signing_cfg is not None:
                profile_path = tmp_path / "embedded.mobileprovision"
                write_private_file(
                    profile_path,
                    base64.b64decode(signing_cfg["profile_b64"], validate=True),
                )
                keychain_path, previous_keychains = provision_temp_keychain(
                    tmp_path,
                    base64.b64decode(signing_cfg["p12_b64"], validate=True),
                    signing_cfg["p12_password"],
                    security_run=security_run,
                )
            original_nsh_json = apply_updater_config_to_nsh_json(nsh_json_path, environ)
            cmd = build_package_command(
                nsh_bin=resolved_nsh,
                entry=entry_dir,
                stage_dir=nsh_stage,
                bundle_id=resolved_bundle_id,
                version=updater_version,
                signing_identity=signing_cfg["identity"] if signing_cfg else None,
                profile_path=profile_path,
                icon_path=apple_icons.ICON_BUNDLE,
            )
            with release_tsx_catalog_scope(root):
                exec_cmd(cmd, cwd=root, e=nsh_env)
            dest = out_dir / target_name
            ipas = sorted(nsh_stage.glob("*.ipa"))
            if signing_mode == "signed-ipa":
                if len(ipas) != 1:
                    raise RuntimeError(
                        f"Expected exactly 1 IPA from `nsh package`, found {len(ipas)}: {ipas}"
                    )
                shutil.copy2(ipas[0], dest)
            elif len(ipas) == 1:
                shutil.copy2(ipas[0], dest)
            else:
                apps = sorted(p for p in nsh_stage.glob("*.app") if p.is_dir())
                if len(apps) != 1:
                    raise RuntimeError(
                        f"Expected exactly 1 .app or .ipa from `nsh package`, found apps={apps} ipas={ipas}"
                    )
                apple_icons.install_ios_icon(
                    apps[0],
                    simulator=False,
                    merge_plist=True,
                    run_cmd=icon_run,
                )
                package_unsigned_ipa(apps[0], dest)
        finally:
            if original_nsh_json is not None:
                nsh_json_path.write_bytes(original_nsh_json)
            if profile_path is not None and profile_path.exists():
                profile_path.unlink()
            cleanup_temp_keychain(keychain_path, previous_keychains, security_run=security_run)

    digests = write_checksums(out_dir, [target_name])
    provenance = {
        "schema_version": 1,
        "built_at": datetime.now(timezone.utc).isoformat(),
        "source_commit": commit,
        "source_dirty": dirty,
        "target": "ios-arm64",
        "version": version,
        "updater_version": updater_version,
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
    parser.add_argument("--bundle-id", default=None)
    parser.add_argument("--version", default=VERSION)
    args = parser.parse_args(argv)
    provenance = package_ios(
        out_dir=args.out,
        bundle_id=args.bundle_id,
        version=args.version,
    )
    print(json.dumps(provenance, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
