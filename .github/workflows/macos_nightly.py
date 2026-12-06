"""Build and publish private, client-only macOS Nightlies from CI."""

import base64
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile


REPO = "TexasOct/Octarium"
POINTER = "ota-macos-direct-nightly"
STAGE = Path("target/distribution/octarium-only/darwin-arm64")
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
    keys = [base64.b64decode(key.strip(), validate=True)
            for key in os.environ["OCTARIUM_OTA_PUBLIC_KEYS"].split(",")]
    require(1 <= len(keys) <= 2 and all(len(key) == 32 for key in keys),
            "Set OCTARIUM_INTERNAL_OTA_PUBLIC_KEYS to the pinned Ed25519 public key(s)")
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
        if subprocess.run([openssl(), "pkeyutl", "-verify", "-pubin", "-keyform", "DER",
                           "-inkey", public, "-rawin", "-in", framed, "-sigfile", detached],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0:
            return json.loads(raw)
    raise SystemExit("Nightly manifest signature is not pinned in installer builds")


def newest_package():
    releases = []
    for release in api("releases?per_page=30"):
        match = NIGHTLY_TAG.fullmatch(release["tag_name"])
        if release["draft"] or not release["prerelease"] or not match:
            continue
        if any(asset["name"] in ("latest.json", "latest.json.sig") for asset in release["assets"]):
            stamp, commit, build = match.groups()
            releases.append(((stamp, int(build or "0"), commit), release["tag_name"]))
    return max(releases)[1] if releases else None

def require_earlier(sequence):
    require(type(sequence) is int and 0 < sequence < int(os.environ["OCTARIUM_OTA_NIGHTLY_BUILD"]),
            "The current Nightly must precede this CI run")

def predecessor(root):
    package_tag = newest_package()
    if package_tag:
        sequence = None
        tag = package_tag
    else:
        sequence = json.loads(download(POINTER, "channel.json", root).read_bytes())["sequence"]
        require_earlier(sequence)
        tag = f"ota-macos-nightly-{sequence}"
    raw = download(tag, "latest.json", root).read_bytes()
    detached = download(tag, "latest.json.sig", root).read_bytes()
    manifest = verify_manifest(root, raw, detached)
    meta = manifest["octarium"]
    require_earlier(meta["sequence"])
    require(meta["channel"] == "macos-direct/nightly", "The signed manifest has the wrong channel")
    if package_tag:
        require(previous_tag(manifest) == package_tag, "The signed manifest identifies a different release")
    else:
        require(meta["sequence"] == sequence, "The signed manifest does not match the Nightly pointer")
    require(not meta.get("withdrawn", False), "The current Nightly has been withdrawn")
    return manifest


def previous_tag(manifest):
    url = manifest["octarium"]["manual_url"]
    prefix = f"https://github.com/{REPO}/releases/tag/"
    tag = url.removeprefix(prefix)
    require(url.startswith(prefix) and re.fullmatch(r"nightly-[A-Za-z0-9-]+", tag),
            "Invalid predecessor release URL")
    return tag


def release_file(tag, asset_id):
    release = api(f"releases/tags/{tag}")
    assets = [a for a in release["assets"] if a["id"] == asset_id]
    require(not release["draft"] and len(assets) == 1, "Predecessor DMG asset is unavailable")
    return assets[0]["name"]


def predecessor_artifact(manifest):
    artifact = manifest["platforms"]["macos-aarch64"]
    prefix = f"https://api.github.com/repos/{REPO}/releases/assets/"
    url = artifact["url"]
    asset_id = url.removeprefix(prefix)
    require(url.startswith(prefix) and re.fullmatch(r"[1-9][0-9]*", asset_id),
            "Invalid predecessor asset URL")
    return artifact, release_file(previous_tag(manifest), int(asset_id))


def is_internal_build(manifest):
    _, name = predecessor_artifact(manifest)
    return re.fullmatch(r"Octarium-[A-Za-z0-9.+-]+-macos-arm64-appkit-(unsigned|self-signed)\.dmg", name) is not None


def manual():
    return os.environ.get("OCTARIUM_NIGHTLY_MANUAL_INSTALL") in ("1", "true")


def select():
    if not newest_package() and not any(
        release["tag_name"] == POINTER and not release["draft"]
        for release in api("releases?per_page=30")
    ):
        return
    with tempfile.TemporaryDirectory() as work:
        manifest = predecessor(Path(work))
        if is_internal_build(manifest) == manual():
            print(previous_tag(manifest))


def build():
    command = [sys.executable, "packaging/distribute.py", "--client-host", "appkit"]
    if not manual():
        command.insert(2, "--formal-release")
    tag = os.environ["OCTARIUM_OTA_PREDECESSOR"]
    if not tag:
        subprocess.run(command, check=True)
        return
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        manifest = predecessor(root)
        require(previous_tag(manifest) == tag, "The predecessor changed before packaging")
        require(manifest["id"] == os.environ["OCTARIUM_BUNDLE_ID"], "Predecessor bundle identifier changed")
        artifact, name = predecessor_artifact(manifest)
        mode = "self-signed" if manual() else "signed"
        require(re.fullmatch(rf"Octarium-[A-Za-z0-9.+-]+-macos-arm64-appkit-{mode}\.dmg", name),
                "The predecessor must match this channel's signing mode")
        image = download(tag, name, root)
        require(image.stat().st_size == artifact["size"] and sha(image) == artifact["sha256"],
                "Predecessor DMG hash differs from the signed manifest")
        mount = root / "mounted"
        mount.mkdir()
        run("hdiutil", "attach", "-readonly", "-nobrowse", "-noautoopen", "-mountpoint", mount, image)
        try:
            subprocess.run([*command, "--client-only-from", mount / "Octarium.app"], check=True)
        finally:
            run("hdiutil", "detach", mount)


def verify_draft(tag, files):
    release = json.loads(gh("release", "view", tag, "--repo", REPO, "--json", "isDraft,assets"))
    require(release["isDraft"], "Expected a draft release")
    assets = {asset["name"]: asset for asset in release["assets"]}
    for path in files:
        item = assets[path.name]
        require(item["size"] == path.stat().st_size and item["digest"] == f"sha256:{sha(path)}",
                f"Uploaded asset differs from {path.name}")

def draft_asset_id(tag, name):
    drafts = [item for item in api("releases?per_page=30") if item["tag_name"] == tag and item["draft"]]
    require(len(drafts) == 1, "Expected exactly one draft for the Nightly tag")
    assets = [asset["id"] for asset in drafts[0]["assets"] if asset["name"] == name]
    require(len(assets) == 1, "Expected exactly one DMG in the Nightly draft")
    return assets[0]


if __name__ == "__main__":
    {"select": select, "build": build}[sys.argv[1]]()
