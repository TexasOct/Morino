#!/usr/bin/env python3
"""Compile Morino's shared Light/Dark/Tinted Icon Composer bundle with actool."""

import plistlib
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ICON_BUNDLE = ROOT / "assets/icons/morino/platforms/AppIcon.icon"
APP_ICON_NAME = "AppIcon"
DEFAULT_MACOS_ICON_PLIST = {
    "CFBundleIconFile": APP_ICON_NAME,
    "CFBundleIconName": APP_ICON_NAME,
}
DEFAULT_IOS_ICON_PLIST = {
    "CFBundleIcons": {
        "CFBundlePrimaryIcon": {
            "CFBundleIconFiles": ["AppIcon60x60"],
            "CFBundleIconName": APP_ICON_NAME,
        }
    },
    "CFBundleIcons~ipad": {
        "CFBundlePrimaryIcon": {
            "CFBundleIconFiles": ["AppIcon60x60", "AppIcon76x76"],
            "CFBundleIconName": APP_ICON_NAME,
        }
    },
}


def _default_run(*args, **kwargs):
    return subprocess.check_output([str(a) for a in args], text=True, **kwargs).strip()


def _compile_icon(
    output_dir: Path,
    *,
    platform: str,
    minimum_deployment_target: str,
    target_devices=(),
    run_cmd=None,
    default_plist: dict,
) -> dict:
    if not ICON_BUNDLE.is_dir():
        raise RuntimeError(f"Missing Icon Composer bundle: {ICON_BUNDLE}")
    output_dir.mkdir(parents=True, exist_ok=True)
    runner = run_cmd or _default_run
    with tempfile.TemporaryDirectory(prefix="morino-actool-") as tmp:
        partial_plist = Path(tmp) / "partial.plist"
        cmd = [
            "xcrun",
            "actool",
            ICON_BUNDLE,
            "--compile",
            output_dir,
            "--platform",
            platform,
        ]
        for device in target_devices:
            cmd.extend(["--target-device", device])
        cmd.extend(
            [
                "--minimum-deployment-target",
                minimum_deployment_target,
                "--app-icon",
                APP_ICON_NAME,
                "--enable-on-demand-resources",
                "NO",
                "--output-partial-info-plist",
                partial_plist,
                "--output-format",
                "human-readable-text",
            ]
        )
        runner(*cmd)
        if partial_plist.is_file():
            with partial_plist.open("rb") as stream:
                return plistlib.load(stream)
        return dict(default_plist)


def install_macos_icon(
    app_bundle: Path,
    *,
    run_cmd=None,
    minimum_deployment_target: str = "14.0",
) -> dict:
    """Compile AppIcon.icon into a macOS .app bundle and merge Info.plist keys."""
    resources = app_bundle / "Contents/Resources"
    partial = _compile_icon(
        resources,
        platform="macosx",
        minimum_deployment_target=minimum_deployment_target,
        run_cmd=run_cmd,
        default_plist=DEFAULT_MACOS_ICON_PLIST,
    )
    for required in ("Assets.car", f"{APP_ICON_NAME}.icns"):
        path = resources / required
        if not path.is_file():
            raise RuntimeError(f"actool did not produce required macOS icon artifact: {path}")
    info_path = app_bundle / "Contents/Info.plist"
    with info_path.open("rb") as stream:
        info = plistlib.load(stream)
    info.update(partial)
    with info_path.open("wb") as stream:
        plistlib.dump(info, stream, sort_keys=True)
    return partial


def install_ios_icon(
    app_bundle: Path,
    *,
    simulator: bool,
    merge_plist: bool = False,
    run_cmd=None,
    minimum_deployment_target: str = "17.0",
) -> dict:
    """Compile AppIcon.icon into an iOS .app bundle and return (or merge) Info.plist keys."""
    if merge_plist:
        for stale in list(app_bundle.glob("AppIcon*.png")):
            stale.unlink(missing_ok=True)
        (app_bundle / "Assets.car").unlink(missing_ok=True)
    platform = "iphonesimulator" if simulator else "iphoneos"
    partial = _compile_icon(
        app_bundle,
        platform=platform,
        minimum_deployment_target=minimum_deployment_target,
        target_devices=("iphone", "ipad"),
        run_cmd=run_cmd,
        default_plist=DEFAULT_IOS_ICON_PLIST,
    )
    assets_car = app_bundle / "Assets.car"
    if not assets_car.is_file():
        raise RuntimeError(f"actool did not produce required iOS Assets.car: {assets_car}")
    if merge_plist:
        info_path = app_bundle / "Info.plist"
        with info_path.open("rb") as stream:
            info = plistlib.load(stream)
        info.pop("CFBundleIconFile", None)
        info.pop("CFBundleIconFiles", None)
        info.update(partial)
        with info_path.open("wb") as stream:
            plistlib.dump(info, stream, sort_keys=True)
    return partial
