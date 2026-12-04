"""Build and publish private, client-only macOS Nightlies from CI."""

import base64
from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib


REPO = "TexasOct/Octarium"
POINTER = "ota-macos-direct-nightly"
STAGE = Path("target/distribution/octarium-only/darwin-arm64")
CONTEXT = b"nsh-updater-manifest\0"
PUBLIC_DER_PREFIX = bytes.fromhex("302a300506032b6570032100")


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


def predecessor(root):
    sequence = json.loads(download(POINTER, "channel.json", root).read_bytes())["sequence"]
    require(type(sequence) is int and 0 < sequence < int(os.environ["OCTARIUM_OTA_NIGHTLY_BUILD"]),
            "The current Nightly must precede this CI run")
    tag = f"ota-macos-nightly-{sequence}"
    raw = download(tag, "latest.json", root).read_bytes()
    detached = download(tag, "latest.json.sig", root).read_bytes()
    manifest = verify_manifest(root, raw, detached)
    meta = manifest["octarium"]
    require(meta["sequence"] == sequence and meta["channel"] == "macos-direct/nightly",
            "The signed manifest does not match the Nightly pointer")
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
    return re.fullmatch(r"Octarium-[A-Za-z0-9.+-]+-macos-arm64-appkit-unsigned\.dmg", name) is not None


def preflight():
    require(os.environ["GITHUB_REPOSITORY"] == REPO, "Unexpected publishing repository")
    require(json.loads(gh("api", f"repos/{REPO}"))["private"], "Nightly repository must be private")
    for name in ("OCTARIUM_SIGN_IDENTITY", "OCTARIUM_EXPECTED_TEAM_ID", "OCTARIUM_BUNDLE_ID"):
        require(bool(os.environ.get(name)), f"Configure {name} in the macos-nightly-release environment")
    signed_keys()
    with tempfile.TemporaryDirectory() as work:
        manifest = predecessor(Path(work))
        tag = os.environ["OCTARIUM_OTA_PREDECESSOR"]
        if tag:
            require(tag == previous_tag(manifest) and manifest["id"] == os.environ["OCTARIUM_BUNDLE_ID"],
                    "Use the currently published signed Nightly as predecessor")
        else:
            require(is_internal_build(manifest),
                    "Provide the currently published signed Nightly as predecessor")


def build():
    command = [sys.executable, "packaging/distribute.py", "--formal-release", "--client-host", "appkit"]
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
        require(re.fullmatch(r"Octarium-[A-Za-z0-9.+-]+-macos-arm64-appkit-signed\.dmg", name),
                "The predecessor must be a formal AppKit build")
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


def create_release(tag, title, files):
    gh("release", "create", tag, *files, "--repo", REPO, "--target", os.environ["GITHUB_SHA"],
       "--draft", "--prerelease", "--latest=false", "--title", title,
       "--notes", "Private macOS AppKit Nightly.")
    release = json.loads(gh("release", "view", tag, "--repo", REPO, "--json", "isDraft,assets"))
    require(release["isDraft"], "Expected a draft release")
    assets = {asset["name"]: asset for asset in release["assets"]}
    for path in files:
        item = assets[path.name]
        require(item["size"] == path.stat().st_size and item["digest"] == f"sha256:{sha(path)}",
                f"Uploaded asset differs from {path.name}")
    gh("release", "edit", tag, "--repo", REPO, "--draft=false", "--prerelease", "--latest=false")


def publish():
    number = int(os.environ["OCTARIUM_OTA_NIGHTLY_BUILD"])
    data = json.loads((STAGE / "build-provenance.json").read_bytes())
    commit = os.environ["GITHUB_SHA"]
    require(data["source_commit"] == commit and not data["source_dirty"]
            and data["client_host"] == "appkit" and data["nightly_build"] == number
            and data["mode"] == "formal-release", "Unexpected build provenance")
    require(bool(data.get("retained_service_payload")) == bool(os.environ["OCTARIUM_OTA_PREDECESSOR"]),
            "Missing predecessor verification")
    version = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["version"]
    image = STAGE / f"Octarium-{version}-macos-arm64-appkit-signed.dmg"
    require(sha(image) == data["artifacts"][image.name], "Package hash differs from the build record")
    now = datetime.now(timezone.utc)
    tag = f"nightly-{now:%Y%m%d%H%M}-{commit[:12]}-{number}"
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        previous = predecessor(root)
        tag_input = os.environ["OCTARIUM_OTA_PREDECESSOR"]
        require((previous_tag(previous) == tag_input) if tag_input else is_internal_build(previous),
                "The current signed Nightly changed before publication")
        key = root / "key.pem"
        with open(key, "xb", opener=lambda name, flags: os.open(name, flags, 0o600)) as stream:
            stream.write(os.environ.pop("OCTARIUM_NIGHTLY_MANIFEST_KEY").encode())
        public = run(openssl(), "pkey", "-in", key, "-pubout", "-outform", "DER")
        require(any(public == PUBLIC_DER_PREFIX + pin for pin in signed_keys()),
                "Manifest signer does not match a pinned public key")
        create_release(tag, f"Octarium Nightly {number}",
                       [image, STAGE / "SHA256SUMS", STAGE / "build-provenance.json"])
        assets = api(f"releases/tags/{tag}")["assets"]
        asset_id = next(asset["id"] for asset in assets if asset["name"] == image.name)
        manifest = {
            "id": data["bundle_id"], "version": version,
            "platforms": {"macos-aarch64": {
                "size": image.stat().st_size, "sha256": sha(image),
                "url": f"https://api.github.com/repos/{REPO}/releases/assets/{asset_id}",
            }},
            "octarium": {"schema": 1, "channel": "macos-direct/nightly", "build": number,
                         "sequence": number, "expires_at": (now + timedelta(days=90)).isoformat(),
                         "manual_url": f"https://github.com/{REPO}/releases/tag/{tag}"},
        }
        metadata = root / "new"
        metadata.mkdir()
        raw = json.dumps(manifest, indent=2).encode() + b"\n"
        latest = metadata / "latest.json"
        latest.write_bytes(raw)
        framed = metadata / "framed"
        framed.write_bytes(CONTEXT + raw)
        sig = metadata / "latest.json.sig"
        sig.write_bytes(base64.b64encode(run(openssl(), "pkeyutl", "-sign", "-inkey", key,
                                             "-rawin", "-in", framed)) + b"\n")
        verify_manifest(metadata, raw, sig.read_bytes())
        create_release(f"ota-macos-nightly-{number}", f"Octarium OTA metadata {number}", [latest, sig])
        pointer = metadata / "channel.json"
        pointer.write_text(json.dumps({"sequence": number}) + "\n")
        try:
            gh("release", "upload", POINTER, pointer, "--repo", REPO, "--clobber")
        except subprocess.CalledProcessError:
            gh("release", "upload", POINTER, root / "channel.json", "--repo", REPO, "--clobber")
            raise


if __name__ == "__main__":
    {"preflight": preflight, "build": build, "publish": publish}[sys.argv[1]]()
