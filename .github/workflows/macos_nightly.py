"""Build and verify macOS Nightlies using nsh-updater manifests from CI."""

import base64
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile


REPO = "TexasOct/Morino"
STAGE = Path("target/distribution/morino-only/darwin-arm64")
CONTEXT = b"nsh-updater-manifest\0"
PUBLIC_DER_PREFIX = bytes.fromhex("302a300506032b6570032100")
NIGHTLY_TAG = re.compile(r"nightly-([0-9]{12})-([0-9a-f]{12})(?:-([1-9][0-9]*))?")


def run(*args):
    return subprocess.check_output([str(arg) for arg in args])


def gh(*args):
    return run("gh", *args)


def api(path):
    return json.loads(gh("api", f"repos/{REPO}/{path}"))


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def download(tag, name, root):
    gh("release", "download", tag, "--repo", REPO, "--pattern", name, "--dir", root)
    return root / name


def signed_keys():
    keys = [
        base64.b64decode(key.strip(), validate=True)
        for key in os.environ["MORINO_OTA_PUBLIC_KEYS"].split(",")
        if key.strip()
    ]
    require(
        1 <= len(keys) <= 2 and all(len(key) == 32 for key in keys),
        "Set MORINO_OTA_PUBLIC_KEYS to the pinned Ed25519 public key(s)",
    )
    return keys


def openssl():
    if sys.platform != "darwin":
        return "openssl"
    return Path(run("brew", "--prefix", "openssl@3").decode().strip()) / "bin/openssl"


def verify_manifest(root, raw, signature):
    framed = root / "framed"
    framed.write_bytes(CONTEXT + raw)
    detached = root / "signature.bin"
    detached.write_bytes(base64.b64decode(signature.strip(), validate=True))
    public = root / "public.der"
    for key in signed_keys():
        public.write_bytes(PUBLIC_DER_PREFIX + key)
        if (
            subprocess.run(
                [
                    openssl(),
                    "pkeyutl",
                    "-verify",
                    "-pubin",
                    "-keyform",
                    "DER",
                    "-inkey",
                    public,
                    "-rawin",
                    "-in",
                    framed,
                    "-sigfile",
                    detached,
                ],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            ).returncode
            == 0
        ):
            return json.loads(raw)
    raise SystemExit("Manifest signature is not pinned in installer builds")


def newest_package():
    releases = []
    for release in api("releases?per_page=30"):
        match = NIGHTLY_TAG.fullmatch(release["tag_name"])
        if release["draft"] or not release["prerelease"] or not match:
            continue
        names = {asset["name"] for asset in release["assets"]}
        if {"latest.json", "latest.json.sig"}.issubset(names):
            stamp, commit, build = match.groups()
            releases.append(((stamp, int(build or "0"), commit), release["tag_name"]))
    return max(releases)[1] if releases else None


def previous_tag(manifest):
    url = manifest["platforms"]["macos-aarch64"]["url"]
    prefix = f"https://github.com/{REPO}/releases/download/"
    require(url.startswith(prefix), "Invalid predecessor download URL")
    tag = url.removeprefix(prefix).split("/", 1)[0]
    require(
        NIGHTLY_TAG.fullmatch(tag) is not None,
        "Invalid predecessor Nightly release tag",
    )
    return tag


def predecessor(root):
    package_tag = newest_package()
    require(package_tag is not None, "No published Nightly package exists")
    raw = download(package_tag, "latest.json", root).read_bytes()
    detached = download(package_tag, "latest.json.sig", root).read_bytes()
    manifest = verify_manifest(root, raw, detached)
    require(
        previous_tag(manifest) == package_tag,
        "The signed manifest identifies a different release",
    )
    return manifest


FORMAL_NOTARY_EVIDENCE = {
    "notary-submit.json",
    "notary-log.json",
    "notary-app-submit.json",
    "notary-app-log.json",
}


def is_internal_release(tag):
    release = api(f"releases/tags/{tag}")
    require(not release["draft"], "Predecessor release must not be a draft")
    names = {asset["name"] for asset in release["assets"]}
    legacy_internal = any(
        re.fullmatch(
            r"(?:Morino|Octarium)-[A-Za-z0-9.+-]+-macos-arm64(?:-appkit)?-(unsigned|self-signed)\.dmg",
            name,
        )
        is not None
        for name in names
    )
    return legacy_internal or not FORMAL_NOTARY_EVIDENCE.issubset(names)


def is_internal_build(manifest):
    return is_internal_release(previous_tag(manifest))


def has_nsh_macos_archive(assets):
    return any(
        re.fullmatch(r"Morino-[A-Za-z0-9.+-]+-macos-aarch64\.tar\.gz", asset["name"])
        is not None
        for asset in assets
    )


def select():
    package_tag = newest_package()
    if not package_tag:
        return
    release = api(f"releases/tags/{package_tag}")
    if not has_nsh_macos_archive(release.get("assets", [])):
        return
    with tempfile.TemporaryDirectory() as work:
        manifest = predecessor(Path(work))
        if not is_internal_build(manifest):
            print(previous_tag(manifest))


def build():
    command = [
        sys.executable,
        "packaging/distribute.py",
        "--formal-release",
    ]
    prebuilt_dir = os.environ.get("MORINO_PREBUILT_DIR", "").strip()
    if prebuilt_dir:
        command.extend(["--prebuilt-dir", prebuilt_dir])
    tag = os.environ["MORINO_OTA_PREDECESSOR"]
    if not tag:
        subprocess.run(command, check=True)
        return
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        manifest = predecessor(root)
        require(previous_tag(manifest) == tag, "The predecessor changed before packaging")
        require(
            manifest["id"] == os.environ["MORINO_BUNDLE_ID"],
            "Predecessor bundle identifier changed",
        )
        release = api(f"releases/tags/{tag}")
        dmg_assets = [
            a
            for a in release["assets"]
            if re.fullmatch(
                r"Morino-[A-Za-z0-9.+-]+-macos-arm64(?:-appkit)?(?:-signed)?\.dmg",
                a["name"],
            )
        ]
        require(len(dmg_assets) == 1, "The predecessor must include a formal macOS DMG")
        image = download(tag, dmg_assets[0]["name"], root)
        mount = root / "mounted"
        mount.mkdir()
        run("hdiutil", "attach", "-readonly", "-nobrowse", "-noautoopen", "-mountpoint", mount, image)
        try:
            subprocess.run([*command, "--client-only-from", mount / "Morino.app"], check=True)
        finally:
            run("hdiutil", "detach", mount)


def verify_draft(tag, files):
    release = json.loads(gh("release", "view", tag, "--repo", REPO, "--json", "isDraft,assets"))
    require(release["isDraft"], "Expected a draft release")
    assets = {asset["name"]: asset for asset in release["assets"]}
    for path in files:
        item = assets[path.name]
        require(
            item["size"] == path.stat().st_size
            and item["digest"] == f"sha256:{sha(path)}",
            f"Uploaded asset differs from {path.name}",
        )


if __name__ == "__main__":
    {"select": select, "build": build}[sys.argv[1]]()
