"""Scoped formal-release CI gates; never echo credential commands or output."""

import base64
import hashlib
import json
import os
import re
import secrets
import shlex
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path

# The macOS NSH client hosts `packaging/distribute.py` can package. A formal
# candidate names the one it was built with in its own artifact name.
CLIENT_HOSTS = ("gpui", "appkit")


def run(*args):
    if args[0] == "git" and os.environ.get("GH_TOKEN"):
        # Ephemeral auth for private-repository source checks; never persist it.
        token = base64.b64encode(
            ("x-access-token:" + os.environ["GH_TOKEN"]).encode()
        ).decode()
        args = (
            "git",
            "-c",
            "http.extraHeader=AUTHORIZATION: basic " + token,
            *args[1:],
        )
    result = subprocess.run(args, capture_output=True, text=True, check=False)
    if result.returncode:
        # argv/stderr may contain passwords or Apple credential diagnostics.
        raise RuntimeError(
            f"{args[0]} failed (exit {result.returncode}); output withheld"
        )
    return result.stdout.strip()


def required(name):
    value = os.environ.get(name, "").strip()
    if not value:
        raise RuntimeError(f"Required setting is missing: {name}")
    return value


def source():
    if required("GITHUB_EVENT_NAME") != "push":
        raise RuntimeError("Formal release requires a tag push")
    tag = required("GITHUB_REF")
    workspace = tomllib.loads(Path("Cargo.toml").read_text())
    client = tomllib.loads(Path("apps/octarium-client/Cargo.toml").read_text())
    version = workspace["workspace"]["package"]["version"]
    if client["package"]["version"] != {"workspace": True}:
        raise RuntimeError("Client Cargo version must inherit the validated version")
    commit = run("git", "rev-parse", "HEAD")
    channel, identity = release_identity(tag, version, commit)
    if commit != run("git", "rev-parse", required("GITHUB_SHA") + "^{commit}"):
        raise RuntimeError("Checkout differs from event source")
    remote_tag = run("git", "ls-remote", "origin", tag, tag + "^{}")
    refs = dict(line.split()[::-1] for line in remote_tag.splitlines())
    if refs.get(tag + "^{}", refs.get(tag)) != commit:
        raise RuntimeError("Remote tag moved or differs from checked-out source")
    branch = required("RELEASE_BRANCH")
    run("git", "check-ref-format", "refs/heads/" + branch)
    run("git", "fetch", "--no-tags", "origin", "refs/heads/" + branch)
    run("git", "merge-base", "--is-ancestor", commit, "FETCH_HEAD")
    if run("git", "status", "--porcelain"):
        raise RuntimeError("Release source must be clean")
    with open(required("GITHUB_OUTPUT"), "a") as output:
        output.write(f"commit={commit}\nversion={version}\nchannel={channel}\nidentity={identity}\n")


def release_identity(ref, version, commit):
    if re.fullmatch(r"refs/tags/v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)", ref):
        if ref != f"refs/tags/v{version}":
            raise RuntimeError("Tag differs from workspace Cargo version")
        return "stable", version
    match = re.fullmatch(r"refs/tags/nightly-([0-9]{12})-([0-9a-f]{12})", ref)
    if not match:
        raise RuntimeError("Use vMAJOR.MINOR.PATCH or nightly-YYYYMMDDHHMM-<12 lowercase SHA digits>")
    from datetime import datetime, timezone

    stamp, short = match.groups()
    try:
        date = datetime.strptime(stamp, "%Y%m%d%H%M").replace(tzinfo=timezone.utc)
    except ValueError as error:
        raise RuntimeError("Invalid Nightly UTC timestamp") from error
    if date.strftime("%Y%m%d%H%M") != stamp or date > datetime.now(timezone.utc):
        raise RuntimeError("Invalid Nightly UTC timestamp")
    if short != commit[:12]:
        raise RuntimeError("Nightly tag does not match the source commit")
    return "nightly", f"{version}-nightly.{stamp}+{short}"


def credential_dir():
    run_id = required("GITHUB_RUN_ID")
    attempt = required("GITHUB_RUN_ATTEMPT")
    if not run_id.isdecimal() or not attempt.isdecimal():
        raise RuntimeError("Invalid run identifier")
    path = Path(required("RUNNER_TEMP")) / f"octarium-signing-{run_id}-{attempt}"
    if path.is_symlink():
        raise RuntimeError("Credential directory must not be a symlink")
    return path


def self_signed_credentials():
    fingerprint = required("OCTARIUM_SELF_SIGNED_FINGERPRINT")
    if not re.fullmatch(r"[A-F0-9]{40}", fingerprint):
        raise RuntimeError("Invalid private Nightly signing certificate fingerprint")
    path = credential_dir()
    path.mkdir(mode=0o700)
    os.umask(0o077)
    keychain = str(path / "signing.keychain-db")
    password = secrets.token_urlsafe(48)
    (path / "unlock-password").write_text(password)
    search = shlex.split(run("security", "list-keychains", "-d", "user"))
    (path / "search-list.json").write_text(json.dumps(search))
    bundle = path / "certificate.p12"
    bundle.write_bytes(base64.b64decode(required("OCTARIUM_SELF_SIGNED_P12_BASE64"), validate=True))
    run("security", "create-keychain", "-p", password, keychain)
    run("security", "set-keychain-settings", "-lut", "7200", keychain)
    run("security", "unlock-keychain", "-p", password, keychain)
    run("security", "import", str(bundle), "-k", keychain,
        "-P", required("OCTARIUM_SELF_SIGNED_PASSWORD"), "-T", "/usr/bin/codesign")
    run("security", "set-key-partition-list", "-S", "apple-tool:,apple:,codesign:",
        "-s", "-k", password, keychain)
    bundle.unlink()
    identities = run("security", "find-identity", "-p", "codesigning", keychain)
    if fingerprint not in re.findall(r'\b([0-9A-F]{40}) "', identities):
        raise RuntimeError("Nightly keychain does not contain the expected signing identity")
    (path / "search-changed").touch()
    run("security", "list-keychains", "-d", "user", "-s", keychain, *search)
    probe = path / "probe"
    shutil.copyfile("/usr/bin/true", probe)
    probe.chmod(0o700)
    run("codesign", "--force", "--timestamp=none", "--keychain", keychain, "--sign", fingerprint, str(probe))
    run("codesign", "--verify", "--strict", "-R", f'=certificate leaf = H"{fingerprint}"', str(probe))
    with open(required("GITHUB_ENV"), "a") as output:
        output.write(f"OCTARIUM_SELF_SIGNED_KEYCHAIN={keychain}\n")


def credentials():
    names = (
        "OCTARIUM_CERTIFICATE_P12_BASE64",
        "OCTARIUM_CERTIFICATE_PASSWORD",
        "OCTARIUM_NOTARY_KEY_P8_BASE64",
        "OCTARIUM_NOTARY_KEY_ID",
        "OCTARIUM_NOTARY_ISSUER_ID",
        "OCTARIUM_SIGN_IDENTITY",
        "OCTARIUM_EXPECTED_TEAM_ID",
        "OCTARIUM_BUNDLE_ID",
        "OCTARIUM_NOTARY_PROFILE",
    )
    values = {name: required(name) for name in names}
    values["OCTARIUM_CERTIFICATE_PASSWORD"] = os.environ["OCTARIUM_CERTIFICATE_PASSWORD"]
    team = values["OCTARIUM_EXPECTED_TEAM_ID"]
    identity = values["OCTARIUM_SIGN_IDENTITY"]
    if not re.fullmatch(r"[A-Z0-9]{10}", team) or not (
        identity.startswith("Developer ID Application: ")
        and identity.endswith(f" ({team})")
    ):
        raise RuntimeError("Expected Developer ID Application and Team ID are required")
    if not re.fullmatch(
        r"[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+", values["OCTARIUM_BUNDLE_ID"]
    ):
        raise RuntimeError("A confirmed reverse-DNS bundle ID is required")
    path = credential_dir()
    path.mkdir(mode=0o700)  # Never reuse another run's material.
    os.umask(0o077)
    keychain = str(path / "signing.keychain-db")
    password = secrets.token_urlsafe(48)
    search = shlex.split(run("security", "list-keychains", "-d", "user"))
    (path / "search-list.json").write_text(json.dumps(search))
    (path / "certificate.p12").write_bytes(
        base64.b64decode(values["OCTARIUM_CERTIFICATE_P12_BASE64"], validate=True)
    )
    (path / "notary.p8").write_bytes(
        base64.b64decode(values["OCTARIUM_NOTARY_KEY_P8_BASE64"], validate=True)
    )
    run("security", "create-keychain", "-p", password, keychain)
    run("security", "set-keychain-settings", "-lut", "7200", keychain)
    run("security", "unlock-keychain", "-p", password, keychain)
    run(
        "security",
        "import",
        str(path / "certificate.p12"),
        "-k",
        keychain,
        "-P",
        values["OCTARIUM_CERTIFICATE_PASSWORD"],
        "-T",
        "/usr/bin/codesign",
        "-T",
        "/usr/bin/security",
    )
    run(
        "security",
        "set-key-partition-list",
        "-S",
        "apple-tool:,apple:,codesign:",
        "-s",
        "-k",
        password,
        keychain,
    )
    identities = run("security", "find-identity", "-v", "-p", "codesigning", keychain)
    found = re.findall(r'\b[0-9A-Fa-f]{40} "([^"]+)"', identities)
    if found != [identity]:
        raise RuntimeError(
            "Temporary keychain must contain exactly the expected signing identity"
        )
    run(
        "xcrun",
        "notarytool",
        "store-credentials",
        values["OCTARIUM_NOTARY_PROFILE"],
        "--key",
        str(path / "notary.p8"),
        "--key-id",
        values["OCTARIUM_NOTARY_KEY_ID"],
        "--issuer",
        values["OCTARIUM_NOTARY_ISSUER_ID"],
        "--keychain",
        keychain,
        "--validate",
    )
    # Save first, restore even if list-keychains partially fails.
    (path / "search-changed").touch()
    run("security", "list-keychains", "-d", "user", "-s", keychain)
    (path / "certificate.p12").unlink()
    (path / "notary.p8").unlink()


def cleanup():
    path = credential_dir()
    if not path.exists():
        return
    errors = []
    if (path / "search-changed").exists():
        try:
            search = json.loads((path / "search-list.json").read_text())
            run("security", "list-keychains", "-d", "user", "-s", *search)
        except Exception:
            errors.append("Could not restore original keychain search list")
    keychain = path / "signing.keychain-db"
    if keychain.exists():
        try:
            run("security", "delete-keychain", str(keychain))
        except Exception:
            errors.append("Could not unregister temporary keychain")
    shutil.rmtree(path)  # Includes P8/P12 and keychain even after partial setup.
    if errors:
        raise RuntimeError("; ".join(errors))


def candidate():
    path = Path("release-candidate")
    provenance = json.loads((path / "build-provenance.json").read_text())
    # The artifact carries the NSH client host it was packaged with; read it from
    # the candidate's own provenance so the gate checks the name it was built for.
    host = provenance.get("client_host")
    if host not in CLIENT_HOSTS:
        raise RuntimeError("Formal candidate names no packaged NSH client host")
    dmg = f"Octarium-{required('RELEASE_VERSION')}-macos-arm64-{host}-signed.dmg"
    digest = hashlib.sha256((path / dmg).read_bytes()).hexdigest()
    archive = dmg.removesuffix(".dmg") + ".zip"
    zip_digest = hashlib.sha256((path / archive).read_bytes()).hexdigest()
    expected = {
        "source_commit": required("RELEASE_COMMIT"),
        "source_dirty": False,
        "target": "darwin-arm64",
        "mode": "formal-release",
        "artifacts": {dmg: digest, archive: zip_digest},
    }
    if any(provenance.get(k) != v for k, v in expected.items()):
        raise RuntimeError("Formal candidate provenance mismatch")
    if (path / "SHA256SUMS").read_text() != f"{digest}  {dmg}\n{zip_digest}  {archive}\n":
        raise RuntimeError("Final macOS package hash mismatch")
    if not provenance.get("team_id") or not provenance.get("bundle_id"):
        raise RuntimeError("Publisher provenance missing")
    for evidence in ("notary", "notary-app"):
        accepted = json.loads((path / f"{evidence}-submit.json").read_text())
        if accepted.get("status") != "Accepted" or not accepted.get("id"):
            raise RuntimeError(f"Accepted {evidence} evidence missing")
        json.loads((path / f"{evidence}-log.json").read_text())
    allowed = {
        dmg,
        archive,
        "SHA256SUMS",
        "Octarium.app-SHA256SUMS",
        "build-provenance.json",
        "notary-submit.json",
        "notary-log.json",
        "notary-app-submit.json",
        "notary-app-log.json",
    }
    if {p.name for p in path.iterdir()} != allowed:
        raise RuntimeError("Unexpected or missing candidate files")
    Path("release-notes.md").write_text(
        "Draft macOS arm64 candidate for human review.\n\n"
        f"Source: `{required('RELEASE_COMMIT')}`\n\n"
        f"DMG SHA256: `{digest}`\n\n"
        "Review attached provenance/notary logs and complete the native acceptance "
        "checklist in docs/plans/desktop-distribution/macos-release.md "
        "before publishing. "
        "CI checks do not prove offline quarantined Finder installation, supported OS "
        "compatibility, artwork, redistribution rights or live provider behavior. "
        "Users supply Node and Pi >1.2.0 plus plugins.\n"
    )


if __name__ == "__main__":
    try:
        {
            "source": source,
            "credentials": credentials,
            "self-signed-credentials": self_signed_credentials,
            "cleanup": cleanup,
            "candidate": candidate,
        }[sys.argv[1]]()
    except Exception as error:
        # Some library exceptions include secret inputs; disclose only safe errors.
        print(
            str(error) if isinstance(error, RuntimeError) else "Release CI gate failed",
            file=sys.stderr,
        )
        sys.exit(1)
