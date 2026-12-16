"""Publish the verified packages and OTA metadata together from a tagged build."""

import base64
from datetime import datetime, timedelta, timezone
from html import escape
import json
import os
from pathlib import Path
import re
import shutil
import tempfile

import macos_release
from macos_nightly import (
    CONTEXT, PUBLIC_DER_PREFIX, REPO, api, draft_asset_id, gh, is_internal_build, newest_package, predecessor,
    openssl, require, run, sha, signed_keys, verify_draft, verify_manifest,
)

DAEMON_TARGETS = ("linux-amd64", "linux-arm64", "macos-arm64")


def checksums(directory):
    return {name.removeprefix("./"): digest for digest, name in
            (line.split(maxsplit=1) for line in (directory / "SHA256SUMS").read_text().splitlines())}


def collect(output, version, identity, commit):
    mac = Path("release-candidate")
    linux = Path("release-artifacts/linux-app")
    mac_provenance = json.loads((mac / "build-provenance.json").read_text())
    manual = os.environ.get("RELEASE_MANUAL_NIGHTLY") == "true"
    if manual:
        image = f"Octarium-{version}-macos-arm64-appkit-self-signed.dmg"
        require(mac_provenance["source_commit"] == commit and not mac_provenance["source_dirty"]
                and mac_provenance["target"] == "darwin-arm64"
                and mac_provenance["client_host"] == "appkit"
                and mac_provenance.get("mode") is None
                and mac_provenance.get("nightly_identity") == identity
                and mac_provenance.get("self_signed_fingerprint") == os.environ["OCTARIUM_SELF_SIGNED_FINGERPRINT"]
                and set(mac.glob("*.dmg")) == {mac / image}, "Manual Nightly provenance mismatch")
        require(os.environ.get("OCTARIUM_BUNDLE_ID") == "dev.octarium.ui", "Unexpected internal bundle ID")
        mac_provenance["bundle_id"] = os.environ["OCTARIUM_BUNDLE_ID"]
    else:
        macos_release.candidate()
        image, = (name for name in mac_provenance["artifacts"] if name.endswith(".dmg"))
    linux_provenance = json.loads((linux / "build-provenance.json").read_text())
    require(linux_provenance["source_commit"] == commit and not linux_provenance["source_dirty"]
            and linux_provenance["target"] == "linux-x64", "Linux App provenance mismatch")
    packages = []

    def stage(directory, name):
        source = directory / name
        expected = checksums(directory).get(name)
        require(expected is not None and sha(source) == expected, f"Checksum mismatch for {name}")
        target = output / name.replace(f"-{version}-", f"-{identity}-", 1)
        require(not target.exists(), f"Duplicate release asset {target.name}")
        shutil.copyfile(source, target)
        packages.append((target, expected))
        return target

    dmg = stage(mac, image)
    if not manual:
        stage(mac, image.removesuffix(".dmg") + ".zip")
    for extension in ("deb", "AppImage"):
        stage(linux, f"Octarium-{version}-linux-x86_64.{extension}")
    for target in DAEMON_TARGETS:
        stage(Path(f"release-artifacts/daemon-host-{target}"),
              f"octarium-daemon-{version}-{target}.tar.gz")
    installer = Path("packaging/daemon/install.sh")
    require(installer.is_file(), "Standalone daemon installer is missing")
    installer_asset = output / "install-daemon.sh"
    require(not installer_asset.exists(), f"Duplicate release asset {installer_asset.name}")
    shutil.copyfile(installer, installer_asset)
    installer_asset.chmod(0o755)
    packages.append((installer_asset, sha(installer_asset)))
    sums = output / "SHA256SUMS"
    sums.write_text("".join(f"{digest}  {path.name}\n" for path, digest in packages))
    evidence = []
    for label, directory in (("darwin-arm64", mac), ("linux-x64", linux)):
        dest = output / f"build-provenance-{label}.json"
        shutil.copyfile(directory / "build-provenance.json", dest)
        evidence.append(dest)
    evidence_names = ["Octarium.app-SHA256SUMS"]
    if not manual:
        evidence_names.extend(["notary-submit.json", "notary-log.json",
                               "notary-app-submit.json", "notary-app-log.json"])
    for name in evidence_names:
        evidence.append(Path(shutil.copyfile(mac / name, output / name)))
    return dmg, mac_provenance, [path for path, _ in packages] + [sums, *evidence]


def signer(root):
    key = root / "key.pem"
    with open(key, "xb", opener=lambda name, flags: os.open(name, flags, 0o600)) as stream:
        stream.write(os.environ.pop("OCTARIUM_NIGHTLY_MANIFEST_KEY").encode())
    public = run(openssl(), "pkey", "-in", key, "-pubout", "-outform", "DER")
    require(any(public == PUBLIC_DER_PREFIX + pin for pin in signed_keys()),
            "Manifest signer does not match a pinned public key")
    return key


def metadata(root, key, tag, image, provenance, version, channel, sequence, *, archive=None):
    def platform(path):
        asset = draft_asset_id(tag, path.name)
        return {"url": f"https://api.github.com/repos/{REPO}/releases/assets/{asset}",
                "size": path.stat().st_size, "sha256": sha(path)}
    extension = {
        "schema": 1, "channel": f"macos-direct/{channel}", "sequence": sequence,
        "expires_at": (datetime.now(timezone.utc) + timedelta(days=90)).isoformat(),
        "manual_url": f"https://github.com/{REPO}/releases/tag/{tag}",
    }
    if channel == "nightly":
        extension["build"] = sequence
    manifest = {
        "id": provenance["bundle_id"], "version": version, "octarium": extension,
        "platforms": {"macos-aarch64": platform(image)},
    }
    if archive is not None:
        manifest["platforms"]["macos-aarch64-zip"] = platform(archive)
    raw = json.dumps(manifest, indent=2).encode() + b"\n"
    latest = root / "latest.json"
    signature = root / "latest.json.sig"
    framed = root / "framed"
    latest.write_bytes(raw)
    framed.write_bytes(CONTEXT + raw)
    signature.write_bytes(base64.b64encode(run(openssl(), "pkeyutl", "-sign", "-inkey", key,
                                              "-rawin", "-in", framed)) + b"\n")
    verify_manifest(root, raw, signature.read_bytes())
    return latest, signature


def changelog(tag, commit, previous):
    revision = f"refs/tags/{previous}..{commit}" if previous else commit
    commits = run("git", "log", "--no-merges", "--format=%h %s", revision, "--")
    entries = []
    # Leave room for the release summary and history link within GitHub's body limit.
    remaining = 120_000
    for record in commits.decode("utf-8", errors="replace").split("\n"):
        if not record:
            continue
        sha, _, title = record.partition(" ")
        title = re.sub(r"([\\`*_~\[\]])", r"\\\1", escape(title, quote=False))
        entry = f"- {title} (`{sha}`)"
        remaining -= len(entry) + 1
        if remaining < 0:
            entries.append("\nAdditional commits are available in the full history.")
            break
        entries.append(entry)
    if not entries:
        entries.append("No new commits in this release.")
    history = f"compare/{previous}...{tag}" if previous else f"commits/{commit}"
    return "\n".join(["## Changelog", "", *entries, "", f"[Full history](https://github.com/{REPO}/{history})", ""])


def publish():
    tag = os.environ["RELEASE_TAG"]
    version = os.environ["RELEASE_VERSION"]
    commit = os.environ["RELEASE_COMMIT"]
    channel = os.environ["RELEASE_CHANNEL"]
    identity = os.environ["RELEASE_IDENTITY"]
    sequence = int(os.environ["GITHUB_RUN_ID"])
    nightly = channel == "nightly"
    manual = os.environ.get("RELEASE_MANUAL_NIGHTLY") == "true"
    require(os.environ["GITHUB_REPOSITORY"] == REPO, "Unexpected publishing repository")
    require(not manual or nightly, "Manual DMG publication requires a Nightly tag")
    if nightly:
        previous = newest_package()
        require(previous is None or tag > previous, "Nightly tag must follow the current published tag")
    else:
        version_tuple = tuple(map(int, version.split(".")))
        releases = json.loads(gh("release", "list", "--repo", REPO, "--exclude-drafts",
                                 "--exclude-pre-releases", "--limit", "100", "--json", "tagName"))
        stable_tags = []
        for release in releases:
            published_tag = release["tagName"]
            parts = published_tag.removeprefix("v").split(".")
            if (published_tag.startswith("v") and len(parts) == 3 and
                    all(part.isascii() and part.isdigit() for part in parts)):
                published_version = tuple(map(int, parts))
                require(version_tuple > published_version, "Stable tag must increase the published version")
                stable_tags.append((published_version, published_tag))
        previous = max(stable_tags)[1] if stable_tags else None

    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        if manual and previous:
            os.environ["OCTARIUM_OTA_NIGHTLY_BUILD"] = str(sequence)
            require(is_internal_build(predecessor(root)),
                    "The current Nightly is signed and notarized. Continue with formal packages.")
        image, provenance, files = collect(root, version, identity, commit)
        require(provenance.get("ota_transport") == "public-github",
                "Releases require a package built for anonymous updates")
        require(provenance.get("nightly_build") == (sequence if nightly else None), "macOS build channel mismatch")
        flags = ["--prerelease"] if nightly else []
        notes = f"Octarium {channel} for macOS and Linux. Source: `{commit}`."
        if manual:
            notes += "\n\nThe macOS AppKit DMG uses the TexasOct self-signed certificate and requires manual installation."
        else:
            notes += "\n\nFor a first macOS installation, download the DMG. The in-app updater downloads the ZIP."
        notes_file = root / "release-notes.md"
        notes_file.write_text(f"{notes}\n\n{changelog(tag, commit, previous)}", encoding="utf-8")
        key = signer(root)
        gh("release", "create", tag, *files, "--repo", REPO, "--verify-tag", "--draft",
           "--latest=false", *flags, "--title", f"Octarium {identity}", "--notes-file", notes_file)
        verify_draft(tag, files)
        archive = None if manual else image.with_suffix(".zip")
        latest, signature = metadata(root, key, tag, image, provenance, version, channel, sequence,
                                     archive=archive)
        gh("release", "upload", tag, latest, signature, "--repo", REPO)
        verify_draft(tag, [*files, latest, signature])
        gh("release", "edit", tag, "--repo", REPO, "--draft=false", *flags,
           "--latest=false" if nightly else "--latest=true")


if __name__ == "__main__":
    publish()
