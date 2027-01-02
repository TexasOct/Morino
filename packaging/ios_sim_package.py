#!/usr/bin/env python3
"""Package and launch the Morino client on an iOS Simulator for UI checks.

The mobile client is client-only: `Morino.app` links the app crate and NSH's
UIKit runtime, never `morino-daemon-manager`, the daemon or the supervisor.
It starts into the style preview (shell, sidebar, pages, composer) with no
endpoint configured; a daemon can be attached later.

Usage:

    python3 packaging/ios_sim_package.py                # build, sign, boot, install, launch
    python3 packaging/ios_sim_package.py --no-launch    # only build and sign Morino.app
    python3 packaging/ios_sim_package.py --release      # optimized runner
"""

import argparse
import json
import os
import plistlib
import re
import shutil
import stat
import subprocess
import sys
import time
from pathlib import Path

import apple_icons
import bundled_fonts

import bundle_ids

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "target/distribution/morino-client-ios-sim"
APP = OUT / "Morino.app"
PACKAGE = "morino-client"
BIN = "morino"
TRIPLE = "aarch64-apple-ios-sim"
BUNDLE_ID = bundle_ids.resolve_mobile_bundle_id("ios")
EXECUTABLE = "Morino"
IOS_ICON_DIR = ROOT / "assets/icons/morino/platforms/ios-icons"
IOS_ICON_FILES = (
    "AppIcon60x60@2x.png",
    "AppIcon60x60@3x.png",
    "AppIcon76x76@2x~ipad.png",
    "AppIcon83.5x83.5@2x~ipad.png",
)
# The style and safe-area target the client is inspected on.
DEVICE_NAME = "iPhone 18 Pro"
DEVICE_UDID = "F354D35A-FCF1-458B-BBBA-AA63D32622FE"
SCREENSHOT = Path("/tmp/morino-ios-sim.png")
DRAFT_SCREENSHOT = Path("/tmp/morino-ios-sim-draft.png")
# The workspace version, without a TOML parser: `tomllib` needs Python 3.11 and
# the system interpreter on macOS is older.
VERSION = re.search(
    r'(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"',
    (ROOT / "Cargo.toml").read_text(),
).group(1)


def run(*args, **kw):
    return subprocess.check_output([str(a) for a in args], text=True, **kw).strip()


def capture(*args, **kw):
    return subprocess.run([str(a) for a in args], text=True, capture_output=True, **kw)


def sdk_version():
    try:
        return run("xcrun", "--sdk", "iphonesimulator", "--show-sdk-version")
    except (subprocess.CalledProcessError, FileNotFoundError):
        return "27.0"


def build(release):
    """Build the client's iOS binary for the simulator, returning its path."""
    kwargs = [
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
    if release:
        kwargs.append("--release")
    # rustc links with `SDKROOT` when it is set, and a shell that points it at
    # the macOS SDK fails the UIKit link; the simulator SDK is what this build
    # needs.
    env = dict(os.environ)
    env["SDKROOT"] = run("xcrun", "--sdk", "iphonesimulator", "--show-sdk-path")
    env["MORINO_IOS_BUNDLE_ID"] = BUNDLE_ID
    env["MORINO_BUNDLE_ID"] = BUNDLE_ID
    print(f"$ {' '.join(kwargs)}")
    subprocess.run([str(a) for a in kwargs], cwd=ROOT, check=True, env=env)
    profile = "release" if release else "debug"
    binary = ROOT / "target" / TRIPLE / profile / BIN
    if not binary.is_file():
        raise SystemExit(f"the build produced no client binary at {binary}")
    return binary


def info_plist():
    """A simulator app bundle's Info.plist: the identity, the device families and
    the local-network allowance a daemon connection will need later."""
    sdk = sdk_version()
    return {
        "CFBundleDevelopmentRegion": "en",
        "CFBundleLocalizations": ["en", "zh-Hans"],
        "CFBundleDisplayName": "Morino",
        "CFBundleExecutable": EXECUTABLE,
        "CFBundleIcons": {
            "CFBundlePrimaryIcon": {
                "CFBundleIconFiles": ["AppIcon60x60"],
                "CFBundleIconName": "AppIcon",
            }
        },
        "CFBundleIcons~ipad": {
            "CFBundlePrimaryIcon": {
                "CFBundleIconFiles": ["AppIcon60x60", "AppIcon76x76", "AppIcon83.5x83.5"],
                "CFBundleIconName": "AppIcon",
            }
        },
        "CFBundleIdentifier": BUNDLE_ID,
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleName": "Morino",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": VERSION,
        "CFBundleVersion": "1",
        "CFBundleSupportedPlatforms": ["iPhoneSimulator"],
        "DTPlatformName": "iphonesimulator",
        "DTSDKName": f"iphonesimulator{sdk}",
        "LSRequiresIPhoneOS": True,
        "MinimumOSVersion": "17.0",
        "NSAppTransportSecurity": {"NSAllowsLocalNetworking": True},
        "NSBonjourServices": ["_morino._tcp"],
        "NSLocalNetworkUsageDescription": "Morino discovers and pairs with nearby Morino desktop hosts on your local network.",
        "UIDeviceFamily": [1, 2],
        "UILaunchScreen": {},
        "UIRequiresFullScreen": False,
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


def assemble(binary):
    """Lay the bundle out and write its Info.plist."""
    if APP.exists():
        shutil.rmtree(APP)
    # NSH's runner looks for the app's resources beside the executable
    # (`Morino.app/nsh/assets`), including build-fetched fonts from `ui/kit`.
    (APP / "nsh/assets").mkdir(parents=True)
    bundled_fonts.install_bundled_fonts(APP)
    staged = APP / EXECUTABLE
    shutil.copy2(binary, staged)
    staged.chmod(0o755)
    icon_plist = apple_icons.install_ios_icon(APP, simulator=True)
    (APP / "PkgInfo").write_text("APPL????")
    plist = info_plist()
    plist.update(icon_plist)
    with (APP / "Info.plist").open("wb") as f:
        plistlib.dump(plist, f, sort_keys=True)
    return APP


def sign():
    """Ad-hoc signing: a simulator app needs a signature, not a certificate."""
    subprocess.run(
        [
            "codesign",
            "--force",
            "--sign",
            "-",
            "--timestamp=none",
            APP,
        ],
        check=True,
    )
    subprocess.run(["codesign", "--verify", "--strict", APP], check=True)


def device(selector):
    """Resolve a simulator UDID or name to its UDID, preferring a booted one."""
    listed = json.loads(
        run("xcrun", "simctl", "list", "devices", "available", "--json")
    )["devices"]
    matches = [
        (runtime, entry)
        for runtime, devices in listed.items()
        for entry in devices
        if selector in (entry["udid"], entry["name"])
    ]
    if not matches:
        raise SystemExit(f"no available simulator is named {selector!r}")
    runtime, entry = next(
        (match for match in matches if match[1]["state"] == "Booted"), matches[0]
    )
    print(f"Simulator: {entry['name']} ({runtime.rsplit('.', 1)[-1]}, {entry['udid']})")
    return entry["udid"]


def open_simulator():
    """Show the simulator window. Headless `simctl` needs it not to be open."""
    developer = run("xcode-select", "-p") if shutil.which("xcode-select") else ""
    app = Path(developer) / "Applications/Simulator.app" if developer else None
    if app is not None and app.exists():
        subprocess.run(["open", str(app)], check=False)
    else:
        subprocess.run(["open", "-a", "Simulator"], check=False)


def boot(udid):
    state = capture("xcrun", "simctl", "list", "devices", "--json")
    listed = json.loads(state.stdout)["devices"] if state.returncode == 0 else {}
    for devices in listed.values():
        for entry in devices:
            if entry["udid"] == udid and entry["state"] == "Booted":
                print(f"Simulator already booted: {udid}")
                return
    subprocess.run(["xcrun", "simctl", "boot", udid], check=True)
    open_simulator()
    subprocess.run(["xcrun", "simctl", "bootstatus", udid, "-b"], check=True)


def install(udid):
    subprocess.run(["xcrun", "simctl", "install", udid, APP], check=True)


def launch(udid, env=None):
    """Launch the app; `env` reaches it as `SIMCTL_CHILD_<NAME>`."""
    command = ["xcrun", "simctl", "launch", "--terminate-running-process", udid, BUNDLE_ID]
    environment = dict(os.environ)
    for key, value in (env or {}).items():
        environment[f"SIMCTL_CHILD_{key}"] = value
    out = run(*command, env=environment)
    print(out)
    return int(out.rsplit(":", 1)[-1])


def running(udid):
    """Whether the simulator lists the app's process after launching."""
    listed = capture("xcrun", "simctl", "spawn", udid, "launchctl", "list")
    return BUNDLE_ID in listed.stdout


def newest_crash():
    """The newest simulator crash report of this app, if any."""
    directory = Path.home() / "Library/Logs/DiagnosticReports"
    candidates = sorted(
        directory.glob(f"{EXECUTABLE}-*.ips"), key=lambda p: p.stat().st_mtime
    )
    return candidates[-1] if candidates else None


def screenshot(udid):
    subprocess.run(["xcrun", "simctl", "io", udid, "screenshot", SCREENSHOT], check=True)
    print(f"Screenshot: {SCREENSHOT}")


def main():
    global BUNDLE_ID, SCREENSHOT
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle-id", default=None, help="explicit iOS bundle ID (default: MORINO_IOS_BUNDLE_ID / MORINO_MOBILE_BUNDLE_ID / app.morino.mobile)")
    parser.add_argument("--release", action="store_true", help="build the optimized runner")
    parser.add_argument("--no-launch", action="store_true", help="only build and sign the app")
    parser.add_argument(
        "--device",
        default=DEVICE_UDID,
        help=f"simulator UDID or name (default: {DEVICE_NAME})",
    )
    parser.add_argument("--screenshot", default=str(SCREENSHOT), help="screenshot path")
    parser.add_argument(
        "--online",
        action="store_true",
        help="launch with MORINO_IOS_OFFLINE_PREVIEW=0 and skip draft preview",
    )
    parser.add_argument(
        "--readonly-home",
        action="store_true",
        help="lock the simulator app container root to 0555 to mirror physical iOS",
    )
    parser.add_argument("--wait", type=float, default=5.0, help="seconds before checking the launch")
    args = parser.parse_args()

    SCREENSHOT = Path(args.screenshot)
    BUNDLE_ID = bundle_ids.resolve_mobile_bundle_id("ios", override=args.bundle_id)

    udid = device(args.device)
    binary = build(args.release)
    assemble(binary)
    sign()
    print(f"App: {APP}")
    if args.no_launch:
        return 0

    boot(udid)
    install(udid)
    container = Path(run("xcrun", "simctl", "get_app_container", udid, BUNDLE_ID, "data"))
    original_mode = stat.S_IMODE(container.stat().st_mode)
    legacy_root = container / ".morino"
    if args.readonly_home:
        if legacy_root.exists():
            shutil.rmtree(legacy_root)
        os.chmod(container, 0o555)
    try:
        launch_env = {"MORINO_IOS_OFFLINE_PREVIEW": "0"} if args.online else None
        pid = launch(udid, launch_env)
        print(f"Launched {BUNDLE_ID} (pid {pid})")
        time.sleep(args.wait)
        if not running(udid):
            crash = newest_crash()
            if crash:
                print(f"Crash log: {crash}")
                print("\n".join(crash.read_text().splitlines()[:40]))
            raise SystemExit(f"{BUNDLE_ID} is not running after launch")
        if legacy_root.exists():
            raise SystemExit(f"legacy path created on iOS: {legacy_root}")
        print(f"{BUNDLE_ID} is running (pid {pid})")
        screenshot(udid)
        if args.online:
            return 0
        # The composer is one action away in the shell; the preview flag opens the
        # draft directly so the style pass can see it (and its keyboard) at once.
        pid = launch(udid, {"MORINO_IOS_PREVIEW_DRAFT": "1"})
        time.sleep(args.wait)
        if not running(udid):
            raise SystemExit(f"{BUNDLE_ID} stopped while opening the draft composer")
        if legacy_root.exists():
            raise SystemExit(f"legacy path created on iOS: {legacy_root}")
        print(f"{BUNDLE_ID} renders the draft composer (pid {pid})")
        subprocess.run(
            ["xcrun", "simctl", "io", udid, "screenshot", DRAFT_SCREENSHOT], check=True
        )
        print(f"Screenshot: {DRAFT_SCREENSHOT}")
        return 0
    finally:
        if args.readonly_home:
            os.chmod(container, original_mode)


if __name__ == "__main__":
    sys.exit(main())
