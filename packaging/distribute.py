#!/usr/bin/env python3
"""Native Morino-only artifacts via nsh package; Node, Pi and plugins remain user-managed."""

import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
import platform
import plistlib
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
import urllib.request
from pathlib import Path

import apple_icons
import bundle_ids
import prebuilt
from release_plugins import release_tsx_catalog_scope

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "target/distribution/morino-only"
BINARIES = ("Morino", "morino-daemon", "morino-supervisor")
SERVICE_BINARIES = ("morino-daemon", "morino-supervisor")
LINUX_BINARIES = ("morino-ui", "morino-daemon", "morino-supervisor")
GITHUB_REPO = "TexasOct/Morino"
NIGHTLY_MANIFEST_URL = (
    f"https://github.com/{GITHUB_REPO}/releases/download/nightly/latest.json"
)
DEFAULT_BUNDLE_ID = bundle_ids.DEFAULT_DESKTOP_BUNDLE_ID
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"][
    "version"
]


def run(*args, **kw):
    return subprocess.check_output([str(a) for a in args], text=True, **kw).strip()


def sha(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()


def js(p, obj):
    p.write_text(json.dumps(obj, indent=2) + "\n")


def find_nsh():
    for candidate in (
        os.environ.get("NSH_BIN"),
        shutil.which("nsh"),
        str(Path.home() / ".local/bin/nsh"),
    ):
        if candidate and Path(candidate).is_file() and os.access(candidate, os.X_OK):
            return candidate
    raise RuntimeError(
        "Could not find `nsh` CLI executable; install `nsh-cli` or set NSH_BIN"
    )


def download(url, digest, name):
    if not url.startswith("https://github.com/AppImage/"):
        raise ValueError("Only the fixed AppImage tool origin is permitted")
    p = OUT / "downloads" / digest / name
    p.parent.mkdir(parents=True, exist_ok=True)
    if p.exists() and sha(p) == digest:
        return p
    with tempfile.TemporaryDirectory(dir=p.parent) as tmp:
        candidate = Path(tmp) / name
        urllib.request.urlretrieve(url, candidate)
        actual = sha(candidate)
        if actual != digest:
            raise RuntimeError(f"Integrity mismatch: {url}: expected {digest}, got {actual}")
        candidate.replace(p)
    return p


def sums(root):
    (root.parent / (root.name + "-SHA256SUMS")).write_text(
        "".join(
            f"{sha(p)}  {p.relative_to(root)}\n"
            for p in sorted(root.rglob("*"))
            if p.is_file() and not p.is_symlink()
        )
    )


def collect_notices(stage, native=None, *, target=None):
    triple = target or (
        "aarch64-apple-darwin"
        if native == "darwin-arm64"
        else "x86_64-unknown-linux-gnu"
    )
    metadata = json.loads(
        run(
            "cargo",
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--filter-platform",
            triple,
            cwd=ROOT,
        )
    )
    selected = {n["id"] for n in metadata["resolve"]["nodes"]}
    notices = stage / "licenses"
    notices.mkdir()
    inventory = []
    for package in metadata["packages"]:
        if package["id"] not in selected:
            continue
        inventory.append(
            {
                key: package.get(key)
                for key in ("name", "version", "license", "license_file", "repository")
            }
        )
        source = Path(package["manifest_path"]).parent
        candidates = [
            p
            for p in source.iterdir()
            if p.is_file()
            and p.name.lower().startswith(("license", "licence", "copying", "notice"))
        ]
        if package.get("license_file"):
            candidates.append(source / package["license_file"])
        for path in candidates:
            if path.is_file():
                dest = (
                    notices / (package["name"] + "-" + package["version"]) / path.name
                )
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(path, dest)
    js(notices / "cargo-graph-inventory.json", inventory)
    pi_markdown = ROOT / "crates/terminal-agents/assets/pi/vendor"
    bundled = notices / "pi-markdown"
    bundled.mkdir()
    for filename in ("README.md", "LICENSE-lezer-markdown", "LICENSE-lezer-common-highlight"):
        shutil.copy2(pi_markdown / filename, bundled / filename)
    for font_dir in (
        "inter",
        "noto-sans-sc",
        "maple-mono-nl-cn",
        "hack-nerd-font-mono",
    ):
        font_src = ROOT / "assets/fonts" / font_dir
        font_notices = notices / font_dir
        font_notices.mkdir()
        for filename in ("README.md", "LICENSE.md"):
            shutil.copy2(font_src / filename, font_notices / filename)
    (notices / "README.txt").write_text(
        "Cargo dependency graph inventory and available upstream notices, plus "
        "the notices for the bundled Pi Markdown parser and bundled fonts "
        "(Inter Variable, Noto Sans SC, Maple Mono NL CN, and Hack Nerd Font Mono). "
        "The Cargo graph includes workspace/development dependencies; not an "
        "exact binary SBOM. License expressions are upstream metadata, not a "
        "legal redistribution approval.\n"
    )


def release_config():
    """Fail before building or staging; CI owns credential provisioning/cleanup."""
    names = (
        "MORINO_SIGN_IDENTITY",
        "MORINO_EXPECTED_TEAM_ID",
        "MORINO_BUNDLE_ID",
        "MORINO_NOTARY_PROFILE",
    )
    config = {name: os.environ.get(name, "").strip() for name in names}
    if not config["MORINO_BUNDLE_ID"]:
        config["MORINO_BUNDLE_ID"] = os.environ.get("MORINO_DESKTOP_BUNDLE_ID", "").strip()
    elif os.environ.get("MORINO_DESKTOP_BUNDLE_ID", "").strip():
        config["MORINO_BUNDLE_ID"] = os.environ["MORINO_DESKTOP_BUNDLE_ID"].strip()
    missing = [name for name, value in config.items() if not value]
    if missing:
        raise RuntimeError("Formal release requires " + ", ".join(missing))
    team = config["MORINO_EXPECTED_TEAM_ID"]
    identity = config["MORINO_SIGN_IDENTITY"]
    if not re.fullmatch(r"[A-Z0-9]{10}", team):
        raise RuntimeError("MORINO_EXPECTED_TEAM_ID must be a 10-character Team ID")
    if not identity.startswith("Developer ID Application: ") or not identity.endswith(
        f" ({team})"
    ):
        raise RuntimeError(
            "Signing identity must be Developer ID Application for expected team"
        )
    bundle = config["MORINO_BUNDLE_ID"]
    if not re.fullmatch(r"[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+", bundle):
        raise RuntimeError(
            "MORINO_BUNDLE_ID must be a confirmed reverse-DNS identifier"
        )
    identities = run("security", "find-identity", "-v", "-p", "codesigning")
    if f'"{identity}"' not in identities:
        raise RuntimeError(
            "Configured Developer ID Application identity is unavailable"
        )
    run(
        "xcrun",
        "notarytool",
        "history",
        "--keychain-profile",
        config["MORINO_NOTARY_PROFILE"],
        "--output-format",
        "json",
    )
    return config


def verify_publisher(path, config, bundle=None):
    # Developer ID Application certificate OID, Apple anchor and nonempty expected OU.
    requirement = (
        "anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] "
        f'and certificate leaf[subject.OU] = "{config["MORINO_EXPECTED_TEAM_ID"]}"'
    )
    if bundle:
        requirement += f' and identifier "{bundle}"'
    # codesign treats -R arguments as file paths unless prefixed with "=".
    run("codesign", "--verify", "--deep", "--strict", "-R", "=" + requirement, path)


def notarize(archive, stage, profile, *, staple=None, evidence="notary"):
    staple = archive if staple is None else staple
    auth = ("--keychain-profile", profile)
    try:
        output = run(
            "xcrun",
            "notarytool",
            "submit",
            archive,
            *auth,
            "--wait",
            "--timeout",
            "30m",
            "--output-format",
            "json",
            stderr=subprocess.STDOUT,
        )
    except subprocess.CalledProcessError as error:
        output = error.output or ""
        failed = True
    else:
        failed = False
    (stage / f"{evidence}-submit.json").write_text(output + "\n")
    try:
        result = json.loads(output)
    except json.JSONDecodeError as error:
        raise RuntimeError(
            f"Invalid notary response; inspect {evidence}-submit.json"
        ) from error
    if not isinstance(result, dict):
        raise RuntimeError(f"Invalid notary response object; inspect {evidence}-submit.json")
    submission = result.get("id")
    if submission:
        try:
            log = run(
                "xcrun",
                "notarytool",
                "log",
                submission,
                *auth,
                stderr=subprocess.STDOUT,
            )
        except subprocess.CalledProcessError as error:
            (stage / f"{evidence}-log-error.txt").write_text(error.output or str(error))
            raise RuntimeError("Cannot retrieve notary log") from error
        (stage / f"{evidence}-log.json").write_text(log + "\n")
    if failed or not submission or result.get("status") != "Accepted":
        raise RuntimeError(
            "Notarization not Accepted; inspect saved notary response/log"
        )
    for attempt in range(3):
        try:
            run("xcrun", "stapler", "staple", staple)
            break
        except subprocess.CalledProcessError:
            if attempt == 2:
                raise
            time.sleep(5)
    run("xcrun", "stapler", "validate", staple)


def service_payload(app, release):
    """Verify and fingerprint the two signed services carried in a formal app."""
    directories = (app, app / "Contents", app / "Contents/MacOS")
    if any(not stat.S_ISDIR(path.lstat().st_mode) for path in directories):
        raise RuntimeError("Expected real directories for the macOS service payload")
    payload = {}
    for name in SERVICE_BINARIES:
        path = directories[-1] / name
        mode = path.lstat().st_mode
        if not stat.S_ISREG(mode) or not mode & 0o111:
            raise RuntimeError(f"Expected a regular service executable: {path}")
        verify_publisher(path, release)
        payload[name] = {"sha256": sha(path), "mode": stat.S_IMODE(mode)}
    return payload


def create_dmg(source, destination):
    for attempt in range(3):
        try:
            return run("hdiutil", "create", "-volname", "Morino", "-srcfolder", source,
                       "-format", "UDZO", destination, stderr=subprocess.PIPE)
        except subprocess.CalledProcessError as error:
            if attempt == 2 or "Resource busy" not in (error.stderr or ""):
                if error.stderr:
                    print(error.stderr, end="", file=sys.stderr)
                raise
            destination.unlink(missing_ok=True)
            time.sleep(2 ** attempt)


def updater_config_payload(bundle_id, version, public_key, extra_public_keys=()):
    payload = {
        "id": bundle_id,
        "version": version,
        "name": "Morino",
        "github": GITHUB_REPO,
        "channels": {"nightly": NIGHTLY_MANIFEST_URL},
        "publicKey": public_key,
    }
    if extra_public_keys:
        payload["extraPublicKeys"] = list(extra_public_keys)
    return payload


def write_updater_config(target, bundle_id, updater_version, *, allow_minimal=False):
    target = Path(target)
    if target.suffix == ".app":
        target = target / "Contents/Resources/nsh/assets/nsh-updater.json"
    raw_keys = os.environ.get("MORINO_OTA_PUBLIC_KEYS", "")
    keys = [key.strip() for key in raw_keys.split(",") if key.strip()]
    if keys:
        payload = updater_config_payload(bundle_id, updater_version, keys[0], keys[1:])
    elif allow_minimal and updater_version != VERSION:
        payload = {"id": bundle_id, "version": updater_version}
    else:
        return None
    target.parent.mkdir(parents=True, exist_ok=True)
    js(target, payload)
    return target


def configure_macos_plist(app, *, bundle_id=None, app_version=None):
    """Enable local-network HTTP/WS dev-server access and apply assembly metadata."""
    plist_path = app / "Contents/Info.plist"
    with plist_path.open("rb") as stream:
        info = plistlib.load(stream)
    ats = dict(info.get("NSAppTransportSecurity") or {})
    ats["NSAllowsLocalNetworking"] = True
    info["NSAppTransportSecurity"] = ats
    if bundle_id:
        info["CFBundleIdentifier"] = bundle_id
    if app_version:
        info["CFBundleShortVersionString"] = app_version
    with plist_path.open("wb") as stream:
        plistlib.dump(info, stream)


def configure_macos_nsh_app_json(app, *, bundle_id=None, app_version=None):
    """Keep `Contents/Resources/nsh/app.json` aligned with the assembled bundle id."""
    app_json = app / "Contents/Resources/nsh/app.json"
    if not app_json.is_file():
        return
    payload = json.loads(app_json.read_text(encoding="utf-8"))
    if bundle_id:
        payload["id"] = bundle_id
    if app_version:
        payload["version"] = app_version
    js(app_json, payload)


def verify_macos_ota_identity(app, expected_bundle_id):
    """Fail closed when Info.plist, nsh/app.json, and nsh-updater.json disagree on id."""
    plist_path = app / "Contents/Info.plist"
    with plist_path.open("rb") as stream:
        plist = plistlib.load(stream)
    plist_id = plist.get("CFBundleIdentifier")
    if plist_id != expected_bundle_id:
        raise RuntimeError(
            f"macOS Info.plist CFBundleIdentifier mismatch: {plist_id!r} != {expected_bundle_id!r}"
        )
    updater_path = app / "Contents/Resources/nsh/assets/nsh-updater.json"
    if not updater_path.is_file():
        return
    updater_id = json.loads(updater_path.read_text(encoding="utf-8")).get("id")
    if updater_id != expected_bundle_id:
        raise RuntimeError(
            f"macOS nsh-updater.json id mismatch: {updater_id!r} != {expected_bundle_id!r}"
        )
    app_json_path = app / "Contents/Resources/nsh/app.json"
    if app_json_path.is_file():
        app_json_id = json.loads(app_json_path.read_text(encoding="utf-8")).get("id")
        if app_json_id != expected_bundle_id:
            raise RuntimeError(
                f"macOS nsh/app.json id mismatch: {app_json_id!r} != {expected_bundle_id!r} "
                "(nsh-updater requires matching app.json and nsh-updater.json ids for OTA)"
            )


def macos(stage, daemon, supervisor, release=None, *,
          client_only_from=None, identity=None,
          prebuilt_app=None, prebuilt_entitlements=None):
    retained = None
    if client_only_from is not None:
        if not release or client_only_from.name != "Morino.app":
            raise RuntimeError("Client-only packaging requires a formal predecessor Morino.app")
        verify_layout(client_only_from)
        retained = service_payload(client_only_from, release)
        verify_publisher(client_only_from, release, release["MORINO_BUNDLE_ID"])
        daemon, supervisor = (client_only_from / "Contents/MacOS" / name for name in SERVICE_BINARIES)

    bundle_id = (
        release["MORINO_BUNDLE_ID"]
        if release
        else bundle_ids.resolve_desktop_bundle_id()
    )
    updater_version = identity or os.environ.get("MORINO_OTA_NIGHTLY_IDENTITY", "").strip() or VERSION

    app = stage / "Morino.app"
    entitlements_path = None
    if prebuilt_app is not None:
        shutil.copytree(prebuilt_app, app, symlinks=True)
        if prebuilt_entitlements is not None and Path(prebuilt_entitlements).is_file():
            entitlements_path = stage / "Morino.entitlements"
            shutil.copy2(prebuilt_entitlements, entitlements_path)
        configure_macos_plist(app, bundle_id=bundle_id, app_version=VERSION)
    else:
        nsh_stage = stage / "nsh-stage"
        nsh_stage.mkdir()
        nsh_env = os.environ.copy()
        # Share the root Cargo target directory with `rust-dist-cache` so third-party
        # runner/describe dependencies are reused across CI runs.
        nsh_env.setdefault("CARGO_TARGET_DIR", str(ROOT / "target"))
        # Match root `[profile.dist]`: thin LTO with 4 codegen units avoids the
        # single-threaded fat-LTO bottleneck on 3-core macOS CI runners.
        nsh_env.setdefault("CARGO_PROFILE_RUNNER_LTO", "thin")
        nsh_env.setdefault("CARGO_PROFILE_RUNNER_CODEGEN_UNITS", "4")
        nsh_env.pop("MORINO_OTA_NIGHTLY_IDENTITY", None)
        nsh_env["NSH_RUSTC_CACHE"] = "0"
        with release_tsx_catalog_scope(ROOT):
            run(
                find_nsh(),
                "package",
                "--target",
                "macos",
                ROOT / "apps/morino-client",
                "--out",
                nsh_stage,
                "--id",
                bundle_id,
                "--app-version",
                VERSION,
                env=nsh_env,
            )
        built_app = nsh_stage / "Morino.app"
        if not built_app.is_dir():
            raise RuntimeError("nsh package did not produce Morino.app")
        shutil.move(str(built_app), str(app))
        apple_icons.install_macos_icon(app, run_cmd=run)
        configure_macos_plist(app, bundle_id=bundle_id, app_version=VERSION)
        entitlements = nsh_stage / "Morino.entitlements"
        if entitlements.is_file():
            entitlements_path = stage / "Morino.entitlements"
            shutil.move(str(entitlements), str(entitlements_path))
        shutil.rmtree(nsh_stage)

    configure_macos_nsh_app_json(app, bundle_id=bundle_id, app_version=VERSION)

    c = app / "Contents"
    licenses_dest = c / "Resources/licenses"
    if not licenses_dest.exists():
        shutil.copytree(stage / "licenses", licenses_dest)
    shutil.copy2(daemon, c / "MacOS" / SERVICE_BINARIES[0])
    shutil.copy2(supervisor, c / "MacOS" / SERVICE_BINARIES[1])
    for name in BINARIES:
        executable = c / "MacOS" / name
        if executable.exists():
            executable.chmod(0o755)
    write_updater_config(app, bundle_id, updater_version)
    verify_macos_ota_identity(app, bundle_id)

    verify_layout(app)

    signing_identity = (
        release["MORINO_SIGN_IDENTITY"]
        if release
        else os.environ.get("MORINO_SIGN_IDENTITY")
    )
    fingerprint = os.environ.get("MORINO_SELF_SIGNED_FINGERPRINT")
    keychain = os.environ.get("MORINO_SELF_SIGNED_KEYCHAIN")
    self_signed = bool(fingerprint or keychain)
    if self_signed:
        if release or not fingerprint or not re.fullmatch(r"[A-F0-9]{40}", fingerprint) or not keychain:
            raise RuntimeError("Self-signed Nightly requires its certificate fingerprint and keychain")
        password_file = Path(keychain).with_name("unlock-password")
        if password_file.exists():
            result = subprocess.run(
                ["security", "unlock-keychain", "-p", password_file.read_text(), keychain],
                capture_output=True,
            )
            if result.returncode:
                raise RuntimeError("Could not unlock the private Nightly keychain")
        signing_identity = fingerprint
        sign_args = ["--timestamp=none", "--keychain", keychain]
    else:
        sign_args = ["--timestamp", "--options", "runtime"]

    if signing_identity:
        retained_paths = {c / "MacOS" / name for name in retained or ()}
        for p in sorted(c.rglob("*"), key=lambda p: (-len(p.parts), str(p))):
            if p in retained_paths:
                continue
            if p.is_file() and not p.is_symlink() and "Mach-O" in run("file", "-b", p):
                run(
                    "codesign",
                    "--force",
                    *sign_args,
                    "--sign",
                    signing_identity,
                    p,
                )
        outer_args = ["codesign", "--force", *sign_args]
        if entitlements_path is not None and entitlements_path.is_file():
            outer_args.extend(["--entitlements", entitlements_path])
        outer_args.extend(["--sign", signing_identity, app])
        run(*outer_args)
    else:
        adhoc_args = ["codesign", "--force", "--deep"]
        if entitlements_path is not None and entitlements_path.is_file():
            adhoc_args.extend(["--entitlements", entitlements_path])
        adhoc_args.extend(["--sign", "-", app])
        run(*adhoc_args)
    if entitlements_path is not None:
        entitlements_path.unlink(missing_ok=True)

    run("codesign", "--verify", "--deep", "--strict", app)
    if release:
        verify_publisher(app, release, release["MORINO_BUNDLE_ID"])
    if retained is not None and service_payload(app, release) != retained:
        raise RuntimeError("Client-only signing changed the installed service payload")

    ota_archive = stage / f"Morino-{VERSION}-macos-aarch64.tar.gz"
    tar_env = dict(os.environ, COPYFILE_DISABLE="1")
    if release:
        with tempfile.TemporaryDirectory(prefix="app-notary-", dir=stage) as work:
            directory = Path(work)
            submission = directory / "app-submission.zip"
            run("ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", app, submission)
            notarize(submission, stage, release["MORINO_NOTARY_PROFILE"],
                     staple=app, evidence="notary-app")
            run("/usr/bin/tar", "-p", "-c", "-z", "-f", ota_archive, "-C", stage, app.name, env=tar_env)
            extracted = directory / "extracted"
            extracted.mkdir()
            run("/usr/bin/tar", "-x", "-p", "-f", ota_archive, "-C", extracted)
            packaged_app = extracted / app.name
            if list(extracted.iterdir()) != [packaged_app] or packaged_app.is_symlink():
                raise RuntimeError("Final tar.gz must contain one Morino.app bundle")
            verify_layout(packaged_app)
            verify_publisher(packaged_app, release, release["MORINO_BUNDLE_ID"])
            run("xcrun", "stapler", "validate", packaged_app)
            run("spctl", "--assess", "--type", "execute", "--verbose=2", packaged_app)
            if retained is not None and service_payload(packaged_app, release) != retained:
                raise RuntimeError("Final tar.gz changed the retained service payload")
    else:
        run("/usr/bin/tar", "-p", "-c", "-z", "-f", ota_archive, "-C", stage, app.name, env=tar_env)

    sums(app)
    image = stage / "dmg-root"
    image.mkdir()
    run("ditto", app, image / app.name)
    (image / "Applications").symlink_to("/Applications")
    dmg = stage / f"Morino-{VERSION}-macos-arm64.dmg"
    create_dmg(image, dmg)
    profile = os.environ.get("MORINO_NOTARY_PROFILE")
    if fingerprint:
        requirement = f'=certificate leaf = H"{fingerprint}"'
        run("codesign", "--force", *sign_args, "--sign", fingerprint, dmg)
        run("codesign", "--verify", "--strict", "-R", requirement, dmg)
        mount = stage / "dmg-mount"
        mount.mkdir()
        run("hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint", mount, dmg)
        try:
            contained_app = mount / app.name
            verify_layout(contained_app)
            for signed in (contained_app, *(contained_app / "Contents/MacOS" / name for name in BINARIES)):
                run("codesign", "--verify", "--strict", "-R", requirement, signed)
        finally:
            run("hdiutil", "detach", mount)
    elif release:
        run("codesign", "--force", "--timestamp", "--sign", signing_identity, dmg)
        verify_publisher(dmg, release)
        notarize(dmg, stage, release["MORINO_NOTARY_PROFILE"])
        verify_publisher(dmg, release)
        run(
            "spctl",
            "--assess",
            "--type",
            "open",
            "--context",
            "context:primary-signature",
            "--verbose=2",
            dmg,
        )
        mount = stage / "dmg-mount"
        mount.mkdir()
        run("hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint", mount, dmg)
        try:
            contained_app = mount / app.name
            verify_layout(contained_app)
            verify_publisher(contained_app, release, release["MORINO_BUNDLE_ID"])
            if retained is not None and service_payload(contained_app, release) != retained:
                raise RuntimeError("Final DMG changed the retained service payload")
            run("spctl", "--assess", "--type", "execute", "--verbose=2", contained_app)
        finally:
            run("hdiutil", "detach", mount)
    elif profile:
        if not signing_identity:
            raise RuntimeError("Notarization requires MORINO_SIGN_IDENTITY")
        run(
            "xcrun",
            "notarytool",
            "submit",
            dmg,
            "--keychain-profile",
            profile,
            "--wait",
        )
        run("xcrun", "stapler", "staple", dmg)
    return [dmg, ota_archive]


def linux(stage, binary, daemon, supervisor, *, identity=None):
    app = stage / "Morino.AppDir"
    lib = app / "usr/lib/morino-ui"
    lib.mkdir(parents=True)
    shutil.copy2(binary, lib / "morino-ui")
    shutil.copy2(daemon, lib / "morino-daemon")
    shutil.copy2(supervisor, lib / "morino-supervisor")
    for name in LINUX_BINARIES:
        (lib / name).chmod(0o755)
    bundle_id = bundle_ids.resolve_desktop_bundle_id()
    updater_version = identity or os.environ.get("MORINO_OTA_NIGHTLY_IDENTITY", "").strip() or VERSION
    write_updater_config(
        lib / "nsh-updater.json",
        bundle_id,
        updater_version,
        allow_minimal=True,
    )
    shutil.copytree(stage / "licenses", app / "usr/share/doc/morino-ui/licenses")
    (app / "usr/bin").mkdir()
    (app / "usr/bin/morino-ui").symlink_to("../lib/morino-ui/morino-ui")
    desktop = (
        "[Desktop Entry]\nType=Application\nName=Morino\nExec=morino-ui\n"
        "Icon=morino\nCategories=Development;\nTerminal=false\n"
    )
    (app / "morino.desktop").write_text(desktop)
    shutil.copy2(ROOT / "assets/icons/brand/morino.svg", app / "morino.svg")
    for folder, name, text in [
        ("applications", "morino.desktop", desktop),
        ("icons/hicolor/scalable/apps", "morino.svg", (app / "morino.svg").read_text()),
    ]:
        dest = app / "usr/share" / folder
        dest.mkdir(parents=True)
        (dest / name).write_text(text)
    (app / "AppRun").write_text(
        '#!/bin/sh\nHERE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)\n'
        'exec "$HERE/usr/lib/morino-ui/morino-ui" "$@"\n'
    )
    (app / "AppRun").chmod(0o755)
    sums(app)

    tar_archive = stage / f"Morino-{VERSION}-linux-x86_64.tar.gz"
    with tempfile.TemporaryDirectory(prefix="linux-tar-", dir=stage) as tmp:
        root_dir = Path(tmp) / "Morino"
        root_dir.mkdir()
        for name in LINUX_BINARIES:
            dst = root_dir / name
            shutil.copy2(lib / name, dst)
            dst.chmod(0o755)
        if (lib / "nsh-updater.json").is_file():
            shutil.copy2(lib / "nsh-updater.json", root_dir / "nsh-updater.json")
        shutil.copytree(stage / "licenses", root_dir / "licenses")
        with tarfile.open(tar_archive, "w:gz") as archive:
            archive.add(root_dir, arcname="Morino")

    linked = "\n".join(run("ldd", lib / name) for name in LINUX_BINARIES)
    (stage / "ldd.txt").write_text(linked)
    if "not found" in linked:
        raise RuntimeError("Missing shared libraries; inspect ldd.txt")
    context = stage / "dependency-context"
    package_dir = Path("debian/morino-ui")
    debroot = context / package_dir
    shutil.copytree(app / "usr", debroot / "usr", symlinks=True)
    (debroot / "DEBIAN").mkdir()
    (context / "debian/control").write_text(
        "Source: morino-ui\n\nPackage: morino-ui\nArchitecture: any\n"
    )
    deb_lib = package_dir / lib.relative_to(app)
    deps = run(
        "dpkg-shlibdeps",
        "-O",
        *(f"-e{deb_lib / name}" for name in LINUX_BINARIES),
        cwd=context,
    )
    if "shlibs:Depends=" not in deps:
        raise RuntimeError("No Debian shared library dependencies discovered")
    (debroot / "DEBIAN/control").write_text(
        f"Package: morino-ui\nVersion: {VERSION}\nArchitecture: amd64\n"
        "Maintainer: Morino contributors\nDescription: Morino native desktop UI\n"
        "Depends: "
        + "libvulkan1, libegl1, libwayland-client0, "
        + "libxkbcommon-x11-0, libfontconfig1, "
        + deps.split("shlibs:Depends=")[1].strip()
        + "\n"
    )
    deb = stage / f"Morino-{VERSION}-linux-x86_64.deb"
    run("dpkg-deb", "--root-owner-group", "--build", debroot, deb)
    # Numbered upstream releases keep the SHA-256 pins meaningful across CI runs.
    tool = download(
        "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage",
        "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0",
        "appimagetool",
    )
    engine = download(
        "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64",
        "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d",
        "runtime-x86_64",
    )
    tool.chmod(0o755)
    image = stage / f"Morino-{VERSION}-linux-x86_64.AppImage"
    run(
        tool,
        "--appimage-extract-and-run",
        "--runtime-file",
        engine,
        "--no-appstream",
        app,
        image,
        env=dict(os.environ, ARCH="x86_64"),
    )
    return [deb, image, tar_archive]


def verify_layout(root):
    root = root.resolve()
    mac_bundle = root.suffix == ".app"
    mac_executables = root / "Contents/MacOS"
    mac_binaries = {mac_executables / name for name in BINARIES}
    native_payload_suffixes = {
        ".a", ".aar", ".apk", ".app", ".dylib", ".framework", ".ipa", ".so", ".xcframework",
    }
    for p in root.rglob("*"):
        if p.name in {"node_modules", "runtime", "auth.json", "sessions"}:
            raise RuntimeError(f"Forbidden payload: {p}")
        if p.is_symlink() and not p.resolve().is_relative_to(root):
            raise RuntimeError(f"Escaping symlink: {p}")
        if mac_bundle and p not in mac_binaries and (
            p.parent == mac_executables
            or p.suffix.lower() in native_payload_suffixes
            or (p.is_file() and os.access(p, os.X_OK))
        ):
            raise RuntimeError(f"Unexpected macOS bundle binary payload: {p}")
    if mac_bundle:
        executables = mac_executables
        with (root / "Contents/Info.plist").open("rb") as info:
            if plistlib.load(info).get("CFBundleExecutable") != BINARIES[0]:
                raise RuntimeError("Unexpected macOS bundle executable")
        names = BINARIES
    else:
        executables = root / "usr/lib/morino-ui"
        names = LINUX_BINARIES
    for name in names:
        binary = executables / name
        if not binary.is_file() or not os.access(binary, os.X_OK):
            raise RuntimeError(f"Missing executable: {binary}")
    print(f"Morino-only layout passed: {root}", flush=True)


def build_binaries(*, client_only=False, env=None):
    """Build Cargo executables not produced by `nsh package` (or Linux client + companions)."""
    env = os.environ.copy() if env is None else dict(env)
    is_darwin = platform.system() == "Darwin"
    if is_darwin:
        if client_only:
            return ()
        packages = ["morino-daemon", "morino-supervisor"]
        names = list(SERVICE_BINARIES)
        extra_flags = []
    else:
        packages = ["morino-client", "morino-daemon", "morino-supervisor"]
        names = ["morino", "morino-daemon", "morino-supervisor"]
        extra_flags = []

    messages = run(
        "cargo", "build", "--profile", "dist", "--locked",
        *extra_flags,
        *(arg for package in packages for arg in ("-p", package)),
        *(arg for name in names for arg in ("--bin", name)),
        "--message-format=json",
        cwd=ROOT,
        env=env,
    )
    artifacts = {name: [] for name in names}
    for line in messages.splitlines():
        message = json.loads(line)
        target = message.get("target", {})
        name = target.get("name")
        if (
            message.get("reason") == "compiler-artifact"
            and name in artifacts
            and "bin" in target.get("kind", [])
            and message.get("executable")
        ):
            artifacts[name].append(Path(message["executable"]))
    for name, paths in artifacts.items():
        if len(paths) != 1 or not paths[0].is_file():
            raise RuntimeError(f"Cargo did not report exactly one current Morino executable: {name}")
    return tuple(artifacts[name][0] for name in names)


def nightly_identity(commit, *, requested=False):
    supplied = os.environ.get("MORINO_OTA_NIGHTLY_IDENTITY")
    if supplied:
        return supplied
    if requested or os.environ.get("MORINO_OTA_NIGHTLY_BUILD"):
        stamp = datetime.now(timezone.utc).strftime("%Y%m%d%H%M")
        return f"{VERSION}-nightly.{stamp}"
    return None


def build_prebuilt(output_dir: Path):
    """Compile a channel-agnostic, unsigned prebuilt bundle directory."""
    output_dir = output_dir.resolve()
    if output_dir.exists():
        raise RuntimeError(f"Prebuilt output already exists: {output_dir}")
    native_info = {
        ("Darwin", "arm64"): ("darwin-arm64", "aarch64-apple-darwin"),
        ("Linux", "x86_64"): ("linux-x64", "x86_64-unknown-linux-gnu"),
    }.get((platform.system(), platform.machine()))
    if native_info is None:
        raise RuntimeError(f"Unsupported prebuilt host: {platform.system()} {platform.machine()}")
    native, triple = native_info
    clean_env = prebuilt.clean_build_env()
    output_dir.mkdir(parents=True, exist_ok=False)
    bin_dir = output_dir / "bin"
    bin_dir.mkdir()
    components: dict[str, dict[str, str]] = {}

    if native == "darwin-arm64":
        daemon_src, supervisor_src = build_binaries(env=clean_env)
        for comp_name, src in (("daemon", daemon_src), ("supervisor", supervisor_src)):
            dst = bin_dir / src.name
            shutil.copy2(src, dst)
            dst.chmod(0o755)
            components[comp_name] = {
                "kind": "file",
                "path": dst.relative_to(output_dir).as_posix(),
                "sha256": prebuilt.sha256_file(dst),
            }
        nsh_stage = output_dir / "_nsh-stage"
        nsh_stage.mkdir()
        try:
            nsh_env = dict(clean_env)
            nsh_env.setdefault("CARGO_TARGET_DIR", str(ROOT / "target"))
            nsh_env.setdefault("CARGO_PROFILE_RUNNER_LTO", "thin")
            nsh_env.setdefault("CARGO_PROFILE_RUNNER_CODEGEN_UNITS", "4")
            nsh_env.pop("MORINO_OTA_NIGHTLY_IDENTITY", None)
            nsh_env["NSH_RUSTC_CACHE"] = "0"
            with release_tsx_catalog_scope(ROOT):
                run(
                    find_nsh(),
                    "package",
                    "--target",
                    "macos",
                    ROOT / "apps/morino-client",
                    "--out",
                    nsh_stage,
                    "--id",
                    DEFAULT_BUNDLE_ID,
                    "--app-version",
                    VERSION,
                    env=nsh_env,
                )
            built_app = nsh_stage / "Morino.app"
            if not built_app.is_dir():
                raise RuntimeError("nsh package did not produce Morino.app")
            app_dir = output_dir / "app"
            app_dir.mkdir()
            app_dest = app_dir / "Morino.app"
            shutil.move(str(built_app), str(app_dest))
            apple_icons.install_macos_icon(app_dest, run_cmd=run)
            configure_macos_plist(app_dest, bundle_id=DEFAULT_BUNDLE_ID, app_version=VERSION)
            if not (app_dest / "Contents/MacOS/Morino").is_file():
                raise RuntimeError("nsh package did not emit Contents/MacOS/Morino")
            components["macos_app"] = {
                "kind": "tree",
                "path": app_dest.relative_to(output_dir).as_posix(),
                "sha256": prebuilt.tree_digest(app_dest),
            }
            entitlements = nsh_stage / "Morino.entitlements"
            if entitlements.is_file():
                ent_dest = app_dir / "Morino.entitlements"
                shutil.move(str(entitlements), str(ent_dest))
                components["entitlements"] = {
                    "kind": "file",
                    "path": ent_dest.relative_to(output_dir).as_posix(),
                    "sha256": prebuilt.sha256_file(ent_dest),
                }
        finally:
            shutil.rmtree(nsh_stage, ignore_errors=True)
    else:
        client_src, daemon_src, supervisor_src = build_binaries(env=clean_env)
        for comp_name, src in (
            ("client", client_src),
            ("daemon", daemon_src),
            ("supervisor", supervisor_src),
        ):
            dst = bin_dir / src.name
            shutil.copy2(src, dst)
            dst.chmod(0o755)
            components[comp_name] = {
                "kind": "file",
                "path": dst.relative_to(output_dir).as_posix(),
                "sha256": prebuilt.sha256_file(dst),
            }

    collect_notices(output_dir, native)
    components["licenses"] = {
        "kind": "tree",
        "path": "licenses",
        "sha256": prebuilt.tree_digest(output_dir / "licenses"),
    }
    return prebuilt.write_manifest(
        output_dir,
        target=native,
        triple=triple,
        version=VERSION,
        source_commit=run("git", "rev-parse", "HEAD", cwd=ROOT),
        source_dirty=bool(run("git", "status", "--porcelain", cwd=ROOT)),
        cargo_lock_sha256=prebuilt.sha256_file(ROOT / "Cargo.lock"),
        rustc=run("rustc", "--version"),
        components=components,
    )


def assemble_unsigned_macos(args, stage):
    """Assemble a channel-configured unsigned macOS .app archive for remote signing."""
    manifest = prebuilt.load_and_verify_manifest(
        Path(args.prebuilt_dir),
        expected_target="darwin-arm64",
        required_components=("macos_app", "daemon", "supervisor", "licenses"),
    )
    resolved = manifest["resolved"]
    commit = manifest["source_commit"]
    bundle_id = bundle_ids.resolve_desktop_bundle_id()
    identity = nightly_identity(commit, requested=args.nightly)
    updater_version = identity or VERSION

    stage.mkdir(parents=True, exist_ok=False)
    shutil.copytree(resolved["licenses"], stage / "licenses")
    app = stage / "Morino.app"
    shutil.copytree(resolved["macos_app"], app, symlinks=True)
    members = [app.name]
    entitlements_src = resolved.get("entitlements")
    if entitlements_src is not None and Path(entitlements_src).is_file():
        entitlements_dest = stage / "Morino.entitlements"
        shutil.copy2(entitlements_src, entitlements_dest)
        members.append(entitlements_dest.name)

    configure_macos_plist(app, bundle_id=bundle_id, app_version=VERSION)
    configure_macos_nsh_app_json(app, bundle_id=bundle_id, app_version=VERSION)
    c = app / "Contents"
    licenses_dest = c / "Resources/licenses"
    if not licenses_dest.exists():
        shutil.copytree(stage / "licenses", licenses_dest)
    shutil.copy2(resolved["daemon"], c / "MacOS" / SERVICE_BINARIES[0])
    shutil.copy2(resolved["supervisor"], c / "MacOS" / SERVICE_BINARIES[1])
    for name in BINARIES:
        executable = c / "MacOS" / name
        if executable.exists():
            executable.chmod(0o755)
    write_updater_config(app, bundle_id, updater_version)
    verify_macos_ota_identity(app, bundle_id)
    verify_layout(app)

    archive = stage / f"Morino-{VERSION}-macos-arm64-unsigned-app.tar.gz"
    tar_env = dict(os.environ, COPYFILE_DISABLE="1")
    run("/usr/bin/tar", "-p", "-c", "-z", "-f", archive, "-C", stage, *members, env=tar_env)
    archive_sha = sha(archive)
    (stage / "SHA256SUMS").write_text(f"{archive_sha}  {archive.name}\n")
    provenance = {
        "source_commit": commit,
        "source_dirty": manifest["source_dirty"],
        "rust": manifest["rustc"],
        "target": "darwin-arm64",
        "cargo_lock_sha256": manifest["cargo_lock_sha256"],
        "payload": "Morino client, daemon and local supervisor only; user-managed Node/Pi/plugins",
        "assembled_from_prebuilt": True,
        "prebuilt_manifest_sha256": manifest["manifest_sha256"],
        "ota_transport": "public-github",
        "bundle_id": bundle_id,
        "version": VERSION,
        "updater_version": updater_version,
        "unsigned_archive": archive.name,
        "unsigned_sha256": archive_sha,
    }
    if identity:
        provenance["nightly_identity"] = identity
    if nightly := os.environ.get("MORINO_OTA_NIGHTLY_BUILD"):
        provenance["nightly_build"] = int(nightly)
    js(stage / "unsigned-provenance.json", provenance)
    print(str(archive))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verify", type=Path)
    parser.add_argument(
        "--nightly",
        action="store_true",
        help="Display a UTC timestamp in the built App's Nightly version",
    )
    parser.add_argument(
        "--output-dir", type=Path,
        help="Internal build output parent (a fresh platform subdirectory is required)",
    )
    parser.add_argument(
        "--formal-release",
        action="store_true",
        help="Require macOS Developer ID, expected publisher and notarization",
    )
    parser.add_argument(
        "--client-only-from", type=Path, metavar="MORINO.APP",
        help="Preserve the exact signed service executables from this formal predecessor app",
    )
    parser.add_argument(
        "--build-prebuilt", type=Path, metavar="DIR",
        help="Build a channel-agnostic unsigned prebuilt payload into DIR",
    )
    parser.add_argument(
        "--prebuilt-dir", type=Path, metavar="DIR",
        help="Assemble (and sign/notarize) from a verified prebuilt payload in DIR",
    )
    parser.add_argument(
        "--assemble-unsigned",
        action="store_true",
        help="Assemble channel-configured unsigned macOS .app archive from --prebuilt-dir for remote signing",
    )
    args = parser.parse_args()
    if args.build_prebuilt and (
        args.prebuilt_dir
        or args.formal_release
        or args.client_only_from
        or args.verify
        or args.output_dir
        or args.assemble_unsigned
    ):
        parser.error("--build-prebuilt cannot be combined with assembly or release flags")
    if args.build_prebuilt:
        manifest_path = build_prebuilt(args.build_prebuilt)
        print(manifest_path)
        return
    if args.assemble_unsigned:
        if (
            not args.prebuilt_dir
            or args.formal_release
            or args.client_only_from
            or args.verify
            or platform.system() != "Darwin"
            or platform.machine() != "arm64"
        ):
            parser.error(
                "--assemble-unsigned requires --prebuilt-dir on native macOS arm64 "
                "and cannot be combined with --formal-release, --client-only-from, or --verify"
            )
        stage = Path(args.output_dir or OUT) / "darwin-arm64"
        if stage.exists():
            parser.error(f"Output already exists: {stage}; use a fresh --output-dir")
        assemble_unsigned_macos(args, stage)
        return
    if args.client_only_from and not args.formal_release:
        parser.error("--client-only-from requires --formal-release")
    if args.formal_release and (
        args.verify or args.output_dir or platform.system() != "Darwin" or platform.machine() != "arm64"
    ):
        parser.error("--formal-release requires a native macOS arm64 build")
    release = release_config() if args.formal_release else None
    if args.verify:
        verify_layout(args.verify)
        return
    native = {("Darwin", "arm64"): "darwin-arm64", ("Linux", "x86_64"): "linux-x64"}[
        (platform.system(), platform.machine())
    ]
    stage = Path(args.output_dir or OUT) / native
    if stage.exists():
        parser.error(f"Output already exists: {stage}; use a fresh --output-dir")
    package(args, release, native, stage)


def package(args, release, native, stage):
    manifest = None
    prebuilt_app = None
    prebuilt_entitlements = None
    prebuilt_dir = getattr(args, "prebuilt_dir", None)
    if prebuilt_dir is not None:
        if native == "darwin-arm64":
            required = (
                ("macos_app", "licenses")
                if args.client_only_from
                else ("macos_app", "daemon", "supervisor", "licenses")
            )
        else:
            required = ("client", "daemon", "supervisor", "licenses")
        manifest = prebuilt.load_and_verify_manifest(
            Path(prebuilt_dir),
            expected_target=native,
            required_components=required,
        )
        resolved = manifest["resolved"]
        commit = manifest["source_commit"]
        identity = nightly_identity(commit, requested=args.nightly)
        if identity:
            os.environ["MORINO_OTA_NIGHTLY_IDENTITY"] = identity
        stage.mkdir(parents=True, exist_ok=False)
        shutil.copytree(resolved["licenses"], stage / "licenses")
        if native == "darwin-arm64":
            prebuilt_app = resolved["macos_app"]
            prebuilt_entitlements = resolved.get("entitlements")
            if args.client_only_from:
                daemon = supervisor = None
            else:
                daemon = resolved["daemon"]
                supervisor = resolved["supervisor"]
        else:
            binary = resolved["client"]
            daemon = resolved["daemon"]
            supervisor = resolved["supervisor"]
        provenance = {
            "source_commit": commit,
            "source_dirty": manifest["source_dirty"],
            "rust": manifest["rustc"],
            "target": native,
            "cargo_lock_sha256": manifest["cargo_lock_sha256"],
            "payload": "Morino client, daemon and local supervisor only; user-managed Node/Pi/plugins",
            "assembled_from_prebuilt": True,
            "prebuilt_manifest_sha256": manifest["manifest_sha256"],
        }
    else:
        commit = run("git", "rev-parse", "HEAD", cwd=ROOT)
        identity = nightly_identity(commit, requested=args.nightly)
        if identity:
            os.environ["MORINO_OTA_NIGHTLY_IDENTITY"] = identity
        stage.mkdir(parents=True, exist_ok=False)
        if native == "darwin-arm64":
            built = build_binaries(
                client_only=bool(args.client_only_from),
            )
            if args.client_only_from:
                daemon = supervisor = None
            else:
                daemon, supervisor = built
        else:
            binary, daemon, supervisor = build_binaries()

        provenance = {
            "source_commit": commit,
            "source_dirty": bool(run("git", "status", "--porcelain", cwd=ROOT)),
            "rust": run("rustc", "--version"),
            "target": native,
            "cargo_lock_sha256": sha(ROOT / "Cargo.lock"),
            "payload": "Morino client, daemon and local supervisor only; user-managed Node/Pi/plugins",
        }
        collect_notices(stage, native)
    if identity:
        provenance["nightly_identity"] = identity
    if native == "darwin-arm64":
        provenance["ota_transport"] = "public-github"
    if native == "darwin-arm64" and (fingerprint := os.environ.get("MORINO_SELF_SIGNED_FINGERPRINT")):
        provenance["self_signed_fingerprint"] = fingerprint
    if native == "darwin-arm64" and (nightly := os.environ.get("MORINO_OTA_NIGHTLY_BUILD")):
        provenance["nightly_build"] = int(nightly)
    artifacts = (
        macos(
            stage,
            daemon,
            supervisor,
            release,
            client_only_from=args.client_only_from,
            identity=identity,
            prebuilt_app=prebuilt_app,
            prebuilt_entitlements=prebuilt_entitlements,
        )
        if native == "darwin-arm64"
        else linux(stage, binary, daemon, supervisor, identity=identity)
    )
    verify_layout(stage / ("Morino.app" if native == "darwin-arm64" else "Morino.AppDir"))
    (stage / "SHA256SUMS").write_text(
        "".join(f"{sha(p)}  {p.name}\n" for p in artifacts)
    )
    if release:
        provenance.update(
            {
                "mode": "formal-release",
                "team_id": release["MORINO_EXPECTED_TEAM_ID"],
                "bundle_id": release["MORINO_BUNDLE_ID"],
                "artifacts": {p.name: sha(p) for p in artifacts},
            }
        )
    if args.client_only_from:
        provenance["retained_service_payload"] = service_payload(stage / "Morino.app", release)
    js(stage / "build-provenance.json", provenance)
    print("\n".join(str(p) for p in artifacts))


if __name__ == "__main__":
    main()
