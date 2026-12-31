"""Unit tests for NSH + Cargo CI cache key resolution and pruning."""

from __future__ import annotations

import importlib.util
import json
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
SPEC.loader.exec_module(nsh_cache)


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

    def test_prune_keeps_union_of_root_and_nsh_runner_crates_and_strips_transients(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve() / "repo"
            home = Path(tmp).resolve() / "home"
            cargo_home = home / ".cargo"
            self._make_repo(root)
            _write(root / "apps/morino-client/.nsh/rust/Cargo.toml", "[workspace]\n")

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
                    {
                        "id": "ext-serde",
                        "name": "serde",
                        "version": "1.0.0",
                        "manifest_path": str(cargo_home / "registry/src/idx/serde-1.0.0/Cargo.toml"),
                        "source": "registry+https://github.com/rust-lang/crates.io-index",
                        "targets": [{"name": "serde", "kind": ["lib"]}],
                    },
                    {
                        "id": "ext-libz",
                        "name": "libz-sys",
                        "version": "1.1.0",
                        "manifest_path": str(cargo_home / "registry/src/idx/libz-sys-1.1.0/Cargo.toml"),
                        "source": "registry+https://github.com/rust-lang/crates.io-index",
                        "targets": [
                            {"name": "z", "kind": ["lib"]},
                            {"name": "build-script-build", "kind": ["custom-build"]},
                        ],
                    },
                    {
                        "id": "ext-git",
                        "name": "custom-git",
                        "version": "0.1.0",
                        "manifest_path": str(
                            cargo_home / "git/checkouts/custom-abc/1234567/Cargo.toml"
                        ),
                        "source": "git+https://example.com/custom.git",
                        "targets": [{"name": "custom_git", "kind": ["lib"]}],
                    },
                ],
            }
            nsh_meta = {
                "workspace_members": ["nsh-wrapper"],
                "packages": [
                    {
                        "id": "nsh-wrapper",
                        "name": "nsh-app-morino-client-bb3cac70-android",
                        "version": "0.0.0",
                        "manifest_path": str(root / "apps/morino-client/.nsh/rust/android/Cargo.toml"),
                        "source": None,
                        "targets": [{"name": "nsh-app-morino-client-bb3cac70-android", "kind": ["cdylib"]}],
                    },
                    {
                        "id": "nsh-wrapper-dup",
                        "name": "nsh-app-morino-client-bb3cac70-helper",
                        "version": "0.0.0",
                        "manifest_path": str(root / "apps/morino-client/.nsh/rust/helper/Cargo.toml"),
                        "source": "path+local",
                        "targets": [{"name": "nsh-app-morino-client-bb3cac70-helper", "kind": ["lib"]}],
                    },
                    {
                        "id": "ext-quickjs",
                        "name": "quickjs-jit-sys",
                        "version": "0.2.0",
                        "manifest_path": str(
                            cargo_home / "registry/src/idx/quickjs-jit-sys-0.2.0/Cargo.toml"
                        ),
                        "source": "registry+https://github.com/rust-lang/crates.io-index",
                        "targets": [
                            {"name": "quickjs_jit_sys", "kind": ["lib"]},
                            {"name": "build-script-build", "kind": ["custom-build"]},
                        ],
                    },
                    {
                        "id": "ext-nsh-js",
                        "name": "nsh-js",
                        "version": "0.11.1",
                        "manifest_path": str(cargo_home / "registry/src/idx/nsh-js-0.11.1/Cargo.toml"),
                        "source": "registry+https://github.com/rust-lang/crates.io-index",
                        "targets": [{"name": "nsh_js", "kind": ["lib"]}],
                    },
                    {
                        "id": "ext-nsh-android",
                        "name": "nsh-platform-android",
                        "version": "0.11.1",
                        "manifest_path": str(
                            cargo_home / "registry/src/idx/nsh-platform-android-0.11.1/Cargo.toml"
                        ),
                        "source": "registry+https://github.com/rust-lang/crates.io-index",
                        "targets": [{"name": "nsh_platform_android", "kind": ["lib"]}],
                    },
                    {
                        "id": "ws-kit-reexport",
                        "name": "morino-ui-kit",
                        "version": "0.1.0",
                        "manifest_path": str(root / "ui/kit/Cargo.toml"),
                        "source": "path+local",
                        "targets": [{"name": "morino_ui_kit", "kind": ["lib"]}],
                    },
                ],
            }

            target = root / "target"
            prof = target / "aarch64-linux-android/runner"
            keep_entries = [
                target / "CACHEDIR.TAG",
                prof / "deps/libserde-abcd1234.rlib",
                prof / "deps/libnsh_js-abcd1234.rlib",
                prof / "deps/libnsh_platform_android-abcd1234.rlib",
                prof / "deps/libquickjs_jit_sys-abcd1234.a",
                prof / "deps/libz-abcd1234.rlib",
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
                prof / "libnsh.so",
                prof / "morino-daemon",
                prof / "incremental/cache",
                prof / "deps/libmorino_client-abcd1234.rlib",
                prof / "deps/libmorino_ui_kit-abcd1234.rlib",
                prof / "deps/libnsh_app_morino_client_bb3cac70_android-abcd1234.so",
                prof / "build/morino-client-abcd1234/output",
                prof / ".fingerprint/morino-ui-kit-abcd1234/invoked.timestamp",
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
                _write(path, "data")

            def fake_stdout(cmd, cwd=None):
                if "--manifest-path" in cmd:
                    return json.dumps(nsh_meta)
                return json.dumps(root_meta)

            with patch.object(nsh_cache, "_run_stdout", side_effect=fake_stdout):
                summary = nsh_cache.prune_caches(
                    repo_root=root,
                    cargo_home=cargo_home,
                    home=home,
                    os_name="Darwin",
                    env={},
                )

            self.assertEqual(summary["kept_packages"], 6)
            self.assertEqual(summary["kept_src_packages"], 2)
            for path in keep_entries:
                self.assertTrue(path.exists(), f"expected kept path to exist: {path}")
            for path in drop_entries:
                self.assertFalse(path.exists(), f"expected stale path to be pruned: {path}")


if __name__ == "__main__":
    unittest.main()
