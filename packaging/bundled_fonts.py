"""Copy build-time fetched fonts from the shared cache into an app bundle."""

import hashlib
import json
import os
import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "ui/kit/fonts.json"
BUNDLE_REL = Path("nsh/assets/@morino-ui-kit/fonts")


def cache_dir() -> Path:
    explicit = os.environ.get("MORINO_FONT_CACHE_DIR", "").strip()
    if explicit:
        return Path(explicit)
    xdg = os.environ.get("XDG_CACHE_HOME", "").strip()
    if xdg:
        return Path(xdg) / "morino/fonts"
    return Path.home() / ".cache/morino/fonts"


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def install_bundled_fonts(app_bundle: Path) -> None:
    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    root = cache_dir()
    dest_dir = app_bundle / BUNDLE_REL
    dest_dir.mkdir(parents=True, exist_ok=True)
    for entry in manifest["fonts"]:
        name = entry["file"]
        expected_sha = entry["sha256"]
        expected_size = entry["size"]
        src = root / expected_sha / name
        if not src.is_file():
            raise SystemExit(
                f"missing cached font {src}; run `cargo build` first to populate the font cache"
            )
        if src.stat().st_size != expected_size or sha256_file(src) != expected_sha:
            raise SystemExit(
                f"cached font integrity check failed for {src} (expected {expected_sha})"
            )
        shutil.copy2(src, dest_dir / name)
