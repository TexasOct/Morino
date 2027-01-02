#!/usr/bin/env python3
"""Run real-path iOS sandbox verification inside a booted iOS Simulator.

Stage 1 builds `morino-paths` unit tests for `aarch64-apple-ios-sim` and
executes the binary directly inside CoreSimulator via `xcrun simctl spawn` with
a read-only (`0555`) `SIMCTL_CHILD_HOME` container (using an un-canonicalized
`/tmp/...` symlink path and no pre-created `Library/Application Support`).

Stage 2 builds and installs `Morino.app` via `packaging/ios_sim_package.py`,
locks its real simulator app container root to `0555`, launches in online mode
(`MORINO_IOS_OFFLINE_PREVIEW=0`), verifies the app stays alive, and asserts
`<container>/.morino` is never created.

Usage:

    python3 scripts/test_ios_sim.py
    python3 scripts/test_ios_sim.py --paths-only
    python3 scripts/test_ios_sim.py --skip-app
    python3 scripts/test_ios_sim.py --device <UDID|name>
"""

import argparse
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "packaging"))
import bundle_ids  # noqa: E402

DEFAULT_DEVICE_NAME = "iPhone 18 Pro"
DEFAULT_DEVICE_UDID = "F354D35A-FCF1-458B-BBBA-AA63D32622FE"
TRIPLE = "aarch64-apple-ios-sim"
BUNDLE_ID = bundle_ids.resolve_mobile_bundle_id("ios")
EXECUTABLE = "Morino"


def run_out(*args, env=None):
    return subprocess.check_output(
        [str(a) for a in args], text=True, env=env
    ).strip()


def resolve_device(selector):
    listed = json.loads(
        run_out("xcrun", "simctl", "list", "devices", "available", "--json")
    )["devices"]
    matches = [
        (runtime, entry)
        for runtime, devices in listed.items()
        for entry in devices
        if selector in (entry["udid"], entry["name"])
    ]
    if not matches:
        raise SystemExit(f"no available simulator matches {selector!r}")
    runtime, entry = next(
        (match for match in matches if match[1]["state"] == "Booted"), matches[0]
    )
    print(f"Simulator: {entry['name']} ({runtime.rsplit('.', 1)[-1]}, {entry['udid']})")
    return entry["udid"]


def ensure_booted(udid):
    listed = json.loads(
        run_out("xcrun", "simctl", "list", "devices", "--json")
    )["devices"]
    for devices in listed.values():
        for entry in devices:
            if entry["udid"] == udid and entry["state"] == "Booted":
                return
    subprocess.run(["xcrun", "simctl", "boot", udid], check=True)
    subprocess.run(["xcrun", "simctl", "bootstatus", udid, "-b"], check=True)


def build_paths_test_binary():
    sdk = run_out("xcrun", "--sdk", "iphonesimulator", "--show-sdk-path")
    env = dict(os.environ)
    env["SDKROOT"] = sdk
    cmd = [
        "cargo",
        "test",
        "-p",
        "morino-paths",
        "--lib",
        "--target",
        TRIPLE,
        "--no-run",
        "--message-format=json",
        "--locked",
        "--offline",
    ]
    print(f"$ {' '.join(cmd)}")
    proc = subprocess.run(
        cmd, cwd=ROOT, env=env, text=True, capture_output=True, check=False
    )
    if proc.returncode != 0:
        sys.stderr.write(proc.stderr)
        sys.exit(proc.returncode)
    executable = None
    for line in proc.stdout.splitlines():
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        if (
            msg.get("reason") == "compiler-artifact"
            and msg.get("target", {}).get("name") == "morino_paths"
            and msg.get("executable")
        ):
            executable = Path(msg["executable"])
    if executable is None or not executable.is_file():
        raise SystemExit("cargo did not emit an morino-paths test executable")
    return executable


def run_stage1_paths(udid):
    print("\n=== Stage 1: morino-paths on aarch64-apple-ios-sim (read-only HOME) ===")
    executable = build_paths_test_binary()
    # Intentionally stay under `/tmp` (symlink to `/private/tmp` on macOS) so
    # path validation sees a real system alias like `/var/mobile/...` on iOS.
    base = Path(tempfile.mkdtemp(prefix="morino-ios-sim-home-", dir="/tmp"))
    home = base / "container"
    try:
        for sub in ("Documents", "Library", "Library/Caches", "tmp"):
            path = home / sub
            path.mkdir(parents=True, exist_ok=True)
            os.chmod(path, 0o755)
        os.chmod(home, 0o555)

        env = dict(os.environ)
        env["SIMCTL_CHILD_HOME"] = str(home)
        env["SIMCTL_CHILD_MORINO_IOS_READONLY_HOME_TEST"] = "1"
        cmd = ["xcrun", "simctl", "spawn", udid, str(executable)]
        print(f"$ SIMCTL_CHILD_HOME={home} {' '.join(cmd)}")
        proc = subprocess.run(cmd, env=env, check=False)
        if proc.returncode != 0:
            raise SystemExit(
                f"Stage 1 failed inside simulator (exit {proc.returncode})"
            )

        creds_dir = home / "Library/Application Support/Morino/client/paired-credentials"
        if not creds_dir.is_dir():
            raise SystemExit(f"expected directory not created: {creds_dir}")
        mode = stat.S_IMODE(creds_dir.stat().st_mode)
        if mode != 0o700:
            raise SystemExit(f"expected mode 0o700 on {creds_dir}, got {oct(mode)}")
        if (home / ".morino").exists():
            raise SystemExit("legacy $HOME/.morino must not be created on iOS")
        print(f"PASS Stage 1: {creds_dir} created (mode {oct(mode)}), no .morino")
    finally:
        if home.exists():
            os.chmod(home, 0o755)
        shutil.rmtree(base, ignore_errors=True)


def newest_crash():
    directory = Path.home() / "Library/Logs/DiagnosticReports"
    candidates = sorted(
        directory.glob(f"{EXECUTABLE}-*.ips"), key=lambda p: p.stat().st_mtime
    )
    return candidates[-1] if candidates else None


def run_stage2_app(udid, release):
    print("\n=== Stage 2: Morino.app online launch (read-only app container) ===")
    pkg_cmd = [
        sys.executable,
        str(ROOT / "packaging/ios_sim_package.py"),
        "--no-launch",
        "--device",
        udid,
    ]
    if release:
        pkg_cmd.append("--release")
    subprocess.run(pkg_cmd, cwd=ROOT, check=True)
    app = ROOT / "target/distribution/morino-client-ios-sim/Morino.app"
    subprocess.run(["xcrun", "simctl", "install", udid, str(app)], check=True)

    container = Path(run_out("xcrun", "simctl", "get_app_container", udid, BUNDLE_ID, "data"))
    print(f"App container: {container}")
    original_mode = stat.S_IMODE(container.stat().st_mode)
    legacy = container / ".morino"
    if legacy.exists():
        shutil.rmtree(legacy)
    morino_support = container / "Library/Application Support/Morino"
    if morino_support.exists():
        shutil.rmtree(morino_support)
    try:
        os.chmod(container, 0o555)
        env = dict(os.environ)
        env["SIMCTL_CHILD_MORINO_IOS_OFFLINE_PREVIEW"] = "0"
        launch = run_out(
            "xcrun",
            "simctl",
            "launch",
            "--terminate-running-process",
            udid,
            BUNDLE_ID,
            env=env,
        )
        print(launch)
        time.sleep(4.0)
        listed = subprocess.run(
            ["xcrun", "simctl", "spawn", udid, "launchctl", "list"],
            text=True,
            capture_output=True,
            check=False,
        )
        if BUNDLE_ID not in listed.stdout:
            crash = newest_crash()
            if crash:
                print(f"Crash log: {crash}")
                print("\n".join(crash.read_text().splitlines()[:40]))
            raise SystemExit(f"{BUNDLE_ID} exited under read-only container")
        if legacy.exists():
            raise SystemExit(f"legacy path created on iOS: {legacy}")
        app_support = container / "Library/Application Support"
        if not app_support.exists():
            print("Note: Library/Application Support not yet created during idle startup")
        print(f"PASS Stage 2: {BUNDLE_ID} stayed running with 0o555 container, no .morino")
    finally:
        subprocess.run(["xcrun", "simctl", "terminate", udid, BUNDLE_ID], check=False)
        os.chmod(container, original_mode)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--device",
        default=DEFAULT_DEVICE_UDID,
        help=f"simulator UDID or name (default: {DEFAULT_DEVICE_NAME})",
    )
    parser.add_argument("--paths-only", action="store_true", help="only run Stage 1")
    parser.add_argument("--skip-app", action="store_true", help="skip Stage 2 app launch")
    parser.add_argument("--release", action="store_true", help="build release Morino.app")
    args = parser.parse_args()

    udid = resolve_device(args.device)
    ensure_booted(udid)
    run_stage1_paths(udid)
    if not args.paths_only and not args.skip_app:
        run_stage2_app(udid, args.release)
    return 0


if __name__ == "__main__":
    sys.exit(main())
