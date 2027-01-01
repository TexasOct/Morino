import json
import os
import unittest
from unittest.mock import patch

from cache_cleanup import PREFIXES, main, superseded


class CacheCleanupTests(unittest.TestCase):
    def test_only_older_compatible_snapshots_for_successful_jobs(self):
        for job, prefix in PREFIXES.items():
            with self.subTest(job=job):
                old = dict(key=f"{prefix}-12345678-aaaaaaaa", ref="refs/heads/main",
                           version="v1", created_at="2027-01-01T00:00:00Z", size_in_bytes=100)
                new = dict(old, key=f"{prefix}-12345678-bbbbbbbb", created_at="2027-01-02T00:00:00Z")
                rows = [new, old, dict(old, ref="refs/tags/v1"), dict(old, version="v2"),
                        dict(old, key=f"{prefix}-87654321-aaaaaaaa"), dict(old, key="unrelated")]
                success = {job: {"result": "success"}}
                self.assertEqual(list(superseded(rows, success)), [old])
                self.assertEqual(list(superseded([old, dict(new, size_in_bytes=0)], success)), [])
                self.assertEqual(list(superseded([old], success)), [])
                for status in ("failure", "cancelled", "skipped"):
                    self.assertEqual(list(superseded(rows, {job: {"result": status}})), [])

    def test_cleanup_compares_all_pages_before_deleting_by_id(self):
        entry = dict(ref="refs/heads/main", version="v1", size_in_bytes=100)
        prefix = "morino-v1-nsh2-dist-ios-arm64-nsh-Darwin-arm64-a646b2de-"
        old = dict(entry, id=1, key=prefix + "bcfea0a4", created_at="2027-01-01T00:00:00Z")
        new = dict(entry, id=2, key=prefix + "5f1d93d4", created_at="2027-01-01T00:00:00.123Z")
        pages = [{"actions_caches": [old]}, {"actions_caches": [new]}]
        results = {"ios-arm64": {"result": "success"}}
        with patch.dict(os.environ, WARMUP_RESULTS=json.dumps(results)), \
                patch("cache_cleanup.subprocess.check_output", return_value=json.dumps(pages)), \
                patch("cache_cleanup.subprocess.run") as delete:
            main()
        delete.assert_called_once_with(
            ["gh", "api", "--method", "DELETE", "repos/{owner}/{repo}/actions/caches/1"],
            check=True,
        )
