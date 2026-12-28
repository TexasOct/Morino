"""Temporarily strip `dev_only` TSX plugins during release `nsh package` builds."""

from __future__ import annotations

from contextlib import contextmanager
from pathlib import Path
import sys
from typing import Iterator

CATALOG_REL = Path("apps/morino-client/views/plugins/catalog.generated.ts")


def _load_release_tsx_catalog(root: Path) -> str:
    scripts_dir = str(root / "scripts")
    added = False
    if scripts_dir not in sys.path:
        sys.path.insert(0, scripts_dir)
        added = True
    try:
        import sync_client_plugins

        return sync_client_plugins.release_tsx_catalog(root)
    finally:
        if added and sys.path and sys.path[0] == scripts_dir:
            sys.path.pop(0)


@contextmanager
def release_tsx_catalog_scope(root: Path) -> Iterator[None]:
    """Rewrite `catalog.generated.ts` without `dev_only` plugins for the block.

    Restores exact original bytes in `finally:`. Gracefully no-ops when run
    against synthetic test roots that lack `plugins/` or `catalog.generated.ts`.
    """
    catalog_path = root / CATALOG_REL
    plugins_dir = root / "plugins"
    if not catalog_path.is_file() or not plugins_dir.is_dir():
        yield
        return
    original = catalog_path.read_bytes()
    release_text = _load_release_tsx_catalog(root)
    catalog_path.write_text(release_text, encoding="utf-8")
    try:
        yield
    finally:
        catalog_path.write_bytes(original)
