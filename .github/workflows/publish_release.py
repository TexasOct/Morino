"""Publish verified packages and `nsh update-manifest` metadata from a tagged build."""

import base64
from html import escape
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

import macos_release
from macos_nightly import (
    CONTEXT,
    REPO,
    api,
    gh,
    is_internal_build,
    is_internal_release,
    newest_package,
    openssl,
    predecessor,
    require,
    run,
    sha,
    signed_keys,
    verify_draft,
    verify_manifest,
)

DAEMON_TARGETS = ("linux-amd64", "linux-arm64", "macos-arm64")
PRIVATE_PKCS8_PREFIX = bytes.fromhex("302e020100300506032b657004220420")
PUBLIC_DER_PREFIX = bytes.fromhex("302a300506032b6570032100")


def checksums(directory):
    return {
        name.removeprefix("./"): digest
        for digest, name in (
            line.split(maxsplit=1)
            for line in (directory / "SHA256SUMS").read_text().splitlines()
        )
    }


def find_nsh():
    for candidate in (
        os.environ.get("NSH_BIN"),
        shutil.which("nsh"),
        str(Path.home() / ".local/bin/nsh"),
        str(Path.home() / ".cargo/bin/nsh"),
    ):
        if candidate and Path(candidate).is_file() and os.access(candidate, os.X_OK):
            return candidate
    raise SystemExit("`nsh` CLI is required for `nsh update-manifest`")


def collect(output, version, identity, commit):
    mac = Path("release-candidate")
    linux = Path("release-artifacts/linux-app")
    mac_provenance = json.loads((mac / "build-provenance.json").read_text())
    manual = os.environ.get("RELEASE_MANUAL_NIGHTLY") == "true"
    if manual:
        image = f"Morino-{version}-macos-arm64.dmg"
        tar_name = f"Morino-{version}-macos-aarch64.tar.gz"
        require(
            mac_provenance["source_commit"] == commit
            and not mac_provenance["source_dirty"]
            and mac_provenance["target"] == "darwin-arm64"
            and mac_provenance.get("mode") is None
            and mac_provenance.get("nightly_identity") == identity
            and mac_provenance.get("self_signed_fingerprint")
            == os.environ["MORINO_SELF_SIGNED_FINGERPRINT"]
            and set(mac.glob("*.dmg")) == {mac / image},
            "Manual Nightly provenance mismatch",
        )
        require(
            bool(os.environ.get("MORINO_BUNDLE_ID")),
            "MORINO_BUNDLE_ID is required",
        )
        mac_provenance["bundle_id"] = os.environ["MORINO_BUNDLE_ID"]
    else:
        macos_release.candidate()
        image, = (name for name in mac_provenance["artifacts"] if name.endswith(".dmg"))
        tar_name, = (
            name for name in mac_provenance["artifacts"] if name.endswith(".tar.gz")
        )
    linux_provenance = json.loads((linux / "build-provenance.json").read_text())
    require(
        linux_provenance["source_commit"] == commit
        and not linux_provenance["source_dirty"]
        and linux_provenance["target"] == "linux-x64",
        "Linux App provenance mismatch",
    )
    packages = []

    def stage(directory, name):
        source = directory / name
        expected = checksums(directory).get(name)
        require(
            expected is not None and sha(source) == expected,
            f"Checksum mismatch for {name}",
        )
        target = output / name.replace(f"-{version}-", f"-{identity}-", 1)
        require(not target.exists(), f"Duplicate release asset {target.name}")
        shutil.copyfile(source, target)
        packages.append((target, expected))
        return target

    dmg = stage(mac, image)
    mac_archive = None
    if (mac / tar_name).is_file():
        mac_archive = stage(mac, tar_name)
    for extension in ("deb", "AppImage"):
        stage(linux, f"Morino-{version}-linux-x86_64.{extension}")
    linux_tar_name = f"Morino-{version}-linux-x86_64.tar.gz"
    linux_archive = stage(linux, linux_tar_name) if (linux / linux_tar_name).is_file() else None
    mobile_provenances = []
    android_archives = []
    for label, dirname in (("android-arm64", "android-app"), ("ios-arm64", "ios-app")):
        directory = Path("release-artifacts") / dirname
        if not directory.is_dir():
            continue
        prov = json.loads((directory / "build-provenance.json").read_text())
        require(
            prov["source_commit"] == commit
            and not prov["source_dirty"]
            and prov["target"] == label,
            f"{label} App provenance mismatch",
        )
        require(bool(prov.get("artifacts")), f"{label} App provenance lists no artifacts")
        for name in prov["artifacts"]:
            staged = stage(directory, name)
            if label == "android-arm64" and staged.suffix == ".apk":
                android_archives.append(staged)
        mobile_provenances.append((label, directory))
    for target in DAEMON_TARGETS:
        stage(
            Path(f"release-artifacts/daemon-host-{target}"),
            f"morino-daemon-{version}-{target}.tar.gz",
        )
    sums = output / "SHA256SUMS"
    sums.write_text("".join(f"{digest}  {path.name}\n" for path, digest in packages))
    evidence = []
    for label, directory in (("darwin-arm64", mac), ("linux-x64", linux), *mobile_provenances):
        dest = output / f"build-provenance-{label}.json"
        shutil.copyfile(directory / "build-provenance.json", dest)
        evidence.append(dest)
    evidence_names = ["Morino.app-SHA256SUMS"]
    if not manual:
        evidence_names.extend(
            [
                "notary-submit.json",
                "notary-log.json",
                "notary-app-submit.json",
                "notary-app-log.json",
            ]
        )
    for name in evidence_names:
        evidence.append(Path(shutil.copyfile(mac / name, output / name)))
    archives = [
        path
        for path in (mac_archive, linux_archive, *android_archives)
        if path is not None
    ]
    return dmg, archives, mac_provenance, [path for path, _ in packages] + [sums, *evidence]


def signer_secret(root):
    key = root / "key.pem"
    secret = root / "manifest.secret"
    with open(key, "xb", opener=lambda name, flags: os.open(name, flags, 0o600)) as stream:
        stream.write(os.environ.pop("MORINO_NIGHTLY_MANIFEST_KEY").encode())
    public = run(openssl(), "pkey", "-in", key, "-pubout", "-outform", "DER")
    require(
        any(public == PUBLIC_DER_PREFIX + pin for pin in signed_keys()),
        "Manifest signer does not match a pinned public key",
    )
    private_der = run(openssl(), "pkey", "-in", key, "-outform", "DER")
    require(
        len(private_der) == 48 and private_der[:16] == PRIVATE_PKCS8_PREFIX,
        "Expected PKCS#8 Ed25519 private key",
    )
    key.unlink()
    with open(secret, "xb", opener=lambda name, flags: os.open(name, flags, 0o600)) as stream:
        stream.write(base64.b64encode(private_der[16:]) + b"\n")
    return secret, base64.b64encode(public[len(PUBLIC_DER_PREFIX):]).decode()


def inject_daemon_manifest_entries(
    root,
    latest,
    signature,
    secret_file,
    base_url,
    daemon_archives,
):
    """Add `daemon-<target>` entries with SHA-256 to `latest.json` and re-sign."""
    doc = json.loads(latest.read_bytes())
    platforms = doc.setdefault("platforms", {})
    for key, path in sorted(daemon_archives.items()):
        platforms[key] = {
            "url": f"{base_url}/{path.name}",
            "sha256": sha(path),
        }
    raw_json = (json.dumps(doc, indent=2) + "\n").encode("utf-8")
    latest.write_bytes(raw_json)

    raw_seed = base64.b64decode(secret_file.read_text(encoding="utf-8").strip(), validate=True)
    require(len(raw_seed) == 32, "Expected 32-byte Ed25519 signing seed")
    pkcs8_path = root / "manifest-sign.der"
    framed_path = root / "manifest-framed.bin"
    sig_bin_path = root / "manifest-sig.bin"
    try:
        with open(pkcs8_path, "wb", opener=lambda name, flags: os.open(name, flags, 0o600)) as stream:
            stream.write(PRIVATE_PKCS8_PREFIX + raw_seed)
        framed_path.write_bytes(CONTEXT + raw_json)
        subprocess.run(
            [
                openssl(),
                "pkeyutl",
                "-sign",
                "-rawin",
                "-inkey",
                str(pkcs8_path),
                "-keyform",
                "DER",
                "-in",
                str(framed_path),
                "-out",
                str(sig_bin_path),
            ],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        encoded_sig = base64.b64encode(sig_bin_path.read_bytes()) + b"\n"
        signature.write_bytes(encoded_sig)
    finally:
        for tmp_path in (pkcs8_path, framed_path, sig_bin_path):
            tmp_path.unlink(missing_ok=True)
    verify_manifest(root, raw_json, encoded_sig)


def metadata(
    root,
    secret_file,
    public_key,
    bundle_id,
    version_identity,
    tag,
    archives,
    notes_file,
    daemon_archives=None,
):
    entry_dir = root / "entry"
    entry_dir.mkdir(exist_ok=True)
    entry_file = entry_dir / "nsh.json"
    entry_file.write_text(
        json.dumps(
            {
                "name": "Morino",
                "id": bundle_id,
                "version": version_identity,
                "updater": {"github": REPO, "publicKey": public_key},
            },
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )
    out_dir = root / "manifest-out"
    out_dir.mkdir(exist_ok=True)
    base_url = f"https://github.com/{REPO}/releases/download/{tag}"
    ios_page_url = f"https://github.com/{REPO}/releases/tag/{tag}"
    cmd = [
        find_nsh(),
        "update-manifest",
        *(str(archive) for archive in archives),
        "--link",
        f"ios={ios_page_url}",
        "--entry",
        str(entry_file),
        "--key",
        str(secret_file),
        "--base-url",
        base_url,
        "--notes",
        str(notes_file),
        "--out",
        str(out_dir),
    ]
    subprocess.run(cmd, check=True)
    latest = out_dir / "latest.json"
    signature = out_dir / "latest.json.sig"
    require(latest.is_file() and signature.is_file(), "nsh update-manifest produced incomplete output")
    if daemon_archives:
        inject_daemon_manifest_entries(
            root,
            latest,
            signature,
            secret_file,
            base_url,
            daemon_archives,
        )
    else:
        verify_manifest(root, latest.read_bytes(), signature.read_bytes())
    deltas = sorted(out_dir.glob("*.delta"))
    return [latest, signature, *deltas]


def changelog(tag, commit, previous):
    revision = f"refs/tags/{previous}..{commit}" if previous else commit
    commits = run("git", "log", "--no-merges", "--format=%h %s", revision, "--")
    entries = []
    remaining = 120_000
    for record in commits.decode("utf-8", errors="replace").split("\n"):
        if not record:
            continue
        digest, _, title = record.partition(" ")
        title = re.sub(r"([\\`*_~\[\]])", r"\\\1", escape(title, quote=False))
        entry = f"- {title} (`{digest}`)"
        remaining -= len(entry) + 1
        if remaining < 0:
            entries.append("\nAdditional commits are available in the full history.")
            break
        entries.append(entry)
    if not entries:
        entries.append("No new commits in this release.")
    history = f"compare/{previous}...{tag}" if previous else f"commits/{commit}"
    return "\n".join(
        ["## Changelog", "", *entries, "", f"[Full history](https://github.com/{REPO}/{history})", ""]
    )


def update_rolling_nightly(tag, commit, latest, signature):
    notes = f"Rolling Nightly channel manifest pointing to `{tag}`."
    existing = subprocess.run(
        ["gh", "release", "view", "nightly", "--repo", REPO],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    if existing.returncode == 0:
        ref_update = subprocess.run(
            [
                "gh",
                "api",
                f"repos/{REPO}/git/refs/tags/nightly",
                "-X",
                "PATCH",
                "-f",
                f"sha={commit}",
                "-F",
                "force=true",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if ref_update.returncode != 0:
            detail = (ref_update.stderr or ref_update.stdout).strip()
            print(
                f"warning: skipped moving refs/tags/nightly to {commit} ({detail}); "
                "GitHub GITHUB_TOKEN blocks ref updates across .github/workflows/ changes. "
                "Continuing to update rolling nightly release manifest assets.",
                file=sys.stderr,
            )
        gh("release", "upload", "nightly", latest, signature, "--clobber", "--repo", REPO)
        gh(
            "release",
            "edit",
            "nightly",
            "--repo",
            REPO,
            "--prerelease",
            "--latest=false",
            "--notes",
            notes,
        )
    else:
        gh(
            "release",
            "create",
            "nightly",
            latest,
            signature,
            "--repo",
            REPO,
            "--target",
            commit,
            "--prerelease",
            "--latest=false",
            "--title",
            "Morino Nightly",
            "--notes",
            notes,
        )


def publish():
    tag = os.environ["RELEASE_TAG"]
    version = os.environ["RELEASE_VERSION"]
    commit = os.environ["RELEASE_COMMIT"]
    channel = os.environ["RELEASE_CHANNEL"]
    identity = os.environ["RELEASE_IDENTITY"]
    nightly = channel == "nightly"
    manual = os.environ.get("RELEASE_MANUAL_NIGHTLY") == "true"
    require(os.environ["GITHUB_REPOSITORY"] == REPO, "Unexpected publishing repository")
    require(not manual or nightly, "Manual DMG publication requires a Nightly tag")
    if nightly:
        previous = newest_package()
        require(
            previous is None or tag > previous,
            "Nightly tag must follow the current published tag",
        )
    else:
        version_tuple = tuple(map(int, version.split(".")))
        releases = json.loads(
            gh(
                "release",
                "list",
                "--repo",
                REPO,
                "--exclude-drafts",
                "--exclude-pre-releases",
                "--limit",
                "100",
                "--json",
                "tagName",
            )
        )
        stable_tags = []
        for release in releases:
            published_tag = release["tagName"]
            parts = published_tag.removeprefix("v").split(".")
            if (
                published_tag.startswith("v")
                and len(parts) == 3
                and all(part.isascii() and part.isdigit() for part in parts)
            ):
                published_version = tuple(map(int, parts))
                require(
                    version_tuple > published_version,
                    "Stable tag must increase the published version",
                )
                stable_tags.append((published_version, published_tag))
        previous = max(stable_tags)[1] if stable_tags else None

    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        if manual and previous:
            require(
                is_internal_release(previous),
                "The current Nightly is signed and notarized. Continue with formal packages.",
            )
        _dmg, archives, provenance, files = collect(root, version, identity, commit)
        require(
            provenance.get("ota_transport") == "public-github",
            "Releases require a package built for anonymous updates",
        )
        flags = ["--prerelease"] if nightly else []
        notes = f"Morino {channel} for macOS, Linux, Android, and iOS. Source: `{commit}`."
        if manual:
            notes += "\n\nThe macOS DMG uses the TexasOct self-signed certificate and requires manual installation."
        else:
            notes += "\n\nFor a first macOS installation, download the DMG. The in-app updater uses the signed `.tar.gz` archive."
        notes_file = root / "release-notes.md"
        notes_file.write_text(f"{notes}\n\n{changelog(tag, commit, previous)}", encoding="utf-8")
        secret_file, public_key = signer_secret(root)
        gh(
            "release",
            "create",
            tag,
            *files,
            "--repo",
            REPO,
            "--verify-tag",
            "--draft",
            "--latest=false",
            *flags,
            "--title",
            f"Morino {identity}",
            "--notes-file",
            notes_file,
        )
        verify_draft(tag, files)
        daemon_archives = {
            f"daemon-{target}": path
            for target in DAEMON_TARGETS
            for path in files
            if path.name == f"morino-daemon-{identity}-{target}.tar.gz"
        }
        manifest_files = metadata(
            root,
            secret_file,
            public_key,
            provenance["bundle_id"],
            identity,
            tag,
            archives,
            notes_file,
            daemon_archives=daemon_archives,
        )
        gh("release", "upload", tag, *manifest_files, "--repo", REPO)
        verify_draft(tag, [*files, *manifest_files])
        gh(
            "release",
            "edit",
            tag,
            "--repo",
            REPO,
            "--draft=false",
            *flags,
            "--latest=false" if nightly else "--latest=true",
        )
        if nightly:
            update_rolling_nightly(tag, commit, manifest_files[0], manifest_files[1])


if __name__ == "__main__":
    publish()
