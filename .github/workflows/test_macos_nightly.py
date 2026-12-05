import os
from pathlib import Path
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
                patch.object(publish_release, "gh", return_value=b'{"private":false}') as gh:
            with self.assertRaisesRegex(SystemExit, "built for anonymous updates"):
                publish_release.publish()
            gh.assert_called_once_with("api", f"repos/{nightly.REPO}")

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
        for channel, tag in (("stable", "v0.1.0"), ("nightly", "nightly-202410011230-0200169523b6")):
            with self.subTest(channel=channel):
                env = {"RELEASE_TAG": tag, "RELEASE_VERSION": "0.1.0", "RELEASE_CHANNEL": channel,
                       "RELEASE_IDENTITY": "fixture", "RELEASE_COMMIT": "0200169523b6",
                       "GITHUB_RUN_ID": "12", "GITHUB_REPOSITORY": nightly.REPO}
                dmg = Path("Octarium.dmg")
                manifest_pair = [Path("latest.json"), Path("latest.json.sig")]
                provenance = {"ota_private_github": False, "ota_read_token_embedded": False}
                if channel == "nightly":
                    env["RELEASE_MANUAL_NIGHTLY"] = "true"
                    provenance["nightly_build"] = 12
                with patch.dict(os.environ, env), \
                        patch.object(publish_release, "newest_package", return_value=None), \
                        patch.object(publish_release, "collect", return_value=(dmg, provenance, [dmg])), \
                        patch.object(publish_release, "signer"), \
                        patch.object(publish_release, "metadata", return_value=manifest_pair), \
                        patch.object(publish_release, "verify_draft") as verify, \
                        patch.object(publish_release, "gh", side_effect=lambda *args:
                                     b'{"private":false}' if args[0] == "api" else b"[]") as gh:
                    publish_release.publish()
                    calls = [call.args for call in gh.call_args_list
                             if call.args[0] == "release" and call.args[1] != "list"]
                    self.assertEqual([call[:3] for call in calls],
                                     [("release", operation, tag) for operation in ("create", "upload", "edit")])
                    self.assertIn("--draft", calls[0])
                    self.assertEqual(calls[1][3:5], tuple(manifest_pair))
                    self.assertIn("--latest=false" if channel == "nightly" else "--latest=true", calls[2])
                    self.assertEqual(verify.call_args.args, (tag, [dmg, *manifest_pair]))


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

    def test_signed_release_must_belong_to_configured_repository(self):
        manifest = {"octarium": {"manual_url":
            "https://github.com/TexasOct/Octarium/releases/tag/nightly-example"}}
        self.assertEqual(nightly.previous_tag(manifest), "nightly-example")
        manifest["octarium"]["manual_url"] = (
            "https://github.com/TexasOct/Octarium-mirror/releases/tag/nightly-example"
        )
        with self.assertRaisesRegex(SystemExit, "Invalid predecessor"):
            nightly.previous_tag(manifest)


if __name__ == "__main__":
    unittest.main()
