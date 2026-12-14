"""Pinned Chromium payload for the opt-in macOS arm64 preview."""

from contextlib import contextmanager
import hashlib
from pathlib import Path
import plistlib
import shutil
import tarfile
import tempfile

CEF_VERSION = "158.0.6"
CHROMIUM_VERSION = "158.0.8127.89"
ARCHIVE_STEM = f"cef_binary_{CEF_VERSION}+g23f1736+chromium-{CHROMIUM_VERSION}_macosarm64_minimal"
ARCHIVE_NAME = f"{ARCHIVE_STEM}.tar.bz2"
ARCHIVE_URL = f"https://cef-builds.spotifycdn.com/{ARCHIVE_NAME}"
ARCHIVE_SHA256 = "53f687e1a662820c352ceb884e342ddcf5ff1610bc166c4ae09f1e0cbb278d9d"
FRAMEWORK = "Chromium Embedded Framework.framework"
HELPER_BINARY = "octarium-cef-helper"
HELPERS = {
    "octarium Helper": "helper",
    "octarium Helper (Alerts)": "helper.alerts",
    "octarium Helper (GPU)": "helper.gpu",
    "octarium Helper (Plugin)": "helper.plugin",
    "octarium Helper (Renderer)": "helper.renderer",
}


@contextmanager
def verified_payload(archive):
    with archive.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != ARCHIVE_SHA256:
            raise RuntimeError(f"CEF archive does not match the pinned SHA-256: {archive}")
        stream.seek(0)
        with tempfile.TemporaryDirectory(prefix="octarium-cef-") as directory:
            root = Path(directory) / ARCHIVE_STEM
            with tarfile.open(fileobj=stream, mode="r:bz2") as tar:
                tar.extractall(directory, filter="data")
            # cef-dll-sys builds the C++ wrapper against the distribution
            # headers and expects the release framework next to them.
            (root / "Release" / FRAMEWORK).rename(root / FRAMEWORK)
            # cef-dll-sys checks this marker before using CEF_PATH.
            (root / "archive.json").write_text(
                '{"type":"minimal","name":"' + ARCHIVE_NAME + '",'
                '"sha1":"63faae7ccd6a497430c06d26b17c4cac20dca387"}\n'
            )
            yield root


def install(app, payload, helper):
    contents = app / "Contents"
    frameworks = contents / "Frameworks"
    frameworks.mkdir()
    shutil.copytree(payload / FRAMEWORK, frameworks / FRAMEWORK, symlinks=True)
    with (contents / "Info.plist").open("rb") as stream:
        parent = plistlib.load(stream)
    for name, identifier in HELPERS.items():
        helper_contents = frameworks / f"{name}.app" / "Contents"
        executables = helper_contents / "MacOS"
        executables.mkdir(parents=True)
        shutil.copy2(helper, executables / name)
        with (helper_contents / "Info.plist").open("wb") as stream:
            plistlib.dump({
                "CFBundleExecutable": name,
                "CFBundleIdentifier": f"{parent['CFBundleIdentifier']}.{identifier}",
                "CFBundleName": name,
                "CFBundlePackageType": "APPL",
                "CFBundleVersion": parent["CFBundleVersion"],
                "LSMinimumSystemVersion": "13.0",
                "LSUIElement": True,
            }, stream)
    notices = contents / "Resources/licenses/Chromium"
    notices.mkdir(parents=True)
    for name in ("LICENSE.txt", "CREDITS.html"):
        shutil.copy2(payload / name, notices / name)


def validate(frameworks):
    framework = frameworks / FRAMEWORK
    helpers = {frameworks / f"{name}.app" for name in HELPERS}
    if set(frameworks.iterdir()) != {framework, *helpers}:
        raise RuntimeError(f"Unexpected CEF framework or helper layout: {frameworks}")
    for executable in (
        framework / "Chromium Embedded Framework",
        framework / "Libraries/libcef_sandbox.dylib",
        *(frameworks / f"{name}.app/Contents/MacOS" / name for name in HELPERS),
    ):
        if not executable.is_file():
            raise RuntimeError(f"Missing CEF payload: {executable}")
    for bundle in helpers:
        name = bundle.stem
        contents = bundle / "Contents"
        entries = {contents / "Info.plist", contents / "MacOS"}
        signature = contents / "_CodeSignature"
        if signature.is_dir() and not signature.is_symlink():
            if set(signature.iterdir()) != {signature / "CodeResources"}:
                raise RuntimeError(f"Unexpected CEF helper signature payload: {bundle}")
            entries.add(signature)
        if (set(bundle.iterdir()) != {contents} or set(contents.iterdir()) != entries
                or set((contents / "MacOS").iterdir()) != {contents / "MacOS" / name}):
            raise RuntimeError(f"Unexpected CEF helper payload: {bundle}")
        with (contents / "Info.plist").open("rb") as stream:
            if plistlib.load(stream).get("CFBundleExecutable") != name:
                raise RuntimeError(f"Unexpected CEF helper executable: {bundle}")
    return framework, helpers


def sign(framework, helpers, identity, run, *, keychain=None):
    """Sign CEF bundles after the enclosing packager signs their leaf libraries."""
    options = ("--timestamp=none", "--keychain", keychain) if keychain else ("--timestamp",)
    args = ("codesign", "--force", *options, "--sign", identity)
    run(*args, framework)
    # Renderer and GPU use JIT memory on Apple Silicon. Other helpers use
    # Hardened Runtime without additional entitlements.
    with tempfile.TemporaryDirectory(prefix="octarium-cef-sign-") as directory:
        jit = Path(directory) / "jit.plist"
        with jit.open("wb") as stream:
            plistlib.dump({"com.apple.security.cs.allow-jit": True}, stream)
        for helper in sorted(helpers):
            entitlements = ("--entitlements", jit) if helper.stem.endswith((" (GPU)", " (Renderer)")) else ()
            run(*args, "--options", "runtime", *entitlements, helper)
