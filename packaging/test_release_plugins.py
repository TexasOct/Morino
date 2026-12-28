"""Unit tests for `packaging/release_plugins.py`."""

from __future__ import annotations

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release_plugins  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]


class ReleasePluginsTests(unittest.TestCase):
    def test_release_tsx_catalog_scope_strips_dev_only_and_restores_exact_bytes(self) -> None:
        catalog = ROOT / release_plugins.CATALOG_REL
        original = catalog.read_bytes()
        with release_plugins.release_tsx_catalog_scope(ROOT):
            scoped = catalog.read_text(encoding="utf-8")
            self.assertNotIn("@morino/plugin-pure-tsx", scoped)
            self.assertNotIn('"sample-pure-tsx"', scoped)
            self.assertNotIn('"rust-demo"', scoped)
            self.assertIn('"sessions"', scoped)
        self.assertEqual(catalog.read_bytes(), original)

    def test_release_tsx_catalog_scope_restores_on_exception(self) -> None:
        catalog = ROOT / release_plugins.CATALOG_REL
        original = catalog.read_bytes()
        with self.assertRaisesRegex(RuntimeError, "boom"):
            with release_plugins.release_tsx_catalog_scope(ROOT):
                self.assertNotIn('"rust-demo"', catalog.read_text(encoding="utf-8"))
                raise RuntimeError("boom")
        self.assertEqual(catalog.read_bytes(), original)


if __name__ == "__main__":
    unittest.main()
