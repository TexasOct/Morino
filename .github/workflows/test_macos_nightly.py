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
                patch.object(publish_release, "collect", return_value=(None, provenance, [])), \
                patch.object(publish_release, "gh") as gh:
            with self.assertRaisesRegex(SystemExit, "built for anonymous updates"):
                publish_release.publish()
            gh.assert_not_called()

    def test_channel_and_identity_come_from_validated_tags(self):
        commit = "0200169523b623f233015f5bb83419505228274a"
        self.assertEqual(release_identity("refs/tags/v0.1.0", "0.1.0", commit),
                         ("stable", "0.1.0"))
        self.assertEqual(release_identity("refs/tags/nightly-202410011230-0200169523b6", "0.1.0", commit),
                         ("nightly", "0.1.0-nightly.202410011230+0200169523b6"))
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
        git("tag", "--no-sign", "v0.0.10")  # This tag has no published release.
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
            dmg = Path("Octarium.dmg")
            manifest_pair = [Path("latest.json"), Path("latest.json.sig")]
            provenance = {"ota_transport": "public-github", "nightly_build": 12 if channel == "nightly" else None}
            notes = []

            def gh_response(*args):
                if args[:2] == ("release", "create"):
                    notes.append(Path(args[args.index("--notes-file") + 1]).read_text(encoding="utf-8"))
                return json.dumps(stable_releases).encode()

            with patch.dict(os.environ, env), \
                    patch.object(nightly, "api", return_value=nightly_releases), \
                    patch.object(publish_release, "collect", return_value=(dmg, provenance, [dmg])), \
                    patch.object(publish_release, "signer"), \
                    patch.object(publish_release, "metadata", return_value=manifest_pair), \
                    patch.object(publish_release, "verify_draft") as verify, \
                    patch.object(publish_release, "gh", side_effect=gh_response) as gh:
                publish_release.publish()

            calls = [call.args for call in gh.call_args_list
                     if call.args[0] == "release" and call.args[1] != "list"]
            self.assertEqual([call[:3] for call in calls],
                             [("release", operation, tag) for operation in ("create", "upload", "edit")])
            self.assertIn("--draft", calls[0])
            self.assertEqual(calls[1][3:5], tuple(manifest_pair))
            self.assertIn("--latest=false" if channel == "nightly" else "--latest=true", calls[2])
            self.assertEqual(verify.call_args.args, (tag, [dmg, *manifest_pair]))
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


class NightlyPredecessorTests(unittest.TestCase):
    def test_predecessor_uses_metadata_on_the_package_release(self):
        tag = "nightly-202612041920-0200169523b6"
        manifest = {"octarium": {
            "sequence": 11, "channel": "macos-direct/nightly",
            "manual_url": f"https://github.com/{nightly.REPO}/releases/tag/{tag}",
        }}
        release = {"tag_name": tag, "draft": False, "prerelease": True,
                   "assets": [{"name": "latest.json"}, {"name": "latest.json.sig"}]}
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            raw = root / "latest.json"
            raw.write_text("manifest")
            sig = root / "latest.json.sig"
            sig.write_text("signature")
            with patch.dict(os.environ, {"OCTARIUM_OTA_NIGHTLY_BUILD": "12"}), \
                    patch.object(nightly, "api", return_value=[release]), \
                    patch.object(nightly, "download", side_effect=[raw, sig]) as download, \
                    patch.object(nightly, "verify_manifest", return_value=manifest):
                self.assertEqual(nightly.predecessor(root), manifest)
                self.assertEqual([call.args for call in download.call_args_list],
                                 [(tag, "latest.json", root), (tag, "latest.json.sig", root)])

    def test_pointer_cannot_select_a_future_or_replayed_build(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            pointer = root / "channel.json"
            pointer.write_text('{"sequence": 9}')
            with patch.dict(os.environ, {"OCTARIUM_OTA_NIGHTLY_BUILD": "9"}), \
                    patch.object(nightly, "api", return_value=[]), \
                    patch.object(nightly, "download", return_value=pointer) as download:
                with self.assertRaisesRegex(SystemExit, "must precede"):
                    nightly.predecessor(root)
                download.assert_called_once_with(nightly.POINTER, "channel.json", root)

    def test_selection_follows_the_channel_signing_mode(self):
        internal = {"octarium": {"manual_url":
            f"https://github.com/{nightly.REPO}/releases/tag/nightly-example"}}
        for mode, internal_build, expected in (
            ("1", True, "nightly-example"),
            ("true", True, "nightly-example"),
            (None, False, "nightly-example"),
            ("1", False, ""),
            (None, True, ""),
        ):
            with (
                patch.dict(
                    os.environ,
                    {} if mode is None else {"OCTARIUM_NIGHTLY_MANUAL_INSTALL": mode},
                    clear=False,
                ),
                patch.object(nightly, "newest_package", return_value="nightly-example"),
                patch.object(nightly, "predecessor", return_value=internal),
                patch.object(nightly, "is_internal_build", return_value=internal_build),
                patch("builtins.print") as out,
            ):
                os.environ.pop("OCTARIUM_NIGHTLY_MANUAL_INSTALL", None) if mode is None else None
                nightly.select()
                printed = out.call_args.args[0] if out.called else ""
                self.assertEqual(printed, expected, (mode, internal_build))

    def test_signed_release_must_belong_to_configured_repository(self):
        manifest = {"octarium": {"manual_url":
            "https://github.com/TexasOct/Octarium/releases/tag/nightly-example"}}
        self.assertEqual(nightly.previous_tag(manifest), "nightly-example")
        manifest["octarium"]["manual_url"] = (
            "https://github.com/TexasOct/Octarium-mirror/releases/tag/nightly-example"
        )
        with self.assertRaisesRegex(SystemExit, "Invalid predecessor"):
            nightly.previous_tag(manifest)


class ManifestTests(unittest.TestCase):
    def test_retained_services_are_advertised_in_the_signed_manifest(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            image = root / "Octarium.dmg"
            image.write_bytes(b"image")
            provenance = {"bundle_id": "dev.octarium.ui",
                          "retained_service_payload": {"octarium-daemon": {}}}
            with patch.object(publish_release, "draft_asset_id", return_value=7), \
                    patch.object(publish_release, "openssl", return_value="openssl"), \
                    patch.object(publish_release, "run", return_value=b""), \
                    patch.object(publish_release, "verify_manifest"):
                publish_release.metadata(
                    root, root / "key", "tag", image, provenance, "0.1.0", "nightly", 3
                )
            manifest = json.loads((root / "latest.json").read_text())
            self.assertIs(manifest["octarium"]["retains_services"], True)
            provenance.pop("retained_service_payload")
            with patch.object(publish_release, "draft_asset_id", return_value=7), \
                    patch.object(publish_release, "openssl", return_value="openssl"), \
                    patch.object(publish_release, "run", return_value=b""), \
                    patch.object(publish_release, "verify_manifest"):
                publish_release.metadata(
                    root, root / "key", "tag", image, provenance, "0.1.0", "nightly", 3
                )
            self.assertNotIn("retains_services", json.loads((root / "latest.json").read_text())["octarium"])


if __name__ == "__main__":
    unittest.main()
