"""Unit tests for Android and iOS mobile packaging helpers."""

import base64
import hashlib
import importlib.util
import json
import os
import tarfile
import tempfile
import unittest
from pathlib import Path


def load_module(name: str, filename: str):
    path = Path(__file__).with_name(filename)
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


android_pkg = load_module("android_package", "android_package.py")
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

            apk = out_dir / "Morino-0.2.0-android-arm64.apk"
            self.assertTrue(apk.is_file())
            self.assertEqual(apk.read_bytes(), b"fake-android-apk")
            self.assertNotIn("--keystore", recorded["cmd"])
            self.assertEqual(provenance["target"], "android-arm64")
            self.assertEqual(provenance["signing_mode"], "debug")
            expected_sha = hashlib.sha256(b"fake-android-apk").hexdigest()
            self.assertEqual(provenance["artifacts"], {apk.name: expected_sha})
            self.assertEqual(
                (out_dir / "SHA256SUMS").read_text(encoding="utf-8"),
                f"{expected_sha}  {apk.name}\n",
            )
            saved = json.loads((out_dir / "build-provenance.json").read_text(encoding="utf-8"))
            self.assertEqual(saved["source_commit"], "a" * 40)
            self.assertFalse(saved["source_dirty"])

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
    def test_simulator_fallback_archives_app_bundle(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out_dir = root / "out"
            recorded = {}

            def fake_run(cmd, cwd, e):
                recorded["cmd"] = cmd
                stage = Path(cmd[cmd.index("--out") + 1])
                app = stage / "Morino.app"
                app.mkdir()
                (app / "Info.plist").write_text("plist")

            provenance = ios_pkg.package_ios(
                out_dir=out_dir,
                bundle_id="app.morino.client",
                version="0.2.0",
                env={"GITHUB_SHA": "c" * 40},
                nsh_bin="/usr/bin/nsh",
                root=root,
                run_cmd=fake_run,
            )

            archive = out_dir / "Morino-0.2.0-ios-simulator-arm64.app.tar.gz"
            self.assertTrue(archive.is_file())
            self.assertIn("ios-simulator", recorded["cmd"])
            self.assertEqual(provenance["target"], "ios-arm64")
            self.assertEqual(provenance["signing_mode"], "ios-simulator")
            with tarfile.open(archive, "r:gz") as tar:
                self.assertIn("Morino.app/Info.plist", tar.getnames())
            expected_sha = hashlib.sha256(archive.read_bytes()).hexdigest()
            self.assertEqual(provenance["artifacts"], {archive.name: expected_sha})
            self.assertEqual(
                (out_dir / "SHA256SUMS").read_text(encoding="utf-8"),
                f"{expected_sha}  {archive.name}\n",
            )

    def test_signed_ipa_provisions_and_cleans_up_secrets(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out_dir = root / "out"
            security_calls: list[list[str]] = []
            observed_profile: list[Path] = []

            def fake_sec(cmd):
                security_calls.append(cmd)

            def fake_run(cmd, cwd, e):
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
            self.assertFalse(observed_profile[0].exists())
            self.assertTrue(any(c[:2] == ["security", "create-keychain"] for c in security_calls))
            self.assertTrue(any(c[:2] == ["security", "delete-keychain"] for c in security_calls))

    def test_partial_ios_signing_env_raises(self):
        with self.assertRaises(RuntimeError):
            ios_pkg.resolve_ios_signing_config({"MORINO_IOS_SIGN_IDENTITY": "Apple Distribution"})


if __name__ == "__main__":
    unittest.main()
