import json
import plistlib
import tempfile
import unittest
from pathlib import Path

import apple_icons


class AppleIconsTests(unittest.TestCase):
    def test_icon_bundle_declares_light_dark_and_tinted_specializations(self):
        icon_json = apple_icons.ICON_BUNDLE / "icon.json"
        self.assertTrue(icon_json.is_file(), f"missing {icon_json}")
        data = json.loads(icon_json.read_text())

        fills = {
            entry.get("appearance", "default"): entry["value"]["solid"]
            for entry in data["fill-specializations"]
        }
        self.assertIn("default", fills)
        self.assertIn("dark", fills)
        self.assertIn("tinted", fills)
        self.assertNotEqual(fills["default"], fills["dark"])

        layers = data["groups"][0]["layers"]
        self.assertEqual(len(layers), 2)
        for layer in layers:
            asset = apple_icons.ICON_BUNDLE / "Assets" / layer["image-name"]
            self.assertTrue(asset.is_file(), f"missing icon layer asset {asset}")
        self.assertEqual(data["supported-platforms"]["squares"], "shared")

    def test_install_macos_icon_merges_partial_plist(self):
        calls = []

        def fake_run(*args, **kwargs):
            calls.append(args)
            compile_dir = Path(args[args.index("--compile") + 1])
            (compile_dir / "Assets.car").write_bytes(b"car")
            (compile_dir / "AppIcon.icns").write_bytes(b"icns")
            partial = Path(args[args.index("--output-partial-info-plist") + 1])
            with partial.open("wb") as stream:
                plistlib.dump(
                    {"CFBundleIconFile": "AppIcon", "CFBundleIconName": "AppIcon"},
                    stream,
                )
            return ""

        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp) / "Morino.app"
            resources = app / "Contents/Resources"
            resources.mkdir(parents=True)
            info_path = app / "Contents/Info.plist"
            with info_path.open("wb") as stream:
                plistlib.dump({"CFBundleIdentifier": "app.morino.ui"}, stream)

            result = apple_icons.install_macos_icon(app, run_cmd=fake_run)
            self.assertEqual(result["CFBundleIconName"], "AppIcon")
            with info_path.open("rb") as stream:
                info = plistlib.load(stream)
            self.assertEqual(info["CFBundleIdentifier"], "app.morino.ui")
            self.assertEqual(info["CFBundleIconFile"], "AppIcon")
            self.assertEqual(info["CFBundleIconName"], "AppIcon")
            self.assertIn("macosx", calls[0])
            self.assertTrue((resources / "Assets.car").is_file())
            self.assertTrue((resources / "AppIcon.icns").is_file())

    def test_install_ios_icon_targets_iphone_and_ipad(self):
        calls = []

        def fake_run(*args, **kwargs):
            calls.append(args)
            compile_dir = Path(args[args.index("--compile") + 1])
            (compile_dir / "Assets.car").write_bytes(b"car")
            partial = Path(args[args.index("--output-partial-info-plist") + 1])
            with partial.open("wb") as stream:
                plistlib.dump(apple_icons.DEFAULT_IOS_ICON_PLIST, stream)
            return ""

        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp) / "Morino.app"
            app.mkdir()
            partial = apple_icons.install_ios_icon(app, simulator=False, run_cmd=fake_run)
            self.assertEqual(
                partial["CFBundleIcons"]["CFBundlePrimaryIcon"]["CFBundleIconName"],
                "AppIcon",
            )
            self.assertIn("iphoneos", calls[0])
            self.assertIn("iphone", calls[0])
            self.assertIn("ipad", calls[0])
            self.assertTrue((app / "Assets.car").is_file())

    def test_install_ios_icon_merge_plist_updates_info_plist_and_clears_stale_icons(self):
        calls = []

        def fake_run(*args, **kwargs):
            calls.append(args)
            compile_dir = Path(args[args.index("--compile") + 1])
            (compile_dir / "Assets.car").write_bytes(b"car")
            (compile_dir / "AppIcon60x60@2x.png").write_bytes(b"new-icon")
            partial = Path(args[args.index("--output-partial-info-plist") + 1])
            with partial.open("wb") as stream:
                plistlib.dump(apple_icons.DEFAULT_IOS_ICON_PLIST, stream)
            return ""

        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp) / "Morino.app"
            app.mkdir()
            stale = app / "AppIcon-legacy@2x.png"
            stale.write_bytes(b"old")
            info_path = app / "Info.plist"
            with info_path.open("wb") as stream:
                plistlib.dump(
                    {
                        "CFBundleIdentifier": "app.morino.client",
                        "CFBundleIconFile": "LegacyIcon",
                        "CFBundleIconFiles": ["LegacyIcon"],
                    },
                    stream,
                )

            apple_icons.install_ios_icon(
                app, simulator=False, merge_plist=True, run_cmd=fake_run
            )
            self.assertFalse(stale.exists())
            self.assertTrue((app / "Assets.car").is_file())
            self.assertEqual((app / "AppIcon60x60@2x.png").read_bytes(), b"new-icon")
            with info_path.open("rb") as stream:
                info = plistlib.load(stream)
            self.assertEqual(info["CFBundleIdentifier"], "app.morino.client")
            self.assertNotIn("CFBundleIconFile", info)
            self.assertNotIn("CFBundleIconFiles", info)
            self.assertEqual(
                info["CFBundleIcons"]["CFBundlePrimaryIcon"]["CFBundleIconName"],
                "AppIcon",
            )
            self.assertEqual(
                info["CFBundleIcons~ipad"]["CFBundlePrimaryIcon"]["CFBundleIconName"],
                "AppIcon",
            )


if __name__ == "__main__":
    unittest.main()
