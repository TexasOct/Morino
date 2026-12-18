"""Installed layout invariants, including rejection of private runtimes/user state."""

import json
import os
import platform
import plistlib
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import chromium
import distribute


class NightlyIdentityTests(unittest.TestCase):
    def test_build_identifier_uses_utc_and_the_checked_out_commit(self):
        from datetime import datetime, timezone

        commit = "0200169523b623f233015f5bb83419505228274a"
        expected = f"{distribute.VERSION}-nightly.202612041920+0200169523b6"
        with patch.dict(os.environ, {}, clear=True), patch.object(distribute, "datetime") as clock:
            clock.now.return_value = datetime(2026, 12, 4, 19, 20, 47, tzinfo=timezone.utc)
            self.assertEqual(distribute.nightly_identity(commit, requested=True), expected)
            clock.now.assert_called_once_with(timezone.utc)
            clock.reset_mock()
            self.assertIsNone(distribute.nightly_identity(commit))
            clock.now.assert_not_called()
            os.environ["MORINO_OTA_NIGHTLY_BUILD"] = "11"
            self.assertEqual(distribute.nightly_identity(commit), expected)

    def test_tag_identity_is_used_as_supplied(self):
        identity = f"{distribute.VERSION}-nightly.202612041920+0200169523b6"
        with patch.dict(os.environ, {"MORINO_OTA_NIGHTLY_IDENTITY": identity}):
            self.assertEqual(distribute.nightly_identity("0200169523b6"), identity)


class DiskImageTests(unittest.TestCase):
    def test_busy_disk_image_creation_retries_without_reusing_a_partial_image(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            destination = root / "Morino.dmg"

            def invoke(*args, **kwargs):
                self.assertFalse(destination.exists())
                if hdiutil.call_count == 1:
                    destination.touch()
                    raise subprocess.CalledProcessError(1, args, stderr="Resource busy\n")
                destination.write_bytes(b"disk image")

            with patch.object(distribute, "run", side_effect=invoke) as hdiutil, \
                    patch.object(distribute.time, "sleep") as sleep:
                distribute.create_dmg(root / "source", destination)
            self.assertEqual(destination.read_bytes(), b"disk image")
            self.assertEqual(hdiutil.call_count, 2)
            sleep.assert_called_once_with(1)


class DownloadTests(unittest.TestCase):
    URL = "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage"

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        expected = self.root / "expected"
        expected.write_bytes(b"verified release bytes")
        self.digest = distribute.sha(expected)

    def test_bad_download_is_not_cached_and_retry_can_succeed(self):
        def fetch(_url, path):
            content = (
                b"unexpected release bytes" if retrieve.call_count == 1 else b"verified release bytes"
            )
            path.write_bytes(content)

        with patch.object(distribute, "OUT", self.root), patch.object(
            distribute.urllib.request, "urlretrieve", side_effect=fetch
        ) as retrieve:
            with self.assertRaisesRegex(RuntimeError, "Integrity mismatch"):
                distribute.download(self.URL, self.digest, "appimagetool")
            cached = distribute.download(self.URL, self.digest, "appimagetool")
            self.assertEqual(distribute.sha(cached), self.digest)
            self.assertEqual(distribute.download(self.URL, self.digest, "appimagetool"), cached)
            self.assertEqual(retrieve.call_count, 2)

    def test_old_cache_is_not_reused_for_new_pin(self):
        old = self.root / "downloads/appimagetool"
        old.parent.mkdir()
        old.write_bytes(b"old version")
        with patch.object(distribute, "OUT", self.root), patch.object(
            distribute.urllib.request,
            "urlretrieve",
            side_effect=lambda _url, path: path.write_bytes(b"verified release bytes"),
        ):
            cached = distribute.download(self.URL, self.digest, "appimagetool")
        self.assertEqual(distribute.sha(cached), self.digest)
        self.assertEqual(old.read_bytes(), b"old version")


class LayoutTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="Octarium layout ")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def binary(self, name):
        binary = self.root / name
        binary.parent.mkdir(parents=True, exist_ok=True)
        binary.write_text("#!/bin/sh\nexit 0\n")
        binary.chmod(0o755)

    def plist(self, app, executable="morino"):
        import plistlib
        with (app / "Contents/Info.plist").open("wb") as f:
            plistlib.dump({"CFBundleExecutable": executable}, f)

    def test_macos_layout_with_spaces(self):
        app = self.root / "Morino.app"
        self.binary("Morino.app/Contents/MacOS/morino")
        self.binary("Morino.app/Contents/MacOS/morino-daemon")
        self.binary("Morino.app/Contents/MacOS/morino-supervisor")
        self.plist(app)
        distribute.verify_layout(app)

    def test_preview_requires_explicit_cef_layout_and_rejects_extra_helper(self):
        app = self.root / "Morino.app"
        for name in distribute.BINARIES:
            self.binary(f"Morino.app/Contents/MacOS/{name}")
        with (app / "Contents/Info.plist").open("wb") as stream:
            plistlib.dump({
                "CFBundleExecutable": "morino",
                "CFBundleIdentifier": "app.morino.ui",
                "CFBundleVersion": "0.1.0",
            }, stream)
        payload = self.root / "cef"
        self.binary(f"cef/{chromium.FRAMEWORK}/Chromium Embedded Framework")
        self.binary(f"cef/{chromium.FRAMEWORK}/Libraries/libcef_sandbox.dylib")
        for name in ("LICENSE.txt", "CREDITS.html"):
            (payload / name).write_text("fixture")
        self.binary(chromium.HELPER_BINARY)
        chromium.install(app, payload, self.root / chromium.HELPER_BINARY)
        with self.assertRaisesRegex(RuntimeError, "Unexpected macOS bundle binary payload"):
            distribute.verify_layout(app)
        distribute.verify_layout(app, allow_cef=True)
        self.binary("Morino.app/Contents/Frameworks/Unexpected.app/Contents/MacOS/extra")
        with self.assertRaisesRegex(RuntimeError, "Unexpected CEF framework or helper layout"):
            distribute.verify_layout(app, allow_cef=True)

    def test_cef_signing_assigns_jit_entitlement_to_gpu_and_renderer(self):
        framework = self.root / chromium.FRAMEWORK
        helpers = {self.root / f"{name}.app" for name in chromium.HELPERS}
        calls = []

        def record(*args):
            entitlements = {}
            if "--entitlements" in args:
                with args[args.index("--entitlements") + 1].open("rb") as stream:
                    entitlements = plistlib.load(stream)
            calls.append((args[-1], "runtime" in args, entitlements))

        chromium.sign(framework, helpers, "test-identity", record)
        self.assertEqual(calls[0], (framework, False, {}))
        self.assertEqual({bundle for bundle, _, _ in calls[1:]}, helpers)
        for bundle, hardened, entitlements in calls[1:]:
            self.assertTrue(hardened)
            jit = bundle.stem.endswith((" (GPU)", " (Renderer)"))
            self.assertEqual(entitlements, {"com.apple.security.cs.allow-jit": True} if jit else {})

    def test_cef_nightly_uses_the_app_signing_keychain(self):
        calls = []
        chromium.sign(self.root / chromium.FRAMEWORK, {self.root / "Helper.app"},
                      "fingerprint", lambda *args: calls.append(args), keychain="nightly")
        self.assertEqual(len(calls), 2)
        for args in calls:
            self.assertIn("--timestamp=none", args)
            self.assertEqual(args[args.index("--keychain") + 1], "nightly")

    def test_bad_cef_archive_is_rejected_before_extraction(self):
        archive = self.root / "cef.tar.bz2"
        archive.write_bytes(b"not the pinned CEF archive")
        with self.assertRaisesRegex(RuntimeError, "pinned SHA-256"):
            with chromium.verified_payload(archive):
                self.fail("unexpected CEF payload")

    def test_macos_rejects_extra_binary_payload(self):
        app = self.root / "Morino.app"
        for name in distribute.BINARIES:
            self.binary(f"Morino.app/Contents/MacOS/{name}")
        self.plist(app)
        self.binary("Morino.app/Contents/MacOS/mobile")
        with self.assertRaisesRegex(RuntimeError, "Unexpected macOS bundle binary payload.*mobile"):
            distribute.verify_layout(app)

    def test_macos_rejects_mobile_library_in_resources(self):
        app = self.root / "Morino.app"
        for name in distribute.BINARIES:
            self.binary(f"Morino.app/Contents/MacOS/{name}")
        self.plist(app)
        library = app / "Contents/Resources/libnsh.so"
        library.parent.mkdir()
        library.write_bytes(b"fixture")
        with self.assertRaisesRegex(RuntimeError, "Unexpected macOS bundle binary payload.*libnsh"):
            distribute.verify_layout(app)

    def test_missing_companion_is_rejected(self):
        app = self.root / "Morino.app"
        self.binary("Morino.app/Contents/MacOS/morino")
        self.plist(app)
        with self.assertRaisesRegex(RuntimeError, "morino-daemon"):
            distribute.verify_layout(app)

    def test_missing_or_nonexecutable_supervisor_is_rejected(self):
        self.binary("Morino.app/Contents/MacOS/morino")
        self.binary("Morino.app/Contents/MacOS/morino-daemon")
        app = self.root / "Morino.app"
        self.plist(app)
        with self.assertRaisesRegex(RuntimeError, "morino-supervisor"):
            distribute.verify_layout(app)
        self.binary("Morino.app/Contents/MacOS/morino-supervisor")
        (app / "Contents/MacOS/morino-supervisor").chmod(0o600)
        with self.assertRaisesRegex(RuntimeError, "morino-supervisor"):
            distribute.verify_layout(app)

    def test_linux_real_binary_and_relative_launcher(self):
        self.binary("usr/lib/morino-ui/morino-ui")
        self.binary("usr/lib/morino-ui/morino-daemon")
        self.binary("usr/lib/morino-ui/morino-supervisor")
        (self.root / "usr/bin").mkdir()
        (self.root / "usr/bin/morino-ui").symlink_to("../lib/morino-ui/morino-ui")
        distribute.verify_layout(self.root)

    def test_forbids_runtime_credentials_and_history(self):
        self.binary("usr/lib/morino-ui/morino-ui")
        for name in ["runtime", "node_modules", "auth.json", "sessions"]:
            with self.subTest(name=name):
                p = self.root / name
                p.mkdir()
                with self.assertRaises(RuntimeError):
                    distribute.verify_layout(self.root)
                p.rmdir()

    def test_forbids_escaping_symlink(self):
        self.binary("usr/lib/morino-ui/morino-ui")
        (self.root / "escape").symlink_to("/usr/bin")
        with self.assertRaises(RuntimeError):
            distribute.verify_layout(self.root)

    def test_linux_package_staging_and_dependency_control(self):
        binary = self.root / "binary"
        binary.write_text("fixture")
        binary.chmod(0o755)
        stage = self.root / "stage"
        stage.mkdir()
        (stage / "licenses").mkdir()
        tool = self.root / "tool"
        tool.touch()

        calls = []
        debroot = stage / "dependency-context/debian/morino-ui"

        def command(*args, **kwargs):
            calls.append(args)
            if args[0] == "ldd":
                return "libc.so.6 => /lib/libc.so.6"
            if args[0] == "dpkg-shlibdeps":
                context = kwargs["cwd"]
                self.assertEqual(context, stage / "dependency-context")
                self.assertEqual(
                    set(args[2:]),
                    {f"-edebian/morino-ui/usr/lib/morino-ui/{name}"
                     for name in ("morino-ui", "morino-daemon", "morino-supervisor")},
                )
                for arg in args[2:]:
                    self.assertTrue((context / arg[2:]).is_file())
                return "shlibs:Depends=libc6 (>= 2.39)"
            return ""

        with (
            patch.object(distribute, "run", side_effect=command),
            patch.object(distribute, "download", return_value=tool),
        ):
            distribute.linux(stage, binary, binary, binary)
        self.assertEqual(
            {args[1].name for args in calls if args[0] == "ldd"},
            {"morino-ui", "morino-daemon", "morino-supervisor"},
        )
        self.assertEqual(next(args for args in calls if args[0] == "dpkg-deb")[3], debroot)
        distribute.verify_layout(stage / "Morino.AppDir")
        distribute.verify_layout(debroot)
        self.assertIn(
            "Depends: libvulkan1, libegl1, libwayland-client0, libxkbcommon-x11-0, libfontconfig1, libc6 (>= 2.39)",
            (debroot / "DEBIAN/control").read_text(),
        )
        self.assertIn('"$@"', (stage / "Morino.AppDir/AppRun").read_text())
        subprocess.run(["sh", "-n", str(stage / "Morino.AppDir/AppRun")], check=True)


class FormalReleaseTests(unittest.TestCase):
    config = {
        "MORINO_SIGN_IDENTITY": "Developer ID Application: Example (ABCDEFGHIJ)",
        "MORINO_EXPECTED_TEAM_ID": "ABCDEFGHIJ",
        "MORINO_BUNDLE_ID": "org.example.morino",
        "MORINO_NOTARY_PROFILE": "release-profile",
    }

    def test_publisher_requirement_is_literal_and_checks_identity(self):
        for bundle in (None, self.config["MORINO_BUNDLE_ID"]):
            with self.subTest(bundle=bundle), patch.object(distribute, "run") as run:
                distribute.verify_publisher(Path("Morino.app"), self.config, bundle)
                expected = (
                    "=anchor apple generic and certificate "
                    "leaf[field.1.2.840.113635.100.6.1.13] "
                    'and certificate leaf[subject.OU] = "ABCDEFGHIJ"'
                )
                if bundle:
                    expected += f' and identifier "{bundle}"'
                run.assert_called_once_with(
                    "codesign",
                    "--verify",
                    "--deep",
                    "--strict",
                    "-R",
                    expected,
                    Path("Morino.app"),
                )

    @unittest.skipUnless(platform.system() == "Darwin", "requires native codesign")
    def test_native_codesign_literal_accepts_anchor_and_rejects_wrong_publisher(self):
        # Apple-signed system code needs no release credentials for this CLI check.
        distribute.run(
            "codesign",
            "--verify",
            "--strict",
            "-R",
            "=anchor apple generic",
            "/usr/bin/true",
        )
        check_output = subprocess.check_output

        def capture(*args, **kwargs):
            return check_output(*args, **kwargs, stderr=subprocess.STDOUT)

        with (
            patch.object(distribute.subprocess, "check_output", side_effect=capture),
            self.assertRaises(subprocess.CalledProcessError) as rejected,
        ):
            distribute.verify_publisher(
                Path("/usr/bin/true"), self.config, self.config["MORINO_BUNDLE_ID"]
            )
        self.assertIn("code failed to satisfy", rejected.exception.output)
        self.assertNotIn("invalid requirement specification", rejected.exception.output)

    def test_missing_configuration_fails_before_build_or_stage(self):
        for name in self.config:
            env = dict(self.config)
            del env[name]
            with (
                self.subTest(name=name),
                patch.dict(distribute.os.environ, env, clear=True),
                patch.object(distribute, "run") as run,
            ):
                with self.assertRaisesRegex(RuntimeError, name):
                    distribute.release_config()
                run.assert_not_called()

    def test_publisher_configuration_and_identity_preflight(self):
        for key, value in [
            ("MORINO_EXPECTED_TEAM_ID", "bad"),
            ("MORINO_SIGN_IDENTITY", "Apple Development: Example (ABCDEFGHIJ)"),
            ("MORINO_SIGN_IDENTITY", "Developer ID Application: Example (OTHERTEAM1)"),
            ("MORINO_BUNDLE_ID", 'invalid"bundle'),
        ]:
            with (
                self.subTest(key=key, value=value),
                patch.dict(
                    distribute.os.environ, {**self.config, key: value}, clear=True
                ),
                patch.object(distribute, "run") as run,
            ):
                with self.assertRaises(RuntimeError):
                    distribute.release_config()
                run.assert_not_called()
        with patch.dict(distribute.os.environ, self.config, clear=True):
            with patch.object(distribute, "run", return_value=""):
                with self.assertRaisesRegex(RuntimeError, "unavailable"):
                    distribute.release_config()
            with patch.object(
                distribute,
                "run",
                return_value='"' + self.config["MORINO_SIGN_IDENTITY"] + '"',
            ) as run:
                self.assertEqual(distribute.release_config(), self.config)
                self.assertIn("history", run.call_args.args)

    def fixture(self, root):
        stage = root / "stage"
        stage.mkdir()
        (stage / "licenses").mkdir()
        binary = root / "binary"
        binary.write_text("fixture")
        binary.chmod(0o755)
        return stage, binary

    def fake_tools(self, calls, failure=None, status="Accepted"):
        def command(*args, **kwargs):
            calls.append(args)
            if failure and failure(args):
                raise subprocess.CalledProcessError(1, args, output="failure")
            if args[:2] == ("cargo", "build"):
                return "\n".join(json.dumps({
                    "reason": "compiler-artifact",
                    "target": {"name": name, "kind": ["bin"]},
                    "executable": str(Path(__file__).resolve()),
                }) for name in ("morino", "morino-daemon", "morino-supervisor"))
            if args[0] == "file":
                return "Mach-O executable" if args[-1].name in {"morino", "morino-daemon", "morino-supervisor"} else "text"
            if args[:2] == ("hdiutil", "create"):
                args[-1].write_bytes(b"image")
            if args[:3] == ("ditto", "-c", "-k"):
                args[-1].write_bytes(b"app archive")
            elif args[0] == "/usr/bin/tar":
                distribute.shutil.copytree(args[-3].parent / "Morino.app", args[-1] / "Morino.app")
            elif args[0] == "ditto":
                distribute.shutil.copytree(args[-2], args[-1])
            if args[:2] == ("hdiutil", "attach"):
                distribute.shutil.copytree(
                    args[-1].parent / "Morino.app", args[-2] / "Morino.app"
                )
            if args[:3] == ("xcrun", "notarytool", "submit"):
                return '{"id":"submission-id","status":"' + status + '"}'
            if args[:3] == ("xcrun", "notarytool", "log"):
                return '{"issues":[]}'
            if args[:3] == ("xcrun", "stapler", "staple") and args[-1].suffix == ".dmg":
                args[-1].write_bytes(b"final stapled image")
            return ""

        return command

    def test_formal_sequence_and_final_hashes(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            calls = []
            out = root / "out"
            with (
                patch.object(distribute, "OUT", out),
                patch.object(distribute, "release_config", return_value=self.config),
                patch.object(distribute.platform, "system", return_value="Darwin"),
                patch.object(distribute.platform, "machine", return_value="arm64"),
                patch.object(
                    distribute,
                    "collect_notices",
                    side_effect=lambda s, n: (s / "licenses").mkdir(),
                ),
                patch.object(distribute, "run", side_effect=self.fake_tools(calls)),
                patch.object(
                    distribute.shutil,
                    "copy2",
                    side_effect=lambda src, dst: (
                        Path(dst).write_text("fixture"),
                        Path(dst).chmod(0o755),
                    ),
                ),
                patch("sys.argv", ["distribute.py", "--formal-release"]),
            ):
                distribute.main()
            stage = out / "darwin-arm64"
            app = stage / "Morino.app"
            with (app / "Contents/Info.plist").open("rb") as info_stream:
                info = plistlib.load(info_stream)
            self.assertEqual(info["CFBundleExecutable"], "morino")
            self.assertEqual(info["CFBundleName"], "Morino")
            self.assertEqual(info["CFBundleDisplayName"], "Morino")
            self.assertEqual(info["CFBundleIconFile"], "AppIcon")
            icon = app / "Contents/Resources/AppIcon.icns"
            self.assertTrue(icon.is_file())
            self.assertFalse(os.access(icon, os.X_OK))
            self.assertEqual(icon.read_bytes(), distribute.APP_ICON_ICNS.read_bytes())
            dmg = next(stage.glob("*.dmg"))
            self.assertEqual(dmg.name, f"Morino-{distribute.VERSION}-macos-arm64-appkit-signed.dmg")
            self.assertEqual(
                distribute.json.loads((stage / "build-provenance.json").read_text())["client_host"],
                "appkit",
            )
            self.assertEqual(dmg.read_bytes(), b"final stapled image")
            archive = dmg.with_suffix(".zip")
            self.assertIn(distribute.sha(archive), (stage / "SHA256SUMS").read_text())
            self.assertIn(distribute.sha(dmg), (stage / "SHA256SUMS").read_text())
            self.assertIn(
                distribute.sha(dmg), (stage / "build-provenance.json").read_text()
            )

            def index(predicate):
                return next(i for i, args in enumerate(calls) if predicate(args))

            image = index(lambda a: a[:2] == ("hdiutil", "create"))
            sign_image = index(
                lambda a: a[0] == "codesign" and "--sign" in a and a[-1] == dmg
            )
            submit = index(lambda a: a[:3] == ("xcrun", "notarytool", "submit") and a[3] == dmg)
            staple = index(lambda a: a[:3] == ("xcrun", "stapler", "staple") and a[-1] == dmg)
            validate = index(lambda a: a[:3] == ("xcrun", "stapler", "validate") and a[-1] == dmg)
            assess = index(lambda a: a[0] == "spctl" and a[-1] == dmg)
            app_signs = [
                a for a in calls[:image] if a[0] == "codesign" and "--sign" in a
            ]
            self.assertEqual(len(app_signs), 4)
            self.assertEqual({a[-1].name for a in app_signs[:3]}, {"morino", "morino-daemon", "morino-supervisor"})
            self.assertEqual(app_signs[3][-1].name, "Morino.app")
            for args in app_signs:
                self.assertIn("--timestamp", args)
                self.assertIn("runtime", args)
                self.assertNotIn("--deep", args)
            self.assertLess(image, sign_image)
            self.assertLess(sign_image, submit)
            self.assertLess(submit, staple)
            self.assertLess(staple, validate)
            self.assertLess(validate, assess)
            self.assertTrue(
                any(a[0] == "codesign" and "-R" in a for a in calls[:image])
            )
            app_staple = index(lambda a: a[:3] == ("xcrun", "stapler", "staple") and a[-1].name == "Morino.app")
            final_zip = index(lambda a: a[:3] == ("ditto", "-c", "-k") and a[-1] == archive)
            self.assertLess(app_staple, final_zip)
            self.assertLess(final_zip, image)

    def predecessor(self, root):
        app = root / "previous" / "Morino.app"
        bin_dir = app / "Contents/MacOS"
        bin_dir.mkdir(parents=True)
        with (app / "Contents/Info.plist").open("wb") as info:
            plistlib.dump({"CFBundleExecutable": "morino"}, info)
        for name in distribute.BINARIES:
            executable = bin_dir / name
            executable.write_bytes(f"previous signed {name}".encode())
            executable.chmod(0o755)
        return app

    def test_client_only_release_preserves_signed_service_executables(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            stage, binary = self.fixture(root)
            predecessor = self.predecessor(root)
            bin_dir = predecessor / "Contents/MacOS"
            calls = []
            tools = self.fake_tools(calls)

            def inspect_mounted_image(*args, **kwargs):
                result = tools(*args, **kwargs)
                if args[:2] == ("hdiutil", "attach"):
                    for name in distribute.BINARIES[1:]:
                        shipped = args[-2] / "Morino.app/Contents/MacOS" / name
                        self.assertEqual(shipped.read_bytes(), (bin_dir / name).read_bytes())
                return result

            with patch.object(distribute, "run", side_effect=inspect_mounted_image):
                distribute.macos(
                    stage, binary, binary, binary, self.config, client_only_from=predecessor
                )
            app_bin = stage / "Morino.app/Contents/MacOS"
            for name in distribute.BINARIES[1:]:
                self.assertEqual((app_bin / name).read_bytes(), (bin_dir / name).read_bytes())
                self.assertFalse(any(
                    args[0] == "codesign" and "--sign" in args and args[-1] == app_bin / name
                    for args in calls
                ))
            self.assertEqual((app_bin / "morino").read_bytes(), binary.read_bytes())

    def test_client_only_release_rejects_service_mode_change_in_final_dmg(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            stage, binary = self.fixture(root)
            predecessor = self.predecessor(root)
            calls = []
            tools = self.fake_tools(calls)

            def alter_mounted_image(*args, **kwargs):
                result = tools(*args, **kwargs)
                if args[:2] == ("hdiutil", "attach"):
                    companion = args[-2] / "Morino.app/Contents/MacOS/morino-supervisor"
                    companion.chmod(0o700)
                return result

            with (
                patch.object(distribute, "run", side_effect=alter_mounted_image),
                self.assertRaisesRegex(RuntimeError, "Final DMG changed the retained service payload"),
            ):
                distribute.macos(
                    stage, binary, None, None, self.config, client_only_from=predecessor
                )
            self.assertEqual(calls[-1][:2], ("hdiutil", "detach"))

    def test_failures_never_reach_later_release_gates(self):
        cases = [
            (lambda a: a[0] == "codesign" and "--sign" in a, "hdiutil"),
            (lambda a: a[0] == "codesign" and "--verify" in a, "hdiutil"),
            (lambda a: a[:3] == ("xcrun", "stapler", "validate"), "spctl"),
            (lambda a: a[0] == "spctl", None),
            (
                lambda a: (
                    a[0] == "codesign" and "--sign" in a and str(a[-1]).endswith(".dmg")
                ),
                "xcrun",
            ),
            (
                lambda a: (
                    a[0] == "codesign"
                    and "--verify" in a
                    and str(a[-1]).endswith(".dmg")
                ),
                "xcrun",
            ),
        ]
        for failure, forbidden in cases:
            with (
                self.subTest(forbidden=forbidden),
                tempfile.TemporaryDirectory() as temp,
            ):
                stage, binary = self.fixture(Path(temp))
                calls = []
                with patch.object(
                    distribute, "run", side_effect=self.fake_tools(calls, failure)
                ):
                    with self.assertRaises(subprocess.CalledProcessError):
                        distribute.macos(stage, binary, binary, binary, self.config)
                if forbidden:
                    self.assertFalse(any(a[0] == forbidden for a in calls if forbidden != "xcrun" or a[:3] == ("xcrun", "notarytool", "submit") and a[3].suffix == ".dmg"))
                self.assertFalse((stage / "SHA256SUMS").exists())

    def test_rejected_notary_saves_log_and_never_staples(self):
        with tempfile.TemporaryDirectory() as temp:
            stage, binary = self.fixture(Path(temp))
            calls = []
            with patch.object(
                distribute, "run", side_effect=self.fake_tools(calls, status="Invalid")
            ):
                with self.assertRaisesRegex(RuntimeError, "not Accepted"):
                    distribute.macos(stage, binary, binary, binary, self.config)
            self.assertTrue((stage / "notary-app-log.json").is_file())
            self.assertIn("Invalid", (stage / "notary-app-submit.json").read_text())
            self.assertFalse(any(a[:2] == ("xcrun", "stapler") for a in calls))

    def test_notary_command_errors_and_malformed_results_fail_closed(self):
        responses = [
            "[]",
            "not JSON",
            '{"status":"Accepted"}',
            '{"id":"submission-id","status":"In Progress"}',
        ]
        for response in responses:
            with self.subTest(response=response), tempfile.TemporaryDirectory() as temp:
                stage = Path(temp)
                with patch.object(distribute, "run", return_value=response) as run:
                    with self.assertRaises(RuntimeError):
                        distribute.notarize(stage / "image.dmg", stage, "profile")
                self.assertEqual(
                    (stage / "notary-submit.json").read_text(), response + "\n"
                )
                self.assertFalse(
                    any(c.args[:2] == ("xcrun", "stapler") for c in run.call_args_list)
                )
        with tempfile.TemporaryDirectory() as temp:
            stage = Path(temp)
            rejected = '{"id":"submission-id","status":"Invalid"}'
            with patch.object(
                distribute,
                "run",
                side_effect=[
                    subprocess.CalledProcessError(1, "submit", output=rejected),
                    '{"issues":["rejected"]}',
                ],
            ):
                with self.assertRaisesRegex(RuntimeError, "not Accepted"):
                    distribute.notarize(stage / "image.dmg", stage, "profile")
            self.assertIn("rejected", (stage / "notary-log.json").read_text())

    def test_preflight_main_never_creates_output_or_builds(self):
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp) / "absent"
            with (
                patch.object(distribute, "OUT", output),
                patch.dict(distribute.os.environ, {}, clear=True),
                patch.object(distribute.platform, "system", return_value="Darwin"),
                patch.object(distribute.platform, "machine", return_value="arm64"),
                patch.object(distribute, "run") as run,
                patch("sys.argv", ["distribute.py", "--formal-release"]),
            ):
                with self.assertRaises(RuntimeError):
                    distribute.main()
            self.assertFalse(output.exists())
            run.assert_not_called()

    def test_cargo_without_current_executable_never_packages(self):
        with tempfile.TemporaryDirectory() as temp:
            with (
                patch.object(distribute, "OUT", Path(temp) / "out"),
                patch.object(distribute.platform, "system", return_value="Darwin"),
                patch.object(distribute.platform, "machine", return_value="arm64"),
                patch.object(distribute, "run", return_value="{}"),
                patch.object(distribute, "macos") as package,
                patch("sys.argv", ["distribute.py"]),
            ):
                with self.assertRaisesRegex(RuntimeError, "current Morino executable"):
                    distribute.main()
            package.assert_not_called()

    def test_cargo_missing_supervisor_artifact_never_packages(self):
        artifacts = "\n".join(json.dumps({
            "reason": "compiler-artifact",
            "target": {"name": name, "kind": ["bin"]},
            "executable": str(Path(__file__).resolve()),
        }) for name in ("morino", "morino-daemon"))
        with (
            patch.object(distribute, "run", return_value=artifacts),
            self.assertRaisesRegex(RuntimeError, "morino-supervisor"),
        ):
            distribute.build_binaries("gpui")

    def test_each_client_host_builds_its_own_feature_set(self):
        for host in distribute.CLIENT_HOSTS:
            calls = []

            def fake(*a, **kw):
                calls.append(a)
                return ""

            with (
                patch.object(distribute.platform, "system", return_value="Darwin"),
                patch.object(distribute, "run", side_effect=fake),
                self.assertRaisesRegex(RuntimeError, "current Morino executable"),
            ):
                distribute.build_binaries(host)
            build = next(a for a in calls if a[:2] == ("cargo", "build"))
            self.assertIn("--no-default-features", build)
            self.assertIn(f"octarium-client/{host}", build)

    def test_client_only_build_requests_no_service_packages(self):
        with (
            patch.object(distribute.platform, "system", return_value="Darwin"),
            patch.object(distribute, "run", side_effect=self.fake_tools([])) as run,
        ):
            self.assertEqual(
                distribute.build_binaries("gpui", client_only=True),
                (Path(__file__).resolve(),),
            )
        command = run.call_args.args
        self.assertIn("octarium-client", command)
        self.assertNotIn("octarium-daemon", command)
        self.assertNotIn("octarium-supervisor", command)

    def test_staple_retries_are_bounded(self):
        with tempfile.TemporaryDirectory() as temp:
            stage, binary = self.fixture(Path(temp))
            calls = []

            def failure(a):
                return a[:3] == ("xcrun", "stapler", "staple")

            with (
                patch.object(
                    distribute, "run", side_effect=self.fake_tools(calls, failure)
                ),
                patch.object(distribute.time, "sleep"),
            ):
                with self.assertRaises(subprocess.CalledProcessError):
                    distribute.macos(stage, binary, binary, binary, self.config)
            self.assertEqual(sum(failure(a) for a in calls), 3)
            self.assertFalse(any(a[0] == "spctl" for a in calls))


if __name__ == "__main__":
    unittest.main()
