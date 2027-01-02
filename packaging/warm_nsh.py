"""Build the release runner without signing credentials or published artifacts."""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile
import time

import android_package
import distribute
import ios_package
from release_plugins import release_tsx_catalog_scope


def command(platform, entry, out, version_code):
    if platform == "android":
        return android_package.build_package_command(
            "nsh", entry, out, android_package.DEFAULT_BUNDLE_ID, android_package.VERSION,
            android_package.DEFAULT_ABI, version_code=version_code,
        )
    if platform == "ios":
        return ios_package.build_package_command(
            "nsh", entry, out, ios_package.DEFAULT_BUNDLE_ID, ios_package.VERSION,
            icon_path=ios_package.apple_icons.ICON_BUNDLE,
        )
    return [
        "nsh", "package", "--target", "macos", str(entry), "--out", str(out),
        "--id", distribute.DEFAULT_BUNDLE_ID, "--app-version", distribute.VERSION,
    ]


def warm(platform, benchmark=False, root=distribute.ROOT):
    entry = root / "apps/morino-client"
    config = entry / "nsh.json"
    mobile = {"android": android_package, "ios": ios_package}.get(platform)
    env = os.environ.copy()
    version_code = android_package.resolve_version_code(env) if platform == "android" else None
    if platform == "macos":
        env = distribute.prebuilt.clean_build_env(env)
    if mobile:
        # The host Describe build also sees the release bundle ID.
        env["MORINO_BUNDLE_ID"] = mobile.DEFAULT_BUNDLE_ID
    env.pop("MORINO_OTA_NIGHTLY_IDENTITY", None)
    if platform in ("ios", "macos"):
        # NSH 0.12 restores stale APFS mtimes on rustc hits. Keep Cargo's
        # target artifacts and match the Apple release packaging environment.
        env["NSH_RUSTC_CACHE"] = "0"
    # NSH includes all CARGO_* variables (including CARGO_LOG) in its fingerprint.
    # Only enable NSH verbosity so instrumentation cannot invalidate a snapshot.
    for label in (("first", "repeat") if benchmark else ("warmup",)):
        with tempfile.TemporaryDirectory(prefix="morino-nsh-") as tmp:
            cmd = command(platform, entry, Path(tmp), version_code)
            if benchmark:
                cmd.append("-v")
                if mobile:
                    # Exercise a different package identity on each read-only build.
                    index = cmd.index("--app-version") + 1
                    stamp = "202612010001" if label == "first" else "202612010002"
                    cmd[index] = f"{mobile.VERSION}-nightly.{stamp}"
            original = config.read_bytes() if mobile else None
            try:
                if mobile:
                    mobile.apply_updater_config_to_nsh_json(config, env)
                with release_tsx_catalog_scope(root):
                    start = time.monotonic()
                    subprocess.run(cmd, cwd=root, env=env, check=True)
                    elapsed = time.monotonic() - start
            finally:
                if original is not None and (not config.exists() or config.read_bytes() != original):
                    config.write_bytes(original)
            report = f"NSH {platform} {label} — {elapsed:.1f}s"
            print(report, flush=True)
            if summary := env.get("GITHUB_STEP_SUMMARY"):
                with open(summary, "a", encoding="utf-8") as stream:
                    print(f"- {report}", file=stream)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=("android", "ios", "macos"))
    parser.add_argument("--benchmark", action="store_true")
    args = parser.parse_args()
    warm(args.platform, args.benchmark)
