#!/usr/bin/env python3
"""Build, sign, package, and install the formal Morino iOS app on a physical device.

The mobile client is client-only (`target_os = "ios"` excludes daemon, supervisor,
and `morino-daemon-manager`). Physical iOS builds default to online attach mode so
SpringBoard launches can pair and connect to remote Morino desktop hosts.

Usage:

    python3 packaging/ios_device_package.py                        # build dist, sign, install & launch on iPhone-texas
    python3 packaging/ios_device_package.py --device iPhone-texas  # explicit device name or UDID
    python3 packaging/ios_device_package.py --no-install           # only build, sign, and produce Morino.ipa
    python3 packaging/ios_device_package.py --no-launch            # install without launching
    python3 packaging/ios_device_package.py --profile release      # dev | release | dist (default: dist)
"""

import argparse
import hashlib
import json
import os
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path

import apple_icons
import bundle_ids
import bundled_fonts

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "target/distribution/morino-client-ios"
APP = OUT / "Morino.app"
IPA = OUT / "Morino.ipa"
ENTITLEMENTS = OUT / "Morino.entitlements"
PACKAGE = "morino-client"
BIN = "morino"
TRIPLE = "aarch64-apple-ios"
BUNDLE_ID = bundle_ids.resolve_mobile_bundle_id("ios")
EXECUTABLE = "Morino"
DEFAULT_DEVICE = "iPhone-texas"
PROVISIONING_DIRS = (
    Path.home() / "Library/Developer/Xcode/UserData/Provisioning Profiles",
    Path.home() / "Library/MobileDevice/Provisioning Profiles",
)
VERSION = re.search(
    r'(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"',
    (ROOT / "Cargo.toml").read_text(),
).group(1)

PRIVACY_MANIFEST = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>NSPrivacyAccessedAPITypes</key>
\t<array>
\t\t<dict>
\t\t\t<key>NSPrivacyAccessedAPIType</key>
\t\t\t<string>NSPrivacyAccessedAPICategoryFileTimestamp</string>
\t\t\t<key>NSPrivacyAccessedAPITypeReasons</key>
\t\t\t<array>
\t\t\t\t<string>C617.1</string>
\t\t\t</array>
\t\t</dict>
\t\t<dict>
\t\t\t<key>NSPrivacyAccessedAPIType</key>
\t\t\t<string>NSPrivacyAccessedAPICategorySystemBootTime</string>
\t\t\t<key>NSPrivacyAccessedAPITypeReasons</key>
\t\t\t<array>
\t\t\t\t<string>35F9.1</string>
\t\t\t</array>
\t\t</dict>
\t</array>
</dict>
</plist>
"""


def run(*args, **kw):
    return subprocess.check_output([str(a) for a in args], text=True, **kw).strip()


def run_bytes(*args, **kw):
    return subprocess.check_output([str(a) for a in args], **kw)


def sdk_info():
    return (
        run("xcrun", "--sdk", "iphoneos", "--show-sdk-version"),
        run("xcrun", "--sdk", "iphoneos", "--show-sdk-build-version"),
        run("xcrun", "--sdk", "iphoneos", "--show-sdk-path"),
    )


def xcode_info():
    out = run("xcodebuild", "-version")
    lines = out.splitlines()
    ver_match = re.search(r"(\d+)\.(\d+)", lines[0]) if lines else None
    dt_xcode = (
        f"{int(ver_match.group(1)):02d}{int(ver_match.group(2)):02d}"
        if ver_match
        else "2700"
    )
    build_match = re.search(r"Build version\s+(\S+)", out)
    dt_xcode_build = build_match.group(1) if build_match else ""
    return dt_xcode, dt_xcode_build


def resolve_device(selector):
    with tempfile.NamedTemporaryFile(suffix=".json", delete=False) as tmp:
        json_path = Path(tmp.name)
    try:
        subprocess.run(
            ["xcrun", "devicectl", "list", "devices", "--json-output", str(json_path)],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        data = json.loads(json_path.read_text())
    finally:
        json_path.unlink(missing_ok=True)
    devices = data.get("result", {}).get("devices", [])
    matches = []
    for entry in devices:
        hw = entry.get("hardwareProperties", {})
        props = entry.get("deviceProperties", {})
        if hw.get("reality") != "physical":
            continue
        name = props.get("name", "")
        identifier = entry.get("identifier", "")
        udid = hw.get("udid", "")
        if selector in (name, identifier, udid):
            matches.append((name, identifier, udid))
    if not matches:
        raise SystemExit(f"no physical device matches {selector!r}")
    name, identifier, udid = matches[0]
    print(f"Device: {name} (UDID {udid}, id {identifier})")
    return name, identifier, udid


def parse_profile(path: Path):
    raw = run_bytes("security", "cms", "-D", "-i", str(path))
    return plistlib.loads(raw)


def valid_identities():
    out = run("security", "find-identity", "-v", "-p", "codesigning")
    found = {}
    for match in re.finditer(r'([0-9A-F]{40})\s+"([^"]+)"', out):
        found[match.group(1)] = match.group(2)
    return found


def resolve_signing(udid: str, profile_override: Path | None, sign_override: str | None):
    identities = valid_identities()
    if not identities:
        raise SystemExit("no valid code signing identities found in keychain")

    candidates = []
    if profile_override is not None:
        if not profile_override.is_file():
            raise SystemExit(f"provisioning profile not found: {profile_override}")
        candidates.append(profile_override)
    else:
        for directory in PROVISIONING_DIRS:
            if directory.is_dir():
                candidates.extend(sorted(directory.glob("*.mobileprovision")))

    now = datetime.now(timezone.utc)
    best = None
    for path in candidates:
        try:
            profile = parse_profile(path)
        except subprocess.CalledProcessError:
            continue
        entitlements = profile.get("Entitlements", {})
        app_id = entitlements.get("application-identifier", "")
        if not (app_id.endswith(f".{BUNDLE_ID}") or app_id.endswith(".*")):
            continue
        exp = profile.get("ExpirationDate")
        if isinstance(exp, datetime):
            exp_utc = exp.replace(tzinfo=timezone.utc) if exp.tzinfo is None else exp
            if exp_utc <= now:
                continue
        provisioned = profile.get("ProvisionedDevices") or []
        if udid not in provisioned and not profile.get("ProvisionsAllDevices"):
            continue
        profile_certs = {
            hashlib.sha1(cert).hexdigest().upper()
            for cert in profile.get("DeveloperCertificates", [])
        }
        matched_sha = None
        if sign_override:
            for sha, label in identities.items():
                if sign_override in (sha, label) and sha in profile_certs:
                    matched_sha = sha
                    break
        else:
            for sha in identities:
                if sha in profile_certs:
                    matched_sha = sha
                    break
        if matched_sha is None:
            continue
        exact_match = app_id.endswith(f".{BUNDLE_ID}")
        score = (1 if exact_match else 0, exp.timestamp() if isinstance(exp, datetime) else 0)
        if best is None or score > best[0]:
            best = (score, path, profile, matched_sha, identities[matched_sha])

    if best is None:
        raise SystemExit(
            f"no valid provisioning profile & signing identity for {BUNDLE_ID} on {udid}"
        )
    _, profile_path, profile, cert_sha, cert_label = best
    print(f"Profile: {profile.get('Name')} ({profile_path.name})")
    print(f"Identity: {cert_label} ({cert_sha})")
    return profile_path, profile, cert_sha


def build(profile_name: str, sdk_path: str):
    cmd = [
        "cargo",
        "build",
        "--package",
        PACKAGE,
        "--bin",
        BIN,
        "--target",
        TRIPLE,
        "--no-default-features",
    ]
    if profile_name == "release":
        cmd.append("--release")
    elif profile_name == "dist":
        cmd.extend(["--profile", "dist"])
    elif profile_name != "dev":
        raise SystemExit(f"unsupported profile: {profile_name}")

    env = dict(os.environ)
    env["SDKROOT"] = sdk_path
    env.setdefault("IPHONEOS_DEPLOYMENT_TARGET", "17.0")
    env["MORINO_IOS_BUNDLE_ID"] = BUNDLE_ID
    env["MORINO_BUNDLE_ID"] = BUNDLE_ID
    print(f"$ {' '.join(cmd)}")
    subprocess.run(cmd, cwd=ROOT, check=True, env=env)
    target_sub = "debug" if profile_name == "dev" else profile_name
    binary = ROOT / "target" / TRIPLE / target_sub / BIN
    if not binary.is_file():
        raise SystemExit(f"the build produced no iOS binary at {binary}")
    return binary


def info_plist(sdk_version: str, sdk_build: str, build_number: str):
    dt_xcode, dt_xcode_build = xcode_info()
    return {
        "CADisableMinimumFrameDurationOnPhone": True,
        "CFBundleDevelopmentRegion": "en",
        "CFBundleLocalizations": ["en", "zh-Hans"],
        "CFBundleDisplayName": "Morino",
        "CFBundleExecutable": EXECUTABLE,
        "CFBundleIdentifier": BUNDLE_ID,
        "CFBundleName": "Morino",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": VERSION,
        "CFBundleSupportedPlatforms": ["iPhoneOS"],
        "CFBundleVersion": str(build_number),
        "DTCompiler": "com.apple.compilers.llvm.clang.1_0",
        "DTPlatformBuild": sdk_build,
        "DTPlatformName": "iphoneos",
        "DTPlatformVersion": sdk_version,
        "DTSDKBuild": sdk_build,
        "DTSDKName": f"iphoneos{sdk_version}",
        "DTXcode": dt_xcode,
        "DTXcodeBuild": dt_xcode_build,
        "LSRequiresIPhoneOS": True,
        "MinimumOSVersion": "17.0",
        "NSAppTransportSecurity": {"NSAllowsLocalNetworking": True},
        "NSBonjourServices": ["_morino._tcp"],
        "NSLocalNetworkUsageDescription": (
            "Morino discovers and pairs with nearby Morino desktop hosts on your local network."
        ),
        "UIApplicationSupportsMultipleScenes": False,
        "UIDeviceFamily": [1, 2],
        "UILaunchScreen": {},
        "UIRequiredDeviceCapabilities": ["arm64"],
        "UISupportedInterfaceOrientations": [
            "UIInterfaceOrientationPortrait",
            "UIInterfaceOrientationLandscapeLeft",
            "UIInterfaceOrientationLandscapeRight",
        ],
        "UISupportedInterfaceOrientations~ipad": [
            "UIInterfaceOrientationPortrait",
            "UIInterfaceOrientationPortraitUpsideDown",
            "UIInterfaceOrientationLandscapeLeft",
            "UIInterfaceOrientationLandscapeRight",
        ],
    }


def assemble(binary: Path, profile_path: Path, sdk_version: str, sdk_build: str, build_number: str):
    OUT.mkdir(parents=True, exist_ok=True)
    if APP.exists():
        shutil.rmtree(APP)
    (APP / "nsh/assets").mkdir(parents=True)
    bundled_fonts.install_bundled_fonts(APP)
    staged = APP / EXECUTABLE
    shutil.copy2(binary, staged)
    staged.chmod(0o755)
    (APP / "nsh/app.json").write_text(
        json.dumps(
            {
                "id": BUNDLE_ID,
                "name": "Morino",
                "dataDir": "${homeDir}/.morino/client/shell",
                "window": {
                    "defaultSize": {"width": 1180, "height": 780},
                    "restoreBounds": True,
                },
            }
        )
    )
    (APP / "PrivacyInfo.xcprivacy").write_text(PRIVACY_MANIFEST)
    shutil.copy2(profile_path, APP / "embedded.mobileprovision")
    icon_plist = apple_icons.install_ios_icon(APP, simulator=False)
    plist = info_plist(sdk_version, sdk_build, build_number)
    plist.update(icon_plist)
    with (APP / "Info.plist").open("wb") as stream:
        plistlib.dump(plist, stream, sort_keys=True)
    return APP


def sign(profile: dict, cert_sha: str):
    entitlements = profile.get("Entitlements", {})
    with ENTITLEMENTS.open("wb") as stream:
        plistlib.dump(entitlements, stream, sort_keys=True)
    subprocess.run(
        [
            "codesign",
            "--force",
            "--sign",
            cert_sha,
            "--entitlements",
            str(ENTITLEMENTS),
            "--generate-entitlement-der",
            str(APP),
        ],
        check=True,
    )
    subprocess.run(["codesign", "--verify", "--deep", "--strict", str(APP)], check=True)


def write_ipa():
    if IPA.exists():
        IPA.unlink()
    with tempfile.TemporaryDirectory(prefix="morino-ipa-") as tmp:
        payload = Path(tmp) / "Payload"
        payload.mkdir()
        subprocess.run(["ditto", str(APP), str(payload / APP.name)], check=True)
        subprocess.run(
            ["ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", str(payload), str(IPA)],
            check=True,
        )
    print(f"IPA: {IPA} ({IPA.stat().st_size / (1024 * 1024):.1f} MB)")


def install_and_launch(device_id: str, should_launch: bool):
    print(f"Installing {APP} onto {device_id} (in-place upgrade)...")
    subprocess.run(
        ["xcrun", "devicectl", "device", "install", "app", "--device", device_id, str(APP)],
        check=True,
    )
    apps_out = run("xcrun", "devicectl", "device", "info", "apps", "--device", device_id)
    if BUNDLE_ID not in apps_out:
        raise SystemExit(f"{BUNDLE_ID} not listed on device after install")
    print(f"Installed {BUNDLE_ID} on {device_id}")
    if should_launch:
        proc = subprocess.run(
            ["xcrun", "devicectl", "device", "process", "launch", "--device", device_id, BUNDLE_ID],
            text=True,
            capture_output=True,
            check=False,
        )
        if proc.returncode == 0:
            print(proc.stdout.strip())
        else:
            print(
                f"Note: launch returned {proc.returncode} (device screen may be locked): "
                f"{(proc.stderr or proc.stdout).strip()}"
            )


def main():
    global BUNDLE_ID
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--device", default=DEFAULT_DEVICE, help=f"device name or UDID (default: {DEFAULT_DEVICE})")
    parser.add_argument("--bundle-id", default=None, help="explicit iOS bundle ID (default: MORINO_IOS_BUNDLE_ID / MORINO_MOBILE_BUNDLE_ID / app.morino.mobile)")
    parser.add_argument("--profile", default="dist", choices=("dev", "release", "dist"), help="Cargo profile (default: dist)")
    parser.add_argument("--profile-file", type=Path, default=None, help="explicit .mobileprovision path")
    parser.add_argument("--sign", default=None, help="explicit signing identity SHA1 or name")
    parser.add_argument("--build-number", default="1", help="CFBundleVersion (default: 1)")
    parser.add_argument("--no-install", action="store_true", help="only build, sign, and write Morino.ipa")
    parser.add_argument("--no-launch", action="store_true", help="install without launching")
    args = parser.parse_args()
    BUNDLE_ID = bundle_ids.resolve_mobile_bundle_id("ios", override=args.bundle_id)

    sdk_version, sdk_build, sdk_path = sdk_info()
    _, device_id, udid = resolve_device(args.device)
    profile_path, profile, cert_sha = resolve_signing(udid, args.profile_file, args.sign)
    binary = build(args.profile, sdk_path)
    assemble(binary, profile_path, sdk_version, sdk_build, args.build_number)
    sign(profile, cert_sha)
    write_ipa()
    print(f"App: {APP}")
    if args.no_install:
        return 0
    install_and_launch(device_id, not args.no_launch)
    return 0


if __name__ == "__main__":
    sys.exit(main())
