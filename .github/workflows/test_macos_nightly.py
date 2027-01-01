import base64
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import macos_nightly as nightly
from macos_release import release_identity
import publish_release


class ReleaseTagTests(unittest.TestCase):
    def test_manual_packages_cannot_be_published_as_stable(self):
        env = {"RELEASE_TAG": "v0.1.0", "RELEASE_VERSION": "0.1.0", "RELEASE_CHANNEL": "stable",
               "RELEASE_IDENTITY": "fixture", "RELEASE_COMMIT": "0200169523b6",
               "GITHUB_RUN_ID": "12", "GITHUB_REPOSITORY": nightly.REPO,
               "RELEASE_MANUAL_NIGHTLY": "true"}
        with patch.dict(os.environ, env), patch.object(publish_release, "gh") as gh:
            with self.assertRaisesRegex(SystemExit, "requires a Nightly tag"):
                publish_release.publish()
            gh.assert_not_called()

    def test_public_release_rejects_packages_built_with_credentials(self):
        env = {"RELEASE_TAG": "nightly-202612041920-0200169523b6", "RELEASE_VERSION": "0.1.0",
               "RELEASE_CHANNEL": "nightly", "RELEASE_IDENTITY": "fixture", "RELEASE_COMMIT": "0200169523b6",
               "RELEASE_MANUAL_NIGHTLY": "true", "GITHUB_RUN_ID": "12", "GITHUB_REPOSITORY": nightly.REPO}
        provenance = {"ota_private_github": False, "ota_read_token_embedded": True}
        with patch.dict(os.environ, env), \
                patch.object(publish_release, "newest_package", return_value=None), \
                patch.object(publish_release, "collect", return_value=(None, [], provenance, [])), \
                patch.object(publish_release, "gh") as gh:
            with self.assertRaisesRegex(SystemExit, "built for anonymous updates"):
                publish_release.publish()
            gh.assert_not_called()

    def test_channel_and_identity_come_from_validated_tags(self):
        commit = "0200169523b623f233015f5bb83419505228274a"
        self.assertEqual(release_identity("refs/tags/v0.1.0", "0.1.0", commit),
                         ("stable", "0.1.0"))
        self.assertEqual(release_identity("refs/tags/nightly-202410011230-0200169523b6", "0.1.0", commit),
                         ("nightly", "0.1.0-nightly.202410011230"))
        with self.assertRaisesRegex(RuntimeError, "does not match the source commit"):
            release_identity("refs/tags/nightly-202410011230-aaaaaaaaaaaa", "0.1.0", commit)
        with self.assertRaisesRegex(RuntimeError, "Invalid Nightly UTC timestamp"):
            release_identity("refs/tags/nightly-202402301230-0200169523b6", "0.1.0", commit)

    def test_package_and_manifest_share_one_draft_before_publication(self):
        repo = tempfile.TemporaryDirectory()
        self.addCleanup(repo.cleanup)

        def git(*args):
            return subprocess.check_output(
                ["git", "-C", repo.name, "-c", "user.name=Release Test", "-c", "user.email=release@example.com",
                 "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", *args], text=True,
            ).strip()

        git("init", "--quiet")
        git("commit", "--quiet", "--allow-empty", "-m", "Previous release work")
        git("tag", "--no-sign", "-a", "v0.0.9", "-m", "Previous stable")
        git("commit", "--quiet", "--allow-empty", "-m", "Fix startup after an upgrade")
        commit = git("rev-parse", "HEAD")
        git("tag", "--no-sign", "v0.0.10")
        earlier_nightly = f"nightly-202410011200-{commit[:12]}"
        git("tag", "--no-sign", earlier_nightly)
        git("commit", "--quiet", "--allow-empty", "-m", "Work after the source commit")

        tag = f"nightly-202410011230-{commit[:12]}"
        release = {"tag_name": earlier_nightly, "draft": False, "prerelease": True,
                   "assets": [{"name": "latest.json"}, {"name": "latest.json.sig"}]}
        with patch.dict(os.environ, {"GIT_DIR": str(Path(repo.name) / ".git")}):
            self.assert_release_draft("stable", "v0.1.0", commit, ["Fix startup after an upgrade"],
                                      "compare/v0.0.9...v0.1.0", stable_releases=[{"tagName": "v0.0.9"}])
            self.assert_release_draft("nightly", tag, commit, ["Fix startup after an upgrade", "Previous release work"],
                                      f"commits/{commit}", manual=True)
            self.assert_release_draft("nightly", tag, commit, [], f"compare/{earlier_nightly}...{tag}",
                                      nightly_releases=[release])

    def assert_release_draft(self, channel, tag, commit, expected_subjects, history,
                             *, stable_releases=(), nightly_releases=(), manual=False):
        with self.subTest(channel=channel, history=history):
            env = {"RELEASE_TAG": tag, "RELEASE_VERSION": "0.1.0", "RELEASE_CHANNEL": channel,
                   "RELEASE_IDENTITY": "fixture", "RELEASE_COMMIT": commit,
                   "RELEASE_MANUAL_NIGHTLY": str(manual).lower(),
                   "GITHUB_RUN_ID": "12", "GITHUB_REPOSITORY": nightly.REPO}
            dmg = Path("Morino.dmg")
            tar_gz = Path("Morino.tar.gz")
            manifest_pair = [Path("latest.json"), Path("latest.json.sig")]
            provenance = {
                "ota_transport": "public-github",
                "bundle_id": "app.morino.client",
            }
            notes = []

            def gh_response(*args):
                if args[:2] == ("release", "create"):
                    notes.append(Path(args[args.index("--notes-file") + 1]).read_text(encoding="utf-8"))
                return json.dumps(stable_releases).encode()

            with patch.dict(os.environ, env), \
                    patch.object(nightly, "api", return_value=nightly_releases), \
                    patch.object(publish_release, "collect", return_value=(dmg, [tar_gz], provenance, [dmg, tar_gz])), \
                    patch.object(publish_release, "signer_secret", return_value=(Path("manifest.secret"), "pubB64")), \
                    patch.object(publish_release, "metadata", return_value=manifest_pair), \
                    patch.object(publish_release, "verify_draft") as verify, \
                    patch.object(publish_release, "update_rolling_nightly") as rolling, \
                    patch.object(publish_release, "gh", side_effect=gh_response) as gh:
                publish_release.publish()

            calls = [call.args for call in gh.call_args_list
                     if call.args[0] == "release" and call.args[1] != "list"]
            self.assertEqual([call[:3] for call in calls],
                             [("release", operation, tag) for operation in ("create", "upload", "edit")])
            self.assertIn("--draft", calls[0])
            self.assertEqual(calls[1][3:5], tuple(manifest_pair))
            self.assertIn("--latest=false" if channel == "nightly" else "--latest=true", calls[2])
            self.assertEqual(verify.call_args.args, (tag, [dmg, tar_gz, *manifest_pair]))
            if channel == "nightly":
                rolling.assert_called_once_with(tag, commit, *manifest_pair)
            else:
                rolling.assert_not_called()
            body, = notes
            self.assertIn(f"Source: `{commit}`", body)
            self.assertIn("## Changelog", body)
            subjects = [line[2:].rsplit(" (`", 1)[0] for line in body.splitlines() if line.startswith("- ")]
            self.assertEqual(subjects, expected_subjects)
            self.assertIn(f"[Full history](https://github.com/{nightly.REPO}/{history})", body)
            if manual:
                self.assertIn("requires manual installation", body)
            if not expected_subjects:
                self.assertIn("No new commits in this release.", body)


class SignerSecretTests(unittest.TestCase):
    def test_signer_secret_extracts_32_byte_seed_when_public_key_matches(self):
        seed = bytes(range(1, 33))
        pin = bytes(range(33, 65))
        pkcs8 = publish_release.PRIVATE_PKCS8_PREFIX + seed
        spki = publish_release.PUBLIC_DER_PREFIX + pin
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            with patch.dict(os.environ, {
                "MORINO_NIGHTLY_MANIFEST_KEY": "PEM",
                "MORINO_OTA_PUBLIC_KEYS": base64.b64encode(pin).decode(),
            }), patch.object(publish_release, "run", side_effect=[spki, pkcs8]):
                secret, pub_b64 = publish_release.signer_secret(root)
            self.assertEqual(secret.read_bytes().strip(), base64.b64encode(seed))
            self.assertEqual(pub_b64, base64.b64encode(pin).decode())
            self.assertEqual(secret.stat().st_mode & 0o777, 0o600)
            self.assertFalse((root / "key.pem").exists())


class NightlyPredecessorTests(unittest.TestCase):
    def test_predecessor_uses_metadata_on_the_package_release(self):
        tag = "nightly-202612041920-0200169523b6"
        manifest = {
            "id": "app.morino.client",
            "version": "0.1.0-nightly.202612041920+0200169523b6",
            "platforms": {
                "macos-aarch64": {
                    "url": f"https://github.com/{nightly.REPO}/releases/download/{tag}/Morino.tar.gz",
                    "sha256": "ab",
                    "size": 10,
                }
            },
        }
        release = {"tag_name": tag, "draft": False, "prerelease": True,
                   "assets": [{"name": "latest.json"}, {"name": "latest.json.sig"}]}
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            raw = root / "latest.json"
            raw.write_text("manifest")
            sig = root / "latest.json.sig"
            sig.write_text("signature")
            with patch.object(nightly, "api", return_value=[release]), \
                    patch.object(nightly, "download", side_effect=[raw, sig]) as download, \
                    patch.object(nightly, "verify_manifest", return_value=manifest):
                self.assertEqual(nightly.predecessor(root), manifest)
                self.assertEqual([call.args for call in download.call_args_list],
                                 [(tag, "latest.json", root), (tag, "latest.json.sig", root)])

    def test_internal_build_detects_unsigned_and_self_signed_dmgs(self):
        tag = "nightly-202612180828-361241c0667f"
        manifest = {
            "platforms": {"macos-aarch64": {
                "url": f"https://github.com/{nightly.REPO}/releases/download/{tag}/Morino.tar.gz"
            }},
        }
        notary_assets = [{"name": name} for name in sorted(nightly.FORMAL_NOTARY_EVIDENCE)]
        for assets in (
            [{"name": "Morino-0.1.0-nightly.202612161306+5da457395e46-macos-arm64-appkit-self-signed.dmg"}, *notary_assets],
            [{"name": "Octarium-0.1.0-nightly.202612161306+5da457395e46-macos-arm64-appkit-self-signed.dmg"}, *notary_assets],
            [{"name": "Morino-0.1.0-nightly.202612180828+361241c0667f-macos-arm64-appkit-self-signed.dmg"}, *notary_assets],
            [{"name": "Morino-0.1.0-nightly.202612180828+361241c0667f-macos-arm64-appkit-unsigned.dmg"}, *notary_assets],
            [{"name": "Morino-0.1.0-nightly.202612180828+361241c0667f-macos-arm64-self-signed.dmg"}, *notary_assets],
            [{"name": "Morino-0.1.0-nightly.202612180828+361241c0667f-macos-arm64-unsigned.dmg"}, *notary_assets],
            [{"name": "Morino-0.1.0-nightly.202612180828-macos-arm64-appkit.dmg"}],
            [{"name": "Morino-0.1.0-nightly.202612180828-macos-arm64.dmg"}],
        ):
            release = {"tag_name": tag, "draft": False, "assets": assets}
            with patch.object(nightly, "api", return_value=release):
                self.assertTrue(nightly.is_internal_build(manifest), assets[0]["name"])
        for name in (
            "Morino-0.1.0-nightly.202612180828-macos-arm64.dmg",
            "Morino-0.1.0-nightly.202612180828-macos-arm64-appkit.dmg",
            "Morino-0.1.0-nightly.202612180828+361241c0667f-macos-arm64-appkit-signed.dmg",
        ):
            signed = {"tag_name": tag, "draft": False, "assets": [{"name": name}, *notary_assets]}
            with patch.object(nightly, "api", return_value=signed):
                self.assertFalse(nightly.is_internal_build(manifest), name)

    def test_signed_release_must_belong_to_configured_repository(self):
        manifest = {"platforms": {"macos-aarch64": {
            "url": "https://github.com/TexasOct/Morino/releases/download/nightly-202612180828-361241c0667f/Morino.tar.gz"
        }}}
        self.assertEqual(nightly.previous_tag(manifest), "nightly-202612180828-361241c0667f")
        manifest["platforms"]["macos-aarch64"]["url"] = (
            "https://github.com/TexasOct/Morino-mirror/releases/download/nightly-202612180828-361241c0667f/Morino.tar.gz"
        )
        with self.assertRaisesRegex(SystemExit, "Invalid predecessor"):
            nightly.previous_tag(manifest)

    def test_manual_nightly_succeeds_from_legacy_self_signed_predecessor(self):
        repo = tempfile.TemporaryDirectory()
        self.addCleanup(repo.cleanup)

        def git(*args):
            return subprocess.check_output(
                ["git", "-C", repo.name, "-c", "user.name=Release Test", "-c", "user.email=release@example.com",
                 "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", *args], text=True,
            ).strip()

        git("init", "--quiet")
        git("commit", "--quiet", "--allow-empty", "-m", "Legacy release")
        commit = git("rev-parse", "HEAD")
        legacy_tag = f"nightly-202612180911-{commit[:12]}"
        git("tag", "--no-sign", legacy_tag)
        git("commit", "--quiet", "--allow-empty", "-m", "Migrate to NSH")
        new_commit = git("rev-parse", "HEAD")
        new_tag = f"nightly-202612181430-{new_commit[:12]}"
        legacy_release = {
            "tag_name": legacy_tag,
            "draft": False,
            "prerelease": True,
            "assets": [
                {"name": "latest.json"},
                {"name": "latest.json.sig"},
                {"name": f"Morino-0.1.0-nightly.202612180911+{commit[:12]}-macos-arm64-appkit-self-signed.dmg"},
            ],
        }

        def api_response(path):
            if path == f"releases/tags/{legacy_tag}":
                return legacy_release
            return [legacy_release]

        env = {
            "GIT_DIR": str(Path(repo.name) / ".git"),
            "RELEASE_TAG": new_tag,
            "RELEASE_VERSION": "0.1.0",
            "RELEASE_CHANNEL": "nightly",
            "RELEASE_IDENTITY": "0.1.0-nightly.202612181430",
            "RELEASE_COMMIT": new_commit,
            "RELEASE_MANUAL_NIGHTLY": "true",
            "GITHUB_REPOSITORY": nightly.REPO,
        }
        dmg = Path("Morino.dmg")
        tar_gz = Path("Morino.tar.gz")
        manifest_pair = [Path("latest.json"), Path("latest.json.sig")]
        provenance = {"ota_transport": "public-github", "bundle_id": "app.morino.ui"}
        with patch.dict(os.environ, env), \
                patch.object(nightly, "api", side_effect=api_response), \
                patch.object(publish_release, "collect", return_value=(dmg, [tar_gz], provenance, [dmg, tar_gz])), \
                patch.object(publish_release, "signer_secret", return_value=(Path("manifest.secret"), "pubB64")), \
                patch.object(publish_release, "metadata", return_value=manifest_pair), \
                patch.object(publish_release, "verify_draft"), \
                patch.object(publish_release, "update_rolling_nightly"), \
                patch.object(publish_release, "gh"):
            publish_release.publish()

    def test_manual_nightly_rejects_formal_signed_predecessor(self):
        legacy_tag = "nightly-202612180911-4fd6cf8ef368"
        formal_release = {
            "tag_name": legacy_tag,
            "draft": False,
            "prerelease": True,
            "assets": [
                {"name": "latest.json"},
                {"name": "latest.json.sig"},
                {"name": "Morino-0.1.0-nightly.202612180911-macos-arm64-appkit.dmg"},
                *({"name": name} for name in sorted(nightly.FORMAL_NOTARY_EVIDENCE)),
            ],
        }
        env = {
            "RELEASE_TAG": "nightly-202612181430-6f27124dedb4",
            "RELEASE_VERSION": "0.1.0",
            "RELEASE_CHANNEL": "nightly",
            "RELEASE_IDENTITY": "0.1.0-nightly.202612181430",
            "RELEASE_COMMIT": "6f27124dedb4",
            "RELEASE_MANUAL_NIGHTLY": "true",
            "GITHUB_REPOSITORY": nightly.REPO,
        }
        with patch.dict(os.environ, env), \
                patch.object(nightly, "api", side_effect=lambda p: formal_release if p == f"releases/tags/{legacy_tag}" else [formal_release]), \
                patch.object(publish_release, "gh") as gh:
            with self.assertRaisesRegex(SystemExit, "Continue with formal packages"):
                publish_release.publish()
            gh.assert_not_called()

    def test_select_skips_legacy_predecessor_without_macos_archive(self):
        legacy_tag = "nightly-202612180911-4fd6cf8ef368"
        legacy_release = {
            "tag_name": legacy_tag,
            "draft": False,
            "prerelease": True,
            "assets": [
                {"name": "latest.json"},
                {"name": "latest.json.sig"},
                {"name": "Morino-0.1.0-nightly.202612180911+4fd6cf8ef368-macos-arm64-appkit-signed.dmg"},
            ],
        }
        with patch.object(nightly, "api", side_effect=lambda p: legacy_release if p == f"releases/tags/{legacy_tag}" else [legacy_release]), \
                patch.object(nightly, "predecessor") as predecessor, \
                patch("builtins.print") as printer:
            nightly.select()
            predecessor.assert_not_called()
            printer.assert_not_called()

    def test_build_without_predecessor_omits_client_host(self):
        with patch.dict(os.environ, {"MORINO_OTA_PREDECESSOR": "", "MORINO_PREBUILT_DIR": ""}), \
                patch.object(nightly.subprocess, "run") as run:
            nightly.build()
        command = run.call_args.args[0]
        self.assertEqual(command[1:], ["packaging/distribute.py", "--formal-release"])
        self.assertNotIn("--client-host", command)

    def test_build_forwards_prebuilt_dir_when_set(self):
        with patch.dict(
            os.environ,
            {
                "MORINO_OTA_PREDECESSOR": "",
                "MORINO_PREBUILT_DIR": "target/prebuilt/darwin-arm64",
            },
        ), patch.object(nightly.subprocess, "run") as run:
            nightly.build()
        command = run.call_args.args[0]
        self.assertEqual(
            command[1:],
            [
                "packaging/distribute.py",
                "--formal-release",
                "--prebuilt-dir",
                "target/prebuilt/darwin-arm64",
            ],
        )

    def test_build_accepts_legacy_appkit_and_framework_free_predecessor_dmgs(self):
        tag = "nightly-202612180911-4fd6cf8ef368"
        manifest = {
            "id": "app.morino.client",
            "platforms": {"macos-aarch64": {
                "url": f"https://github.com/{nightly.REPO}/releases/download/{tag}/Morino.tar.gz"
            }},
        }
        for dmg_name in (
            "Morino-0.1.0-nightly.202612180911-macos-arm64-appkit.dmg",
            "Morino-0.1.0-nightly.202612180911-macos-arm64.dmg",
        ):
            with self.subTest(dmg_name=dmg_name):
                release = {"tag_name": tag, "assets": [{"name": dmg_name}]}
                env = {
                    "MORINO_OTA_PREDECESSOR": tag,
                    "MORINO_BUNDLE_ID": "app.morino.client",
                }
                with patch.dict(os.environ, env), \
                        patch.object(nightly, "predecessor", return_value=manifest), \
                        patch.object(nightly, "api", return_value=release), \
                        patch.object(nightly, "download", return_value=Path(dmg_name)), \
                        patch.object(nightly, "run") as run_cmd, \
                        patch.object(nightly.subprocess, "run") as sub_run:
                    nightly.build()
                command = sub_run.call_args.args[0]
                self.assertEqual(command[1:3], ["packaging/distribute.py", "--formal-release"])
                self.assertNotIn("--client-host", command)
                self.assertEqual(command[3], "--client-only-from")
                self.assertEqual(command[4].name, "Morino.app")
                self.assertEqual(run_cmd.call_args_list[-1].args[:2], ("hdiutil", "detach"))


class InstallerReleaseTests(unittest.TestCase):
    def test_collect_attaches_and_hashes_daemon_installer(self):
        commit = "0200169523b623f233015f5bb83419505228274a"
        version = "0.1.0"
        identity = "0.1.0-nightly.202612152351"
        fingerprint = "ab" * 20
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        root = Path(work.name)
        cwd = Path.cwd()
        os.chdir(root)
        self.addCleanup(os.chdir, cwd)

        mac = root / "release-candidate"
        mac.mkdir()
        dmg = mac / f"Morino-{version}-macos-arm64.dmg"
        dmg.write_bytes(b"dmg fixture")
        tar = mac / f"Morino-{version}-macos-aarch64.tar.gz"
        tar.write_bytes(b"tar fixture")
        (mac / "Morino.app-SHA256SUMS").write_text("fixture\n")
        (mac / "build-provenance.json").write_text(json.dumps({
            "source_commit": commit,
            "source_dirty": False,
            "target": "darwin-arm64",
            "mode": None,
            "nightly_identity": identity,
            "self_signed_fingerprint": fingerprint,
        }))
        (mac / "SHA256SUMS").write_text(
            f"{publish_release.sha(dmg)}  {dmg.name}\n"
            f"{publish_release.sha(tar)}  {tar.name}\n"
        )

        linux = root / "release-artifacts" / "linux-app"
        linux.mkdir(parents=True)
        linux_files = [
            linux / f"Morino-{version}-linux-x86_64.deb",
            linux / f"Morino-{version}-linux-x86_64.AppImage",
            linux / f"Morino-{version}-linux-x86_64.tar.gz",
        ]
        for path in linux_files:
            path.write_bytes(path.name.encode())
        (linux / "build-provenance.json").write_text(json.dumps({
            "source_commit": commit,
            "source_dirty": False,
            "target": "linux-x64",
        }))
        (linux / "SHA256SUMS").write_text(
            "".join(f"{publish_release.sha(path)}  {path.name}\n" for path in linux_files)
        )
        android = root / "release-artifacts" / "android-app"
        android.mkdir(parents=True)
        android_apk = android / f"Morino-{version}-android-aarch64.apk"
        android_apk.write_bytes(b"android apk fixture")
        android_sha = publish_release.sha(android_apk)
        (android / "build-provenance.json").write_text(json.dumps({
            "source_commit": commit,
            "source_dirty": False,
            "target": "android-arm64",
            "signing_mode": "debug",
            "artifacts": {android_apk.name: android_sha},
        }))
        (android / "SHA256SUMS").write_text(f"{android_sha}  {android_apk.name}\n")

        ios = root / "release-artifacts" / "ios-app"
        ios.mkdir(parents=True)
        ios_archive = ios / f"Morino-{version}-ios-arm64.ipa"
        ios_archive.write_bytes(b"ios unsigned ipa fixture")
        ios_sha = publish_release.sha(ios_archive)
        (ios / "build-provenance.json").write_text(json.dumps({
            "source_commit": commit,
            "source_dirty": False,
            "target": "ios-arm64",
            "signing_mode": "unsigned-ipa",
            "artifacts": {ios_archive.name: ios_sha},
        }))
        (ios / "SHA256SUMS").write_text(f"{ios_sha}  {ios_archive.name}\n")
        for target in publish_release.DAEMON_TARGETS:
            directory = root / "release-artifacts" / f"daemon-host-{target}"
            directory.mkdir(parents=True)
            archive = directory / f"morino-daemon-{version}-{target}.tar.gz"
            archive.write_bytes(f"daemon archive {target}".encode())
            (directory / "SHA256SUMS").write_text(
                f"{publish_release.sha(archive)}  {archive.name}\n"
            )
        output = root / "output"
        output.mkdir()
        env = {
            "RELEASE_MANUAL_NIGHTLY": "true",
            "MORINO_BUNDLE_ID": "app.morino.client",
            "MORINO_SELF_SIGNED_FINGERPRINT": fingerprint,
        }
        with patch.dict(os.environ, env):
            selected_dmg, archives, provenance, files = publish_release.collect(
                output, version, identity, commit
            )

        self.assertEqual(selected_dmg, output / f"Morino-{identity}-macos-arm64.dmg")
        self.assertEqual(
            [p.name for p in archives],
            [
                f"Morino-{identity}-macos-aarch64.tar.gz",
                f"Morino-{identity}-linux-x86_64.tar.gz",
                f"Morino-{identity}-android-aarch64.apk",
            ],
        )
        self.assertEqual(provenance["bundle_id"], "app.morino.client")
        self.assertFalse((output / "install-daemon.sh").exists())
        self.assertTrue(all(path.name != "install-daemon.sh" for path in files))
        sums = (output / "SHA256SUMS").read_text()
        self.assertNotIn("install-daemon.sh", sums)
        self.assertTrue(
            (output / f"morino-daemon-{identity}-linux-amd64.tar.gz").is_file()
        )
        self.assertTrue(
            (output / f"Morino-{identity}-android-aarch64.apk").is_file()
        )
        self.assertTrue(
            (output / f"Morino-{identity}-ios-arm64.ipa").is_file()
        )
        self.assertIn(f"Morino-{identity}-android-aarch64.apk", sums)
        self.assertIn(f"Morino-{identity}-ios-arm64.ipa", sums)
        self.assertTrue((output / "build-provenance-android-arm64.json").is_file())
        self.assertTrue((output / "build-provenance-ios-arm64.json").is_file())

    def test_inject_daemon_manifest_entries_signs_verifiable_manifest(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            key_pem = root / "ed25519.pem"
            subprocess.run(
                [str(nightly.openssl()), "genpkey", "-algorithm", "ED25519", "-out", str(key_pem)],
                check=True,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            pub_der = subprocess.check_output(
                [str(nightly.openssl()), "pkey", "-in", str(key_pem), "-pubout", "-outform", "DER"]
            )
            priv_der = subprocess.check_output(
                [str(nightly.openssl()), "pkey", "-in", str(key_pem), "-outform", "DER"]
            )
            pub_b64 = base64.b64encode(pub_der[len(publish_release.PUBLIC_DER_PREFIX):]).decode()
            secret_file = root / "manifest.secret"
            secret_file.write_text(base64.b64encode(priv_der[16:]).decode() + "\n", encoding="utf-8")

            latest = root / "latest.json"
            signature = root / "latest.json.sig"
            latest.write_text(
                json.dumps({"version": "0.2.0", "platforms": {"macos-aarch64": {"url": "https://example.com/app.tar.gz"}}}),
                encoding="utf-8",
            )
            base_url = "https://github.com/TexasOct/Morino/releases/download/v0.2.0"
            daemon_archives = {}
            for target in publish_release.DAEMON_TARGETS:
                archive = root / f"morino-daemon-0.2.0-{target}.tar.gz"
                archive.write_bytes(f"daemon-{target}-payload".encode())
                daemon_archives[f"daemon-{target}"] = archive

            with patch.dict(os.environ, {"MORINO_OTA_PUBLIC_KEYS": pub_b64}):
                publish_release.inject_daemon_manifest_entries(
                    root, latest, signature, secret_file, base_url, daemon_archives
                )
                verified = nightly.verify_manifest(
                    root, latest.read_bytes(), signature.read_bytes()
                )

            for target, archive in zip(publish_release.DAEMON_TARGETS, daemon_archives.values()):
                entry = verified["platforms"][f"daemon-{target}"]
                self.assertEqual(entry["url"], f"{base_url}/{archive.name}")
                self.assertEqual(entry["sha256"], publish_release.sha(archive))
            self.assertEqual(
                verified["platforms"]["macos-aarch64"]["url"],
                "https://example.com/app.tar.gz",
            )

    def test_update_rolling_nightly_continues_when_tag_ref_patch_fails(self):
        calls = []

        def fake_subprocess_run(cmd, **kwargs):
            calls.append(cmd)
            if cmd[:3] == ["gh", "release", "view"]:
                return subprocess.CompletedProcess(cmd, 0, "", "")
            if cmd[:2] == ["gh", "api"]:
                return subprocess.CompletedProcess(
                    cmd,
                    1,
                    "",
                    "gh: Resource not accessible by integration (HTTP 403)",
                )
            raise AssertionError(f"unexpected subprocess.run call: {cmd}")

        gh_calls = []

        def fake_gh(*args):
            gh_calls.append(args)
            return b""

        with patch.object(publish_release.subprocess, "run", side_effect=fake_subprocess_run), \
                patch.object(publish_release, "gh", side_effect=fake_gh):
            publish_release.update_rolling_nightly(
                "nightly-202612312350-6677b9794238",
                "6677b9794238a2d17e617a6d9b52499f2d453f8c",
                Path("latest.json"),
                Path("latest.json.sig"),
            )

        self.assertEqual(len(calls), 2)
        self.assertEqual(calls[1][0:3], ["gh", "api", f"repos/{nightly.REPO}/git/refs/tags/nightly"])
        self.assertEqual(len(gh_calls), 2)
        self.assertEqual(
            gh_calls[0],
            (
                "release",
                "upload",
                "nightly",
                Path("latest.json"),
                Path("latest.json.sig"),
                "--clobber",
                "--repo",
                nightly.REPO,
            ),
        )
        self.assertEqual(gh_calls[1][0:3], ("release", "edit", "nightly"))


if __name__ == "__main__":
    unittest.main()
