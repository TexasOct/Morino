import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import macos_nightly as nightly


class NightlyPredecessorTests(unittest.TestCase):
    def test_pointer_cannot_select_a_future_or_replayed_build(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            pointer = root / "channel.json"
            pointer.write_text('{"sequence": 9}')
            with patch.dict(os.environ, {"OCTARIUM_OTA_NIGHTLY_BUILD": "9"}), \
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
