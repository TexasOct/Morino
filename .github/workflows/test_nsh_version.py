"""Tests for resolving the Cargo-locked NSH CLI version."""

import importlib.util
from pathlib import Path
import tempfile
import tomllib
import unittest


REPO_ROOT = Path(__file__).resolve().parents[2]
RESOLVER_PATH = REPO_ROOT / ".github/actions/setup-nsh/resolve_version.py"


def load_resolver():
    spec = importlib.util.spec_from_file_location("resolve_nsh_version", RESOLVER_PATH)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


RESOLVER = load_resolver()


class NshVersionResolutionTests(unittest.TestCase):
    def write_repo(self, cargo_toml: str, cargo_lock: str) -> Path:
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        (root / "Cargo.toml").write_text(cargo_toml, encoding="utf-8")
        (root / "Cargo.lock").write_text(cargo_lock, encoding="utf-8")
        return root

    def test_resolves_repository_nsh_version(self):
        lock_data = tomllib.loads((REPO_ROOT / "Cargo.lock").read_text(encoding="utf-8"))
        locked_base = next(
            pkg["version"]
            for pkg in lock_data["package"]
            if pkg["name"] == "nsh-base"
        )
        version = RESOLVER.resolve_nsh_version(REPO_ROOT)
        self.assertEqual(version, locked_base)

    def test_resolves_caret_spec_and_renamed_package_from_lockfile(self):
        root = self.write_repo(
            '[workspace.dependencies]\n'
            'nsh-base = "1.2"\n'
            'renamed-nsh = { package = "nsh-updater", version = "^1.2" }\n',
            '[[package]]\nname = "nsh-base"\nversion = "1.2.3"\n\n'
            '[[package]]\nname = "nsh-updater"\nversion = "1.2.3"\n\n'
            '[[package]]\nname = "nsh-engine"\nversion = "1.2.3"\n',
        )
        self.assertEqual(RESOLVER.resolve_nsh_version(root), "1.2.3")

    def test_rejects_mismatched_nsh_versions_including_engine(self):
        root = self.write_repo(
            '[workspace.dependencies]\nnsh-base = "1.2"\n',
            '[[package]]\nname = "nsh-base"\nversion = "1.2.3"\n\n'
            '[[package]]\nname = "nsh-engine"\nversion = "1.2.4"\n',
        )
        with self.assertRaisesRegex(RuntimeError, "Mismatched nsh-\\* versions"):
            RESOLVER.resolve_nsh_version(root)

    def test_rejects_missing_workspace_crate_in_lockfile(self):
        root = self.write_repo(
            '[workspace.dependencies]\nnsh-base = "1.2"\nnsh-updater = "1.2"\n',
            '[[package]]\nname = "nsh-base"\nversion = "1.2.3"\n',
        )
        with self.assertRaisesRegex(RuntimeError, "missing from .*Cargo\\.lock.*nsh-updater"):
            RESOLVER.resolve_nsh_version(root)

    def test_rejects_duplicate_versions_of_same_nsh_crate(self):
        root = self.write_repo(
            '[workspace.dependencies]\nnsh-base = "1.2"\n',
            '[[package]]\nname = "nsh-base"\nversion = "1.2.3"\n\n'
            '[[package]]\nname = "nsh-base"\nversion = "1.2.4"\n',
        )
        with self.assertRaisesRegex(RuntimeError, "Multiple versions found"):
            RESOLVER.resolve_nsh_version(root)

    def test_rejects_missing_workspace_nsh_dependencies(self):
        root = self.write_repo(
            '[workspace.dependencies]\nanyhow = "1.0"\n',
            '[[package]]\nname = "anyhow"\nversion = "1.0.0"\n',
        )
        with self.assertRaisesRegex(RuntimeError, "No nsh-\\* workspace dependencies"):
            RESOLVER.resolve_nsh_version(root)


if __name__ == "__main__":
    unittest.main()
