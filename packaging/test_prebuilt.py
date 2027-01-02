"""Unit tests for the OCI-ready prebuilt bundle contract and pure-assembly modes."""

from __future__ import annotations

import json
import os
import plistlib
import shutil
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import distribute
import package_daemon
import prebuilt


def _make_fake_macos_app(root: Path, *, bundle_id: str = "app.morino.client") -> Path:
    app = root / "Morino.app"
    macos_dir = app / "Contents/MacOS"
    res_dir = app / "Contents/Resources"
    nsh_dir = res_dir / "nsh"
    macos_dir.mkdir(parents=True)
    nsh_dir.mkdir(parents=True)
    exe = macos_dir / "Morino"
    exe.write_bytes(b"fake-morino-client")
    exe.chmod(0o755)
    with (app / "Contents/Info.plist").open("wb") as stream:
        plistlib.dump(
            {
                "CFBundleExecutable": "Morino",
                "CFBundleIdentifier": bundle_id,
                "CFBundleShortVersionString": "0.1.0",
            },
            stream,
        )
    (nsh_dir / "app.json").write_text(
        json.dumps({"name": "Morino", "id": bundle_id, "version": "0.1.0"}) + "\n",
        encoding="utf-8",
    )
    return app


def _make_fake_run(calls: list[tuple]):
    def fake_run(*args, **kwargs):
        calls.append(tuple(args))
        if args[0] == "file":
            path = Path(args[-1])
            if path.name == "Morino":
                return "Mach-O 64-bit executable arm64"
            return "ELF 64-bit LSB executable, x86-64" if "linux" in str(path) else "Mach-O 64-bit executable arm64"
        if args[:2] == ("git", "rev-parse"):
            return "a" * 40
        if args[:2] == ("git", "status"):
            return ""
        if args[:2] == ("rustc", "--version"):
            return "rustc 1.90.0"
        if args[:2] == ("dpkg-shlibdeps", "-O"):
            return "shlibs:Depends=libc6 (>= 2.34)"
        if args[:2] == ("dpkg-deb", "--root-owner-group"):
            Path(args[-1]).write_bytes(b"fake-deb")
            return ""
        if args[0] == "ldd":
            return "libc.so.6 => /lib/x86_64-linux-gnu/libc.so.6"
        if args[0] == "codesign":
            return ""
        if args[:2] == ("hdiutil", "create"):
            Path(args[args.index("-format") + 2]).write_bytes(b"fake-dmg")
            return ""
        if args[0] == "/usr/bin/tar" and "-c" in args:
            archive = Path(args[args.index("-f") + 1])
            archive.write_bytes(b"fake-tar")
            return ""
        if args[:2] == ("ditto", "-c"):
            Path(args[-1]).write_bytes(b"fake-zip")
            return ""
        if args[0] == "ditto":
            src, dst = Path(args[1]), Path(args[2])
            if src.is_dir():
                shutil.copytree(src, dst, symlinks=True)
            else:
                shutil.copy2(src, dst)
            return ""
        if Path(str(args[0])).name == "appimagetool":
            Path(args[-1]).write_bytes(b"fake-appimage")
            return ""
        if args[0] == "nsh" and args[1] == "package":
            out_dir = Path(args[args.index("--out") + 1])
            _make_fake_macos_app(out_dir)
            (out_dir / "Morino.entitlements").write_text("<plist/>", encoding="utf-8")
            return ""
        return ""

    return fake_run


class PrebuiltContractTests(unittest.TestCase):
    def test_clean_build_env_strips_channel_and_signing_vars(self):
        dirty = {
            "PATH": "/usr/bin",
            "MORINO_OTA_NIGHTLY_IDENTITY": "0.1.0-nightly.1",
            "MORINO_OTA_PUBLIC_KEYS": "keyA,keyB",
            "MORINO_BUNDLE_ID": "app.morino.custom",
            "MORINO_DESKTOP_BUNDLE_ID": "app.morino.custom.desktop",
            "MORINO_MOBILE_BUNDLE_ID": "app.morino.custom.mobile",
            "MORINO_IOS_BUNDLE_ID": "app.morino.custom.ios",
            "MORINO_ANDROID_BUNDLE_ID": "app.morino.custom.android",
            "MORINO_SIGN_IDENTITY": "Developer ID Application: Test (TEAM123456)",
            "MORINO_EXPECTED_TEAM_ID": "TEAM123456",
            "MORINO_NOTARY_PROFILE": "profile",
            "MORINO_SELF_SIGNED_FINGERPRINT": "A" * 40,
            "MORINO_SELF_SIGNED_KEYCHAIN": "/tmp/keychain",
        }
        cleaned = prebuilt.clean_build_env(dirty)
        self.assertEqual(cleaned, {"PATH": "/usr/bin"})

    def test_manifest_roundtrip_and_tamper_detection(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "bundle"
            (root / "bin").mkdir(parents=True)
            daemon = root / "bin/morino-daemon"
            daemon.write_bytes(b"daemon-bin")
            app = _make_fake_macos_app(root / "app")
            licenses = root / "licenses"
            licenses.mkdir()
            (licenses / "README.txt").write_text("notices", encoding="utf-8")

            prebuilt.write_manifest(
                root,
                target="darwin-arm64",
                triple="aarch64-apple-darwin",
                version="0.1.0",
                source_commit="b" * 40,
                source_dirty=False,
                cargo_lock_sha256="c" * 64,
                rustc="rustc 1.90.0",
                components={
                    "daemon": {
                        "kind": "file",
                        "path": "bin/morino-daemon",
                        "sha256": prebuilt.sha256_file(daemon),
                    },
                    "macos_app": {
                        "kind": "tree",
                        "path": "app/Morino.app",
                        "sha256": prebuilt.tree_digest(app),
                    },
                    "licenses": {
                        "kind": "tree",
                        "path": "licenses",
                        "sha256": prebuilt.tree_digest(licenses),
                    },
                },
            )

            loaded = prebuilt.load_and_verify_manifest(
                root,
                expected_target="darwin-arm64",
                required_components=("daemon", "macos_app", "licenses"),
            )
            self.assertEqual(loaded["source_commit"], "b" * 40)
            self.assertEqual(loaded["resolved"]["daemon"], daemon.resolve())

            with self.assertRaisesRegex(RuntimeError, "target mismatch"):
                prebuilt.load_and_verify_manifest(
                    root, expected_target="linux-x64", required_components=("daemon",)
                )

            daemon.write_bytes(b"tampered")
            with self.assertRaisesRegex(RuntimeError, "digest mismatch for daemon"):
                prebuilt.load_and_verify_manifest(
                    root, expected_target="darwin-arm64", required_components=("daemon",)
                )

            daemon.write_bytes(b"daemon-bin")
            (app / "Contents/Resources/extra.txt").write_text("tamper", encoding="utf-8")
            with self.assertRaisesRegex(RuntimeError, "digest mismatch for macos_app"):
                prebuilt.load_and_verify_manifest(
                    root, expected_target="darwin-arm64", required_components=("macos_app",)
                )

    def test_tree_digest_rejects_escaping_symlink(self):
        with tempfile.TemporaryDirectory() as tmp:
            outside = Path(tmp) / "outside.txt"
            outside.write_text("secret", encoding="utf-8")
            bundle = Path(tmp) / "bundle"
            bundle.mkdir()
            (bundle / "escape").symlink_to(outside)
            with self.assertRaisesRegex(RuntimeError, "escapes bundle root"):
                prebuilt.tree_digest(bundle)


class PrebuiltAssemblyTests(unittest.TestCase):
    def test_macos_build_and_assemble_skips_compilation_and_applies_channel_metadata(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fake_bin = root / "cargo-out"
            fake_bin.mkdir()
            daemon_src = fake_bin / "morino-daemon"
            sup_src = fake_bin / "morino-supervisor"
            daemon_src.write_bytes(b"daemon-macho")
            sup_src.write_bytes(b"sup-macho")
            daemon_src.chmod(0o755)
            sup_src.chmod(0o755)
            prebuilt_dir = root / "prebuilt"
            out_dir = root / "dist-out"
            build_calls: list[tuple] = []
            assemble_calls: list[tuple] = []

            def fake_collect_notices(stage: Path, native=None, *, target=None):
                notices = stage / "licenses"
                notices.mkdir(parents=True, exist_ok=True)
                (notices / "README.txt").write_text("ok", encoding="utf-8")

            with (
                patch.dict(
                    os.environ,
                    {
                        **prebuilt.clean_build_env(),
                        "MORINO_BUNDLE_ID": "app.morino.should-be-stripped",
                    },
                    clear=True,
                ),
                patch.object(distribute.platform, "system", return_value="Darwin"),
                patch.object(distribute.platform, "machine", return_value="arm64"),
                patch.object(distribute, "find_nsh", return_value="nsh"),
                patch.object(distribute, "build_binaries", return_value=(daemon_src, sup_src)) as build_mock,
                patch.object(distribute, "collect_notices", side_effect=fake_collect_notices),
                patch.object(distribute.apple_icons, "install_macos_icon"),
                patch.object(distribute, "run", side_effect=_make_fake_run(build_calls)),
            ):
                manifest_path = distribute.build_prebuilt(prebuilt_dir)
                self.assertTrue(manifest_path.is_file())
                self.assertNotIn("MORINO_BUNDLE_ID", build_mock.call_args.kwargs["env"])

            with (
                patch.dict(
                    os.environ,
                    {
                        **prebuilt.clean_build_env(),
                        "MORINO_BUNDLE_ID": "app.morino.nightly",
                        "MORINO_OTA_PUBLIC_KEYS": "keyA,keyB,keyC",
                        "MORINO_OTA_NIGHTLY_IDENTITY": "0.1.0-nightly.202612280102",
                    },
                    clear=True,
                ),
                patch.object(distribute, "OUT", out_dir),
                patch.object(distribute.platform, "system", return_value="Darwin"),
                patch.object(distribute.platform, "machine", return_value="arm64"),
                patch.object(distribute, "build_binaries", side_effect=AssertionError("must not compile")),
                patch.object(distribute, "collect_notices", side_effect=AssertionError("must not recollect notices")),
                patch.object(distribute, "run", side_effect=_make_fake_run(assemble_calls)),
                patch(
                    "sys.argv",
                    ["distribute.py", "--prebuilt-dir", str(prebuilt_dir)],
                ),
            ):
                distribute.main()

            self.assertFalse(any(call[0] == "nsh" for call in assemble_calls))
            self.assertFalse(any(call[0] == "cargo" for call in assemble_calls))
            stage = out_dir / "darwin-arm64"
            with (stage / "Morino.app/Contents/Info.plist").open("rb") as stream:
                plist = plistlib.load(stream)
            self.assertEqual(plist["CFBundleIdentifier"], "app.morino.nightly")
            self.assertEqual(plist["CFBundleShortVersionString"], distribute.VERSION)
            updater = json.loads(
                (stage / "Morino.app/Contents/Resources/nsh/assets/nsh-updater.json").read_text()
            )
            self.assertEqual(updater["id"], "app.morino.nightly")
            self.assertEqual(updater["version"], "0.1.0-nightly.202612280102")
            self.assertEqual(updater["publicKey"], "keyA")
            self.assertEqual(updater["extraPublicKeys"], ["keyB", "keyC"])
            app_json = json.loads(
                (stage / "Morino.app/Contents/Resources/nsh/app.json").read_text()
            )
            self.assertEqual(app_json["id"], "app.morino.nightly")
            self.assertEqual(app_json["id"], updater["id"])
            prov = json.loads((stage / "build-provenance.json").read_text())
            self.assertTrue(prov["assembled_from_prebuilt"])
            self.assertEqual(prov["source_commit"], "a" * 40)
            self.assertTrue(prov["prebuilt_manifest_sha256"])

    def test_linux_assemble_and_package_daemon_reuse_prebuilt_without_cargo(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fake_bin = root / "cargo-out"
            fake_bin.mkdir()
            client_src = fake_bin / "morino"
            daemon_src = fake_bin / "morino-daemon"
            sup_src = fake_bin / "morino-supervisor"
            for path in (client_src, daemon_src, sup_src):
                path.write_bytes(path.name.encode())
                path.chmod(0o755)
            prebuilt_dir = root / "prebuilt-linux"
            out_dir = root / "dist-linux"
            daemon_out = root / "standalone"
            build_calls: list[tuple] = []
            assemble_calls: list[tuple] = []
            daemon_calls: list[tuple] = []

            def fake_collect_notices(stage: Path, native=None, *, target=None):
                notices = stage / "licenses"
                notices.mkdir(parents=True, exist_ok=True)
                (notices / "README.txt").write_text("ok", encoding="utf-8")

            with (
                patch.object(distribute.platform, "system", return_value="Linux"),
                patch.object(distribute.platform, "machine", return_value="x86_64"),
                patch.object(distribute, "build_binaries", return_value=(client_src, daemon_src, sup_src)),
                patch.object(distribute, "collect_notices", side_effect=fake_collect_notices),
                patch.object(distribute, "run", side_effect=_make_fake_run(build_calls)),
            ):
                distribute.build_prebuilt(prebuilt_dir)

            tool_path = root / "appimagetool"
            tool_path.write_bytes(b"tool")
            engine_path = root / "runtime"
            engine_path.write_bytes(b"engine")
            with (
                patch.dict(
                    os.environ,
                    {
                        **prebuilt.clean_build_env(),
                        "MORINO_BUNDLE_ID": "app.morino.ui",
                        "MORINO_OTA_PUBLIC_KEYS": "linuxKey1,linuxKey2",
                        "MORINO_OTA_NIGHTLY_IDENTITY": "0.1.0-nightly.202612280102",
                    },
                    clear=True,
                ),
                patch.object(distribute, "OUT", out_dir),
                patch.object(distribute.platform, "system", return_value="Linux"),
                patch.object(distribute.platform, "machine", return_value="x86_64"),
                patch.object(distribute, "download", side_effect=[tool_path, engine_path]),
                patch.object(distribute, "build_binaries", side_effect=AssertionError("must not compile")),
                patch.object(distribute, "collect_notices", side_effect=AssertionError("must not recollect")),
                patch.object(distribute, "run", side_effect=_make_fake_run(assemble_calls)),
                patch(
                    "sys.argv",
                    ["distribute.py", "--prebuilt-dir", str(prebuilt_dir)],
                ),
            ):
                distribute.main()

            updater_path = out_dir / "linux-x64/Morino.AppDir/usr/lib/morino-ui/nsh-updater.json"
            updater = json.loads(updater_path.read_text())
            self.assertEqual(updater["version"], "0.1.0-nightly.202612280102")
            self.assertEqual(updater["extraPublicKeys"], ["linuxKey2"])
            prov = json.loads((out_dir / "linux-x64/build-provenance.json").read_text())
            self.assertTrue(prov["assembled_from_prebuilt"])

            with (
                patch.object(package_daemon.platform, "system", return_value="Linux"),
                patch.object(package_daemon.platform, "machine", return_value="x86_64"),
                patch.object(package_daemon.subprocess, "check_output", side_effect=AssertionError("must not run cargo")),
                patch.object(package_daemon.subprocess, "run"),
                patch.object(package_daemon, "collect_notices", side_effect=AssertionError("must not recollect")),
                patch.object(package_daemon, "run", side_effect=_make_fake_run(daemon_calls)),
            ):
                package_daemon.build(daemon_out, "linux-amd64", prebuilt_dir=prebuilt_dir)

            self.assertTrue((daemon_out / "image/morino-daemon").is_file())
            host_tar = next((daemon_out / "host").glob("*.tar.gz"))
            with tarfile.open(host_tar, "r:gz") as tar:
                member = next(m for m in tar.getmembers() if m.name.endswith("/build.json"))
                build_json = json.loads(tar.extractfile(member).read())
            self.assertTrue(build_json["assembled_from_prebuilt"])
            self.assertEqual(build_json["commit"], "a" * 40)

    def test_package_daemon_injects_ota_metadata_without_renaming_archive(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fake_bin = root / "cargo-out"
            fake_bin.mkdir()
            client_src = fake_bin / "morino"
            daemon_src = fake_bin / "morino-daemon"
            sup_src = fake_bin / "morino-supervisor"
            for path in (client_src, daemon_src, sup_src):
                path.write_bytes(path.name.encode())
                path.chmod(0o755)
            prebuilt_dir = root / "prebuilt-linux"
            build_calls: list[tuple] = []
            daemon_calls: list[tuple] = []

            def fake_collect_notices(stage: Path, native=None, *, target=None):
                notices = stage / "licenses"
                notices.mkdir(parents=True, exist_ok=True)
                (notices / "README.txt").write_text("ok", encoding="utf-8")

            with (
                patch.object(distribute.platform, "system", return_value="Linux"),
                patch.object(distribute.platform, "machine", return_value="x86_64"),
                patch.object(distribute, "build_binaries", return_value=(client_src, daemon_src, sup_src)),
                patch.object(distribute, "collect_notices", side_effect=fake_collect_notices),
                patch.object(distribute, "run", side_effect=_make_fake_run(build_calls)),
            ):
                distribute.build_prebuilt(prebuilt_dir)

            nightly_out = root / "standalone-nightly"
            with (
                patch.dict(
                    os.environ,
                    {
                        **prebuilt.clean_build_env(),
                        "MORINO_OTA_NIGHTLY_IDENTITY": "0.1.0-nightly.202701010101",
                        "MORINO_OTA_PUBLIC_KEYS": " key1 , key2,key1 , ",
                    },
                    clear=True,
                ),
                patch.object(package_daemon.platform, "system", return_value="Linux"),
                patch.object(package_daemon.platform, "machine", return_value="x86_64"),
                patch.object(package_daemon.subprocess, "run"),
                patch.object(package_daemon, "run", side_effect=_make_fake_run(daemon_calls)),
            ):
                package_daemon.build(nightly_out, "linux-amd64", prebuilt_dir=prebuilt_dir)

            expected_tar = nightly_out / f"host/morino-daemon-{package_daemon.VERSION}-linux-amd64.tar.gz"
            self.assertTrue(expected_tar.is_file())
            with tarfile.open(expected_tar, "r:gz") as tar:
                member = next(m for m in tar.getmembers() if m.name.endswith("/build.json"))
                build_json = json.loads(tar.extractfile(member).read())
            self.assertEqual(build_json["version"], "0.1.0-nightly.202701010101")
            self.assertEqual(build_json["public_keys"], ["key1", "key2"])
            image_meta = json.loads((nightly_out / "image/morino-daemon.build.json").read_text())
            self.assertEqual(image_meta, build_json)

            plain_out = root / "standalone-plain"
            with (
                patch.dict(os.environ, prebuilt.clean_build_env(), clear=True),
                patch.object(package_daemon.platform, "system", return_value="Linux"),
                patch.object(package_daemon.platform, "machine", return_value="x86_64"),
                patch.object(package_daemon.subprocess, "run"),
                patch.object(package_daemon, "run", side_effect=_make_fake_run(daemon_calls)),
            ):
                package_daemon.build(plain_out, "linux-amd64", prebuilt_dir=prebuilt_dir)

            plain_tar = plain_out / f"host/morino-daemon-{package_daemon.VERSION}-linux-amd64.tar.gz"
            self.assertTrue(plain_tar.is_file())
            with tarfile.open(plain_tar, "r:gz") as tar:
                member = next(m for m in tar.getmembers() if m.name.endswith("/build.json"))
                plain_meta = json.loads(tar.extractfile(member).read())
            self.assertEqual(plain_meta["version"], package_daemon.VERSION)
            self.assertNotIn("public_keys", plain_meta)
            self.assertEqual(
                json.loads((plain_out / "image/morino-daemon.build.json").read_text()),
                plain_meta,
            )

    def test_verify_macos_ota_identity_rejects_app_json_mismatch(self):
        with tempfile.TemporaryDirectory() as tmp:
            app = _make_fake_macos_app(Path(tmp), bundle_id="app.morino.ui")
            (app / "Contents/Resources/nsh/app.json").write_text(
                json.dumps({"name": "Morino", "id": "app.morino.client", "version": "0.1.0"}) + "\n",
                encoding="utf-8",
            )
            updater_path = app / "Contents/Resources/nsh/assets/nsh-updater.json"
            updater_path.parent.mkdir(parents=True, exist_ok=True)
            updater_path.write_text(
                json.dumps({"id": "app.morino.ui", "version": "0.1.0"}) + "\n",
                encoding="utf-8",
            )
            with self.assertRaisesRegex(RuntimeError, "nsh/app.json id mismatch"):
                distribute.verify_macos_ota_identity(app, "app.morino.ui")


if __name__ == "__main__":
    unittest.main()
