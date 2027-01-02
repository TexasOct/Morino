"""Unit tests for Android and iOS mobile packaging helpers."""

import base64
import hashlib
import importlib.util
import json
import os
import plistlib
import stat
import tempfile
import unittest
import zipfile
from pathlib import Path


def load_module(name: str, filename: str):
    path = Path(__file__).with_name(filename)
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


android_pkg = load_module("android_package", "android_package.py")
apple_icons = load_module("apple_icons", "apple_icons.py")
ios_pkg = load_module("ios_package", "ios_package.py")


class AndroidPackageTests(unittest.TestCase):
    def test_debug_package_writes_apk_sums_and_provenance(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out_dir = root / "out"
            recorded = {}

            def fake_run(cmd, cwd, e):
                recorded["cmd"] = cmd
                recorded["env"] = e
                out_idx = cmd.index("--out")
                stage = Path(cmd[out_idx + 1])
                (stage / "app.apk").write_bytes(b"fake-android-apk")

            provenance = android_pkg.package_android(
                out_dir=out_dir,
                abi="arm64-v8a",
                bundle_id="app.morino.client",
                version="0.2.0",
                env={"GITHUB_SHA": "a" * 40},
                nsh_bin="/usr/bin/nsh",
                root=root,
                run_cmd=fake_run,
            )

            apk = out_dir / "Morino-0.2.0-android-aarch64.apk"
            self.assertTrue(apk.is_file())
            self.assertEqual(apk.read_bytes(), b"fake-android-apk")
            self.assertNotIn("--keystore", recorded["cmd"])
            self.assertIn("--build", recorded["cmd"])
            self.assertEqual(provenance["target"], "android-arm64")
            self.assertEqual(provenance["signing_mode"], "debug")
            self.assertEqual(provenance["updater_version"], "0.2.0")
            self.assertGreater(provenance["version_code"], 0)
            expected_sha = hashlib.sha256(b"fake-android-apk").hexdigest()
            self.assertEqual(provenance["artifacts"], {apk.name: expected_sha})
            self.assertEqual(
                (out_dir / "SHA256SUMS").read_text(encoding="utf-8"),
                f"{expected_sha}  {apk.name}\n",
            )
            saved = json.loads((out_dir / "build-provenance.json").read_text(encoding="utf-8"))
            self.assertEqual(saved["source_commit"], "a" * 40)
            self.assertFalse(saved["source_dirty"])

    def test_updater_config_injected_and_restored_with_nightly_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out_dir = root / "out"
            nsh_json = root / "apps/morino-client/nsh.json"
            nsh_json.parent.mkdir(parents=True)
            original_text = json.dumps(
                {
                    "name": "Morino",
                    "id": "app.morino.client",
                    "version": "0.1.0",
                    "updater": {"github": "TexasOct/Morino"},
                },
                indent=2,
            ) + "\n"
            nsh_json.write_text(original_text, encoding="utf-8")
            observed = {}

            def fake_run(cmd, cwd, e):
                self.assertNotIn("MORINO_OTA_NIGHTLY_IDENTITY", e)
                self.assertNotIn("NSH_RUSTC_CACHE", e)
                observed["cmd"] = cmd
                observed["nsh_json"] = json.loads(nsh_json.read_text(encoding="utf-8"))
                stage = Path(cmd[cmd.index("--out") + 1])
                (stage / "Morino.apk").write_bytes(b"ota-apk")

            provenance = android_pkg.package_android(
                out_dir=out_dir,
                version="0.2.0",
                env={
                    "GITHUB_SHA": "e" * 40,
                    "MORINO_OTA_PUBLIC_KEYS": "keyA,keyB",
                    "MORINO_OTA_NIGHTLY_IDENTITY": "0.2.0-nightly.202612281200",
                    "MORINO_ANDROID_VERSION_CODE": "42",
                },
                nsh_bin="/usr/bin/nsh",
                root=root,
                run_cmd=fake_run,
            )

            self.assertEqual(
                observed["cmd"][observed["cmd"].index("--app-version") + 1],
                "0.2.0-nightly.202612281200",
            )
            self.assertEqual(observed["cmd"][observed["cmd"].index("--build") + 1], "42")
            self.assertEqual(observed["nsh_json"]["updater"]["publicKey"], "keyA")
            self.assertEqual(
                observed["nsh_json"]["updater"]["channels"]["nightly"],
                android_pkg.NIGHTLY_MANIFEST_URL,
            )
            self.assertEqual(nsh_json.read_text(encoding="utf-8"), original_text)
            self.assertEqual(provenance["updater_version"], "0.2.0-nightly.202612281200")
            self.assertEqual(provenance["version_code"], 42)
            self.assertTrue((out_dir / "Morino-0.2.0-android-aarch64.apk").is_file())

    def test_release_keystore_passed_and_cleaned_up(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out_dir = root / "out"
            observed_keystore: list[Path] = []
            observed_mode: list[int] = []
            observed_pw: list[str | None] = []

            def fake_run(cmd, cwd, e):
                ks = Path(cmd[cmd.index("--keystore") + 1])
                observed_keystore.append(ks)
                observed_mode.append(os.stat(ks).st_mode & 0o777)
                observed_pw.append(e.get("NSH_KEYSTORE_PASSWORD"))
                self.assertEqual(ks.read_bytes(), b"ks-bytes")
                stage = Path(cmd[cmd.index("--out") + 1])
                (stage / "signed.apk").write_bytes(b"signed-apk")

            provenance = android_pkg.package_android(
                out_dir=out_dir,
                version="0.2.0",
                env={
                    "GITHUB_SHA": "b" * 40,
                    "MORINO_ANDROID_KEYSTORE_BASE64": base64.b64encode(b"ks-bytes").decode(),
                    "MORINO_ANDROID_KEYSTORE_PASSWORD": "secret",
                    "MORINO_ANDROID_KEY_ALIAS": "morino",
                    "MORINO_ANDROID_KEY_PASSWORD": "secret",
                },
                nsh_bin="/usr/bin/nsh",
                root=root,
                run_cmd=fake_run,
            )

            self.assertEqual(provenance["signing_mode"], "release")
            self.assertEqual(observed_mode, [0o600])
            self.assertEqual(observed_pw, ["secret"])
            self.assertFalse(observed_keystore[0].exists())

    def test_partial_keystore_env_raises(self):
        with self.assertRaises(RuntimeError):
            android_pkg.resolve_keystore_config({"MORINO_ANDROID_KEY_ALIAS": "morino"})


class IosPackageTests(unittest.TestCase):
    def test_unsigned_ipa_packages_device_app_into_payload_zip(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out_dir = root / "out"
            recorded = {}
            icon_calls = []

            def fake_run(cmd, cwd, e):
                recorded["cmd"] = cmd
                stage = Path(cmd[cmd.index("--out") + 1])
                app = stage / "Morino.app"
                app.mkdir()
                with (app / "Info.plist").open("wb") as stream:
                    plistlib.dump(
                        {
                            "CFBundleIdentifier": "app.morino.client",
                            "CFBundleExecutable": "Morino",
                            "CFBundleIconFile": "LegacyIcon",
                        },
                        stream,
                    )
                (app / "AppIcon60x60@2x.png").write_bytes(b"stale-svg-icon")
                exe = app / "Morino"
                exe.write_bytes(b"mach-o")
                exe.chmod(0o755)

            def fake_icon_run(*args, **kwargs):
                icon_calls.append(args)
                compile_dir = Path(args[args.index("--compile") + 1])
                (compile_dir / "Assets.car").write_bytes(b"compiled-car")
                (compile_dir / "AppIcon60x60@2x.png").write_bytes(b"compiled-icon")
                partial = Path(args[args.index("--output-partial-info-plist") + 1])
                with partial.open("wb") as stream:
                    plistlib.dump(apple_icons.DEFAULT_IOS_ICON_PLIST, stream)
                return ""

            provenance = ios_pkg.package_ios(
                out_dir=out_dir,
                bundle_id="app.morino.client",
                version="0.2.0",
                env={"GITHUB_SHA": "c" * 40},
                nsh_bin="/usr/bin/nsh",
                root=root,
                run_cmd=fake_run,
                icon_run=fake_icon_run,
            )

            ipa = out_dir / "Morino-0.2.0-ios-arm64.ipa"
            self.assertTrue(ipa.is_file())
            self.assertIn("ios", recorded["cmd"])
            self.assertNotIn("ios-simulator", recorded["cmd"])
            self.assertNotIn("--sign", recorded["cmd"])
            self.assertNotIn("--profile", recorded["cmd"])
            self.assertIn("--icon", recorded["cmd"])
            self.assertEqual(
                recorded["cmd"][recorded["cmd"].index("--icon") + 1],
                str(apple_icons.ICON_BUNDLE),
            )
            self.assertEqual(len(icon_calls), 1)
            self.assertIn("iphoneos", icon_calls[0])
            self.assertEqual(provenance["target"], "ios-arm64")
            self.assertEqual(provenance["signing_mode"], "unsigned-ipa")
            with zipfile.ZipFile(ipa, "r") as zf:
                names = set(zf.namelist())
                self.assertIn("Payload/Morino.app/Info.plist", names)
                self.assertIn("Payload/Morino.app/Morino", names)
                self.assertIn("Payload/Morino.app/Assets.car", names)
                self.assertEqual(
                    zf.read("Payload/Morino.app/Assets.car"), b"compiled-car"
                )
                info = plistlib.loads(zf.read("Payload/Morino.app/Info.plist"))
                self.assertNotIn("CFBundleIconFile", info)
                self.assertEqual(
                    info["CFBundleIcons"]["CFBundlePrimaryIcon"]["CFBundleIconName"],
                    "AppIcon",
                )
                self.assertEqual(
                    info["CFBundleIcons~ipad"]["CFBundlePrimaryIcon"]["CFBundleIconName"],
                    "AppIcon",
                )
                exe_mode = zf.getinfo("Payload/Morino.app/Morino").external_attr >> 16
                self.assertTrue(exe_mode & stat.S_IXUSR)
            expected_sha = hashlib.sha256(ipa.read_bytes()).hexdigest()
            self.assertEqual(provenance["artifacts"], {ipa.name: expected_sha})
            self.assertEqual(
                (out_dir / "SHA256SUMS").read_text(encoding="utf-8"),
                f"{expected_sha}  {ipa.name}\n",
            )
            saved = json.loads((out_dir / "build-provenance.json").read_text(encoding="utf-8"))
            self.assertEqual(saved["signing_mode"], "unsigned-ipa")
            self.assertEqual(saved["artifacts"], {ipa.name: expected_sha})

    def test_signed_ipa_provisions_and_cleans_up_secrets(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out_dir = root / "out"
            security_calls: list[list[str]] = []
            observed_profile: list[Path] = []
            recorded = {}

            def fake_sec(cmd):
                security_calls.append(cmd)

            def fake_run(cmd, cwd, e):
                recorded["cmd"] = cmd
                profile = Path(cmd[cmd.index("--profile") + 1])
                observed_profile.append(profile)
                self.assertEqual(profile.read_bytes(), b"profile-bytes")
                stage = Path(cmd[cmd.index("--out") + 1])
                (stage / "Morino.ipa").write_bytes(b"signed-ipa")

            provenance = ios_pkg.package_ios(
                out_dir=out_dir,
                version="0.2.0",
                env={
                    "GITHUB_SHA": "d" * 40,
                    "MORINO_IOS_SIGN_IDENTITY": "Apple Distribution: Test",
                    "MORINO_IOS_CERTIFICATE_P12_BASE64": base64.b64encode(b"p12-bytes").decode(),
                    "MORINO_IOS_CERTIFICATE_PASSWORD": "pw",
                    "MORINO_IOS_PROVISIONING_PROFILE_BASE64": base64.b64encode(b"profile-bytes").decode(),
                },
                nsh_bin="/usr/bin/nsh",
                root=root,
                run_cmd=fake_run,
                security_run=fake_sec,
            )

            ipa = out_dir / "Morino-0.2.0-ios-arm64.ipa"
            self.assertTrue(ipa.is_file())
            self.assertEqual(ipa.read_bytes(), b"signed-ipa")
            self.assertEqual(provenance["signing_mode"], "signed-ipa")
            self.assertIn("--icon", recorded["cmd"])
            self.assertEqual(
                recorded["cmd"][recorded["cmd"].index("--icon") + 1],
                str(apple_icons.ICON_BUNDLE),
            )
            self.assertFalse(observed_profile[0].exists())
            self.assertTrue(any(c[:2] == ["security", "create-keychain"] for c in security_calls))
            self.assertTrue(any(c[:2] == ["security", "delete-keychain"] for c in security_calls))

    def test_partial_ios_signing_env_raises(self):
        with self.assertRaises(RuntimeError):
            ios_pkg.resolve_ios_signing_config({"MORINO_IOS_SIGN_IDENTITY": "Apple Distribution"})

    def test_ios_updater_config_injected_and_restored_with_nightly_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out_dir = root / "out"
            nsh_json = root / "apps/morino-client/nsh.json"
            nsh_json.parent.mkdir(parents=True)
            original_text = json.dumps(
                {
                    "name": "Morino",
                    "id": "app.morino.client",
                    "version": "0.1.0",
                    "updater": {"github": "TexasOct/Morino"},
                },
                indent=2,
            ) + "\n"
            nsh_json.write_text(original_text, encoding="utf-8")
            observed = {}

            def fake_run(cmd, cwd, e):
                self.assertNotIn("MORINO_OTA_NIGHTLY_IDENTITY", e)
                self.assertEqual(e["NSH_RUSTC_CACHE"], "0")
                observed["cmd"] = cmd
                observed["nsh_json"] = json.loads(nsh_json.read_text(encoding="utf-8"))
                stage = Path(cmd[cmd.index("--out") + 1])
                (stage / "Morino.ipa").write_bytes(b"ios-ota-ipa")

            provenance = ios_pkg.package_ios(
                out_dir=out_dir,
                version="0.2.0",
                env={
                    "GITHUB_SHA": "f" * 40,
                    "MORINO_OTA_PUBLIC_KEYS": "keyA,keyB",
                    "MORINO_OTA_NIGHTLY_IDENTITY": "0.2.0-nightly.202612281200",
                },
                nsh_bin="/usr/bin/nsh",
                root=root,
                run_cmd=fake_run,
            )

            self.assertEqual(
                observed["cmd"][observed["cmd"].index("--app-version") + 1],
                "0.2.0-nightly.202612281200",
            )
            self.assertEqual(observed["nsh_json"]["updater"]["publicKey"], "keyA")
            self.assertEqual(
                observed["nsh_json"]["updater"]["channels"]["nightly"],
                ios_pkg.NIGHTLY_MANIFEST_URL,
            )
            self.assertEqual(nsh_json.read_text(encoding="utf-8"), original_text)
            self.assertEqual(provenance["updater_version"], "0.2.0-nightly.202612281200")
            self.assertTrue((out_dir / "Morino-0.2.0-ios-arm64.ipa").is_file())


if __name__ == "__main__":
    unittest.main()
