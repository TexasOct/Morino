"""Unit tests for NSH + Cargo CI cache key resolution and pruning."""

from __future__ import annotations

import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

SCRIPT_PATH = (
    Path(__file__).resolve().parents[1] / "actions" / "rust-dist-cache" / "nsh_cache.py"
)
SPEC = importlib.util.spec_from_file_location("nsh_cache", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
nsh_cache = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = nsh_cache
SPEC.loader.exec_module(nsh_cache)


@unittest.skipUnless(shutil.which("zstd") and shutil.which("bash"), "needs zstd and bash")
class R2CacheTests(unittest.TestCase):
    def test_snapshot_round_trip_and_branch_guard(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            aws = root / "aws"
            aws.write_text("""#!/bin/bash
set -eu
case "$3" in
  s3) cp "$5" "$HOME/snapshot"; echo "${8#cachekey=}" > "$HOME/key" ;;
  s3api)
    if [[ ! -e "$HOME/snapshot" ]]; then echo "(NoSuchKey)" >&2; exit 1; fi
    cp "$HOME/snapshot" "${!#}"; cat "$HOME/key" ;;
  *) exit 1 ;;
esac
""")
            aws.chmod(0o700)
            output = root / "output"
            source = root / "work" / "target" / "deps" / "lib"
            source.parent.mkdir(parents=True)
            source.write_text("cached")
            stamp = 1_700_000_000_123_456_789
            os.utime(source, ns=(stamp, stamp))
            stamp = source.stat().st_mtime_ns
            workspaces = [root / ws for ws in nsh_cache.NSH_WORKSPACES]
            app = workspaces[0].parent
            records = ("cargo-nshm-cache.json", "describe-cache.json", "describe-stat-cache.json")
            for record in records:
                _write(app / record, "record")
            _write(app / "session.json", "private")
            for ws in workspaces:
                for item in ("Cargo.lock", "Cargo.toml", "describe/main.rs", "hack/lib.rs",
                             "hack/Cargo.toml", ".built/stat-cache.json", "target/describe/build/lib",
                             ".describe.lock", "description.json"):
                    _write(ws / item, "generated")
            cache_paths = [source.parent, *(ws / "Cargo.lock" for ws in workspaces)]
            env = dict(os.environ, HOME=tmp, RUNNER_TEMP=tmp, GITHUB_OUTPUT=str(output),
                       PATH=tmp + os.pathsep + os.environ["PATH"], R2_BUCKET="test",
                       R2_ENDPOINT="https://example.invalid", CACHE_KEY="test-12345678",
                       CACHE_PATHS="\n".join(map(str, cache_paths)), GITHUB_REF="refs/heads/test")
            cmd = ["bash", str(SCRIPT_PATH.with_name("r2.sh"))]
            subprocess.run(cmd + ["restore"], env=env, check=True)
            self.assertFalse(output.exists())
            # Include the macOS system shell even when Homebrew Bash is first.
            shells = {shutil.which("bash")}
            if Path("/bin/bash").is_file():
                shells.add("/bin/bash")
            for shell in shells:
                with self.subTest(shell=shell):
                    denied = subprocess.run(
                        [shell, cmd[1], "save"], env=env, capture_output=True, text=True
                    )
                    self.assertEqual(denied.returncode, 1)
                    self.assertIn("only main may save snapshots", denied.stderr)
                    self.assertFalse((root / "snapshot").exists())
            env["GITHUB_REF"] = "refs/heads/main"
            subprocess.run(cmd + ["save"], env=env, check=True)
            for key, exact in [("test-12345678", True), ("test-87654321", False)]:
                shutil.rmtree(app)
                source.unlink()
                output.write_text("")
                env["CACHE_KEY"] = key
                subprocess.run(cmd + ["restore"], env=env, check=True)
                self.assertEqual(source.read_text(), "cached")
                self.assertEqual(source.stat().st_mtime_ns, stamp)
                for record in records:
                    self.assertEqual((app / record).read_text(), "record")
                self.assertFalse((app / "session.json").exists())
                for ws in workspaces:
                    for item in ("Cargo.lock", "Cargo.toml", "describe/main.rs", "hack/lib.rs",
                                 "hack/Cargo.toml", ".built/stat-cache.json", "target/describe/build/lib"):
                        self.assertEqual((ws / item).read_text(), "generated")
                    self.assertFalse((ws / ".describe.lock").exists())
                    self.assertEqual((ws / "description.json").read_text(), "generated")
                self.assertIn("matched=test-12345678", output.read_text())
                self.assertEqual("hit=true" in output.read_text(), exact)


def _write(path: Path, content: str) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    return path


class NshCacheTests(unittest.TestCase):
    def _make_repo(self, root: Path) -> dict:
        _write(root / "Cargo.toml", "[workspace]\nmembers = [\"apps/morino-client\"]\n")
        _write(root / "Cargo.lock", "version = 4\n")
        _write(root / "apps/morino-client/Cargo.toml", "[package]\nname = \"morino-client\"\n")
        _write(root / "apps/morino-client/nsh.json", '{"rust": ["."]}\n')
        _write(root / "ui/kit/fonts.json", '{"fonts": []}\n')
        _write(root / ".github/actions/rust-dist-cache/nsh_cache.py", "# helper\n")
        return {
            "workspace_members": ["ws-client"],
            "packages": [
                {
                    "id": "ws-client",
                    "name": "morino-client",
                    "version": "0.1.0",
                    "manifest_path": str(root / "apps/morino-client/Cargo.toml"),
                    "source": None,
                    "targets": [{"name": "morino", "kind": ["bin"]}],
                }
            ],
        }

    def test_resolve_key_changes_for_nsh_fonts_lock_version_and_target_env(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve() / "repo"
            home = Path(tmp).resolve() / "home"
            cargo_home = home / ".cargo"
            meta = self._make_repo(root)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            source = _write(root / "src/lib.rs", "// old")
            subprocess.run(["git", "add", "."], cwd=root, check=True)

            def resolve(nsh_version="0.11.1", os_name="Darwin", env=None):
                def fake_stdout(cmd, cwd=None):
                    if cmd == ["rustc", "-Vv"]:
                        return "rustc 1.100.0\nhost: aarch64-apple-darwin\n"
                    if cmd == ["cargo", "-V"]:
                        return "cargo 1.100.0\n"
                    return json.dumps(meta)

                with patch.object(nsh_cache, "_run_stdout", side_effect=fake_stdout), patch.object(
                    nsh_cache,
                    "_load_resolve_nsh_version",
                    return_value=lambda _root: nsh_version,
                ):
                    return nsh_cache.resolve_cache_config(
                        scope="dist-macos-arm64-nsh",
                        prefix="morino-v1",
                        repo_root=root,
                        cargo_home=cargo_home,
                        home=home,
                        os_name=os_name,
                        arch="arm64",
                        env={"MACOSX_DEPLOYMENT_TARGET": "13.0"} if env is None else env,
                    )

            base = resolve()
            self.assertIn("morino-v1-nsh2-dist-macos-arm64-nsh-Darwin-arm64-", base["cache_key"])
            self.assertTrue(base["cache_key"].startswith(base["restore_key"]))

            darwin_paths = base["cache_paths"]
            self.assertIn(str(home / "Library/Caches/nsh"), darwin_paths)
            self.assertIn(str(home / ".nsh"), darwin_paths)
            self.assertIn(str(home / ".cache/morino/fonts"), darwin_paths)
            self.assertIn(str(root / "apps/morino-client/.nsh/rust/Cargo.lock"), darwin_paths)
            self.assertIn(str(root / "apps/morino-client/.nsh/rust-describe/Cargo.lock"), darwin_paths)
            self.assertIn(str(root / "target"), darwin_paths)
            self.assertIn(str(cargo_home / "registry"), darwin_paths)
            self.assertIn(str(cargo_home / "git"), darwin_paths)

            source.write_text("// new")
            changed = resolve()
            self.assertEqual(changed["restore_key"], base["restore_key"])
            self.assertNotEqual(changed["cache_key"], base["cache_key"])
            source.write_text("// old")
            self.assertEqual(resolve()["cache_key"], base["cache_key"])

            linux = resolve(os_name="Linux", env={})
            self.assertIn(str(home / ".cache/nsh"), linux["cache_paths"])
            self.assertNotEqual(linux["restore_key"], base["restore_key"])

            _write(root / "apps/morino-client/nsh.json", '{"rust": [".", "../../ui/text"]}\n')
            after_nsh_json = resolve()
            self.assertEqual(after_nsh_json["restore_key"], base["restore_key"])
            self.assertNotEqual(after_nsh_json["cache_key"], base["cache_key"])

            _write(root / "ui/kit/fonts.json", '{"fonts": [{"file": "a.ttf"}]}\n')
            after_fonts = resolve()
            self.assertNotEqual(after_fonts["cache_key"], after_nsh_json["cache_key"])

            _write(root / "Cargo.lock", "version = 4\n# changed\n")
            after_lock = resolve()
            self.assertNotEqual(after_lock["cache_key"], after_fonts["cache_key"])

            after_nsh_ver = resolve(nsh_version="0.11.2")
            self.assertNotEqual(after_nsh_ver["restore_key"], after_lock["restore_key"])

            after_deploy = resolve(env={"MACOSX_DEPLOYMENT_TARGET": "14.0"})
            self.assertNotEqual(after_deploy["restore_key"], after_lock["restore_key"])

    def test_prepare_sources_only_backdates_identical_tracked_inputs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            same = _write(root / "src/lib.rs", "unchanged")
            changed = _write(root / "src/main.rs", "old")
            subprocess.run(["git", "add", "."], cwd=root, check=True)
            for path in (same, changed):
                os.utime(path, (100, 100))
            self.assertEqual(nsh_cache.prepare_sources(root), 0)
            changed.write_text("new")
            for path in (same, changed):
                os.utime(path, (200, 200))
            self.assertEqual(nsh_cache.prepare_sources(root), 1)
            self.assertEqual(same.stat().st_mtime, 100)
            self.assertEqual(changed.stat().st_mtime, 200)

    def test_resource_removal_invalidates_watched_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            folder = root / "assets/syntax/grammars"
            keep = _write(folder / "keep.sublime-syntax", "keep")
            removed = _write(folder / "old.sublime-syntax", "old")
            subprocess.run(["git", "add", "."], cwd=root, check=True)
            for path in (folder, keep):
                os.utime(path, (100, 100))
            nsh_cache.prepare_sources(root)
            removed.unlink()
            for path in (folder, keep):
                os.utime(path, (200, 200))
            nsh_cache.prepare_sources(root)
            self.assertEqual(keep.stat().st_mtime, 100)
            self.assertEqual(folder.stat().st_mtime, 200)

    def test_prune_keeps_union_of_root_and_nsh_runner_crates_and_strips_transients(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve() / "repo"
            home = Path(tmp).resolve() / "home"
            cargo_home = home / ".cargo"
            self._make_repo(root)

            root_meta = {
                "workspace_members": ["ws-client", "ws-kit"],
                "packages": [
                    {
                        "id": "ws-client",
                        "name": "morino-client",
                        "version": "0.1.0",
                        "manifest_path": str(root / "apps/morino-client/Cargo.toml"),
                        "source": None,
                        "targets": [{"name": "morino-client", "kind": ["lib"]}],
                    },
                    {
                        "id": "ws-kit",
                        "name": "morino-ui-kit",
                        "version": "0.1.0",
                        "manifest_path": str(root / "ui/kit/Cargo.toml"),
                        "source": None,
                        "targets": [{"name": "morino_ui_kit", "kind": ["lib"]}],
                    },
                ],
            }

            _write(
                root / "Cargo.lock",
                """# root lock
version = 4

[[package]]
name = "morino-daemon"
version = "0.1.0"

[[package]]
name = "morino-client"
version = "0.1.0"

[[package]]
name = "morino-ui-kit"
version = "0.1.0"

[[package]]
name = "serde"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "libz-sys"
version = "1.1.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "custom-git"
version = "0.1.0"
source = "git+https://example.com/custom.git#1234567890abcdef"
""",
            )
            _write(
                root / "apps/morino-client/.nsh/rust/Cargo.lock",
                """version = 4

[[package]]
name = "nsh-app-morino-client-bb3cac70-android"
version = "0.0.0"

[[package]]
name = "nsh-app-morino-client-bb3cac70-helper"
version = "0.0.0"
source = "path+local"

[[package]]
name = "morino-ui-kit"
version = "0.1.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "quickjs-jit-sys"
version = "0.2.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "nsh-js"
version = "0.11.1"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "nsh-platform-android"
version = "0.11.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
""",
            )
            _write(
                root / "apps/morino-client/.nsh/rust-describe/Cargo.lock",
                """version = 4

[[package]]
name = "cairo-rs"
version = "0.22.11"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "core-foundation"
version = "0.10.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
""",
            )

            _write(
                cargo_home / "registry/src/idx/serde-1.0.0/Cargo.toml",
                '[package]\nname = "serde"\nversion = "1.0.0"\n',
            )
            _write(
                cargo_home / "registry/src/idx/libz-sys-1.1.0/Cargo.toml",
                '[package]\nname = "libz-sys"\nversion = "1.1.0"\n\n[lib]\nname = "z"\n',
            )
            _write(cargo_home / "registry/src/idx/libz-sys-1.1.0/build.rs", "fn main() {}\n")
            _write(
                cargo_home / "registry/src/idx/quickjs-jit-sys-0.2.0/Cargo.toml",
                '[package]\nname = "quickjs-jit-sys"\nversion = "0.2.0"\n',
            )
            _write(
                cargo_home / "registry/src/idx/quickjs-jit-sys-0.2.0/build.rs",
                "fn main() {}\n",
            )
            _write(
                cargo_home / "registry/src/idx/nsh-js-0.11.1/Cargo.toml",
                '[package]\nname = "nsh-js"\nversion = "0.11.1"\n',
            )
            _write(
                cargo_home / "registry/src/idx/nsh-platform-android-0.11.1/Cargo.toml",
                '[package]\nname = "nsh-platform-android"\nversion = "0.11.1"\n',
            )
            _write(
                cargo_home / "git/checkouts/custom-abc/1234567/Cargo.toml",
                '[package]\nname = "custom-git"\nversion = "0.1.0"\n',
            )

            target = root / "target"
            prof = target / "aarch64-linux-android/runner"
            keep_entries = [
                prof / "libnsh.so",
                target / "dist/morino-daemon",
                target / "dist/.fingerprint/morino-daemon-123/bin",
                prof / "deps/libnsh_app_morino_client_bb3cac70_android.so",
                prof / "incremental/cache",
                prof / "deps/libmorino_client-abcd1234.rlib",
                prof / "deps/libmorino_ui_kit-abcd1234.rlib",
                prof / "deps/libnsh_app_morino_client_bb3cac70_android-abcd1234.so",
                prof / "build/morino-client-abcd1234/output",
                prof / ".fingerprint/morino-ui-kit-abcd1234/invoked.timestamp",
                root / "apps/morino-client/.nsh/rust/target/runner/deps/libnsh_js-123.rlib",
                root / "apps/morino-client/.nsh/rust-describe/target/debug/deps/libmorino_client-123.rmeta",
                prof / ".fingerprint/nsh-app-morino-client-bb3cac70-android-abcdef/lib",
                prof / "nsh-app-morino-client-bb3cac70-android",
                target / "describe/build/nsh-js/123/out/libnsh_js-123.rlib",
                target / "describe/build/nsh-app-morino-client-bb3cac70-helper/123/fingerprint/lib",
                target / nsh_cache.SOURCE_TIMES,
                cargo_home / "registry/src/idx/nsh-js-0.11.1/src/lib.rs",
                target / "CACHEDIR.TAG",
                prof / "deps/libserde-abcd1234.rlib",
                prof / "deps/libnsh_js-abcd1234.rlib",
                prof / "deps/libnsh_platform_android-abcd1234.rlib",
                prof / "deps/libquickjs_jit_sys-abcd1234.a",
                prof / "deps/libz-abcd1234.rlib",
                prof / "deps/libcairo_rs-abcd1234.rlib",
                prof / "deps/libcore_foundation-abcd1234.rlib",
                prof / "deps/serde",  # Cargo bare-name build-dir layout
                prof / "build/quickjs-jit-sys-abcd1234/output",
                prof / "build/libz-sys-abcd1234/output",
                prof / ".fingerprint/nsh-js-abcd1234/invoked.timestamp",
                prof / ".fingerprint/quickjs-jit-sys-abcd1234/invoked.timestamp",
                prof / ".fingerprint/serde/invoked.timestamp",
                cargo_home / "registry/src/idx/quickjs-jit-sys-0.2.0/lib.rs",
                cargo_home / "registry/src/idx/libz-sys-1.1.0/lib.rs",
                cargo_home / "registry/cache/idx/serde-1.0.0.crate",
                cargo_home / "registry/cache/idx/nsh-js-0.11.1.crate",
                cargo_home / "registry/cache/idx/nsh-platform-android-0.11.1.crate",
                cargo_home / "registry/cache/idx/quickjs-jit-sys-0.2.0.crate",
                cargo_home / "registry/cache/idx/cairo-rs-0.22.11.crate",
                cargo_home / "registry/cache/idx/core-foundation-0.10.1.crate",
                cargo_home / "registry/index/idx/.cache/s/e/serde",
                cargo_home / "git/db/custom-abc/HEAD",
                cargo_home / "git/checkouts/custom-abc/1234567/Cargo.toml",
                home / "Library/Caches/nsh/typescript-7.0.2-darwin-arm64/tsc",
                home / ".nsh/bin/nsh",
                home / ".cache/morino/fonts/abc/inter.ttf",
            ]
            drop_entries = [
                target / "distribution/morino-only/a.apk",
                target / "prebuilt/darwin-arm64/morino-daemon",
                target / "standalone/host/morino.tar.gz",
                prof / "deps/libremoved_crate-12345678.rlib",
                prof / "Morino.app/Contents/MacOS/Morino",
                root / "apps/morino-client/.nsh/rust/target/prebuilt/Morino.apk",
                cargo_home / "credentials.toml",
                cargo_home / "registry/src/idx/serde-1.0.0/lib.rs",
                cargo_home / "registry/src/idx/stale-sys-9.9.9/lib.rs",
                cargo_home / "registry/cache/idx/stale-9.9.9.crate",
                cargo_home / "registry/index/idx/.cache/s/t/stale",
                cargo_home / "git/db/stale-repo/HEAD",
                cargo_home / "git/checkouts/stale-repo/deadbeef/Cargo.toml",
                cargo_home / "git/checkouts/custom-abc/oldrev/Cargo.toml",
                home / "Library/Caches/nsh/dev-sessions/session.sock",
                home / "Library/Caches/nsh/updates/pending",
            ]
            for path in keep_entries + drop_entries:
                if not path.exists():
                    _write(path, "data")

            calls: list[list[str]] = []

            def fake_stdout(cmd, cwd=None):
                calls.append(cmd)
                self.assertNotIn("--manifest-path", cmd)
                self.assertIn("--no-deps", cmd)
                self.assertIn("--offline", cmd)
                return json.dumps(root_meta)

            with patch.object(nsh_cache, "_run_stdout", side_effect=fake_stdout):
                summary = nsh_cache.prune_caches(
                    repo_root=root,
                    cargo_home=cargo_home,
                    home=home,
                    os_name="Darwin",
                    env={},
                )

            self.assertEqual(len(calls), 1)
            self.assertEqual(summary["kept_packages"], 13)
            self.assertEqual(summary["kept_src_packages"], 4)
            for path in keep_entries:
                self.assertTrue(path.exists(), f"expected kept path to exist: {path}")
            for path in drop_entries:
                self.assertFalse(path.exists(), f"expected stale path to be pruned: {path}")

    def test_toml_fallback_matches_lockfile_and_manifest_rules(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            lock = _write(
                root / "Cargo.lock",
                """# comment
version = 4

[[package]]
name = "alpha"
version = "1.2.3"
source = "registry+https://example.com/index" # inline comment

[[package]]
name = "local-only"
version = "0.1.0"

[[package]]
name = "beta"
version = "0.4.0"
source = 'git+https://example.com/beta.git?rev=abc#abcdef1234'

[metadata]
checksum = "ignore-me"
""",
            )
            manifest_auto = _write(
                root / "auto/Cargo.toml",
                '[package]\nname = "alpha"\nversion = "1.2.3"\n\n[lib]\nname = "alpha_lib"\n\n[[bin]]\nname = "alpha-cli"\n',
            )
            _write(root / "auto/build.rs", "fn main() {}\n")
            manifest_disabled = _write(
                root / "disabled/Cargo.toml",
                '[package]\nname = "beta"\nversion = "0.4.0"\nbuild = false # skip\n',
            )
            _write(root / "disabled/build.rs", "fn main() {}\n")
            manifest_custom = _write(
                root / "custom/Cargo.toml",
                '[package]\nname = "gamma"\nversion = "0.5.0"\nbuild = "gen.rs"\n',
            )

            expected_lock = [
                {
                    "name": "alpha",
                    "version": "1.2.3",
                    "source": "registry+https://example.com/index",
                },
                {"name": "local-only", "version": "0.1.0", "source": None},
                {
                    "name": "beta",
                    "version": "0.4.0",
                    "source": "git+https://example.com/beta.git?rev=abc#abcdef1234",
                },
            ]
            fallback_lock = nsh_cache._parse_lockfile_packages_fallback(
                lock.read_text(encoding="utf-8")
            )
            self.assertEqual(fallback_lock, expected_lock)
            self.assertEqual(
                nsh_cache._inspect_manifest_data(
                    nsh_cache._parse_manifest_fallback(manifest_auto.read_text(encoding="utf-8")),
                    manifest_auto,
                    "alpha",
                ),
                (frozenset({"alpha", "alpha_lib", "alpha-cli"}), True),
            )
            self.assertEqual(
                nsh_cache._inspect_manifest_data(
                    nsh_cache._parse_manifest_fallback(
                        manifest_disabled.read_text(encoding="utf-8")
                    ),
                    manifest_disabled,
                    "beta",
                ),
                (frozenset({"beta"}), False),
            )
            self.assertEqual(
                nsh_cache._inspect_manifest_data(
                    nsh_cache._parse_manifest_fallback(
                        manifest_custom.read_text(encoding="utf-8")
                    ),
                    manifest_custom,
                    "gamma",
                ),
                (frozenset({"gamma"}), True),
            )

            if nsh_cache.tomllib is not None:
                self.assertEqual(nsh_cache._parse_lockfile_packages(lock), expected_lock)
                for path, name in (
                    (manifest_auto, "alpha"),
                    (manifest_disabled, "beta"),
                    (manifest_custom, "gamma"),
                ):
                    self.assertEqual(
                        nsh_cache._inspect_package_manifest(path, name),
                        nsh_cache._inspect_manifest_data(
                            nsh_cache._parse_manifest_fallback(path.read_text(encoding="utf-8")),
                            path,
                            name,
                        ),
                    )


if __name__ == "__main__":
    unittest.main()
