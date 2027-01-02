"""Unit tests for CI dependency warmup stubbing."""

from __future__ import annotations

import importlib.util
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location(
    "warmup_deps", Path(__file__).with_name("warmup_deps.py")
)
assert SPEC is not None and SPEC.loader is not None
warmup = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(warmup)


class WarmupDepsTests(unittest.TestCase):
    def test_collect_stub_targets_selects_workspace_libs_bins_and_build_scripts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            lib_rs = root / "lib.rs"
            main_rs = root / "main.rs"
            build_rs = root / "build.rs"
            test_rs = root / "integration.rs"
            ext_rs = root / "external.rs"
            for path in (lib_rs, main_rs, build_rs, test_rs, ext_rs):
                path.write_text("// real\n", encoding="utf-8")

            metadata = {
                "workspace_members": ["pkg-a"],
                "packages": [
                    {
                        "id": "pkg-a",
                        "name": "pkg-a",
                        "targets": [
                            {"kind": ["lib"], "src_path": str(lib_rs)},
                            {"kind": ["bin"], "src_path": str(main_rs)},
                            {"kind": ["custom-build"], "src_path": str(build_rs)},
                            {"kind": ["test"], "src_path": str(test_rs)},
                        ],
                    },
                    {
                        "id": "pkg-external",
                        "name": "pkg-external",
                        "targets": [{"kind": ["lib"], "src_path": str(ext_rs)}],
                    },
                ],
            }
            stubs = warmup.collect_stub_targets(metadata)
            self.assertEqual(
                stubs,
                {
                    lib_rs.resolve(): "",
                    main_rs.resolve(): "fn main() {}\n",
                    build_rs.resolve(): "fn main() {}\n",
                },
            )

    def test_collect_stub_targets_rejects_workspace_proc_macro(self):
        metadata = {
            "workspace_members": ["macro-pkg"],
            "packages": [
                {
                    "id": "macro-pkg",
                    "name": "macro-pkg",
                    "targets": [{"kind": ["proc-macro"], "src_path": "/tmp/lib.rs"}],
                }
            ],
        }
        with self.assertRaisesRegex(RuntimeError, "proc-macro"):
            warmup.collect_stub_targets(metadata)

    def test_run_with_stubs_restores_original_bytes_and_mtime_on_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            lib_rs = root / "lib.rs"
            main_rs = root / "main.rs"
            lib_rs.write_text("pub fn real() {}\n", encoding="utf-8")
            main_rs.write_text("fn main() { real(); }\n", encoding="utf-8")
            fixed_ns = 1_700_000_000_000_000_000
            os.utime(lib_rs, ns=(fixed_ns, fixed_ns))
            os.utime(main_rs, ns=(fixed_ns, fixed_ns))

            seen = {}

            def fake_run(command, cwd, env, check):
                seen["lib"] = lib_rs.read_text(encoding="utf-8")
                seen["main"] = main_rs.read_text(encoding="utf-8")
                raise RuntimeError("simulated cargo failure")

            with patch.object(warmup.subprocess, "run", side_effect=fake_run):
                with self.assertRaisesRegex(RuntimeError, "simulated cargo failure"):
                    warmup.run_with_stubs(
                        root,
                        {lib_rs: "", main_rs: "fn main() {}\n"},
                        (("cargo", "build"),),
                    )

            self.assertEqual(seen, {"lib": "", "main": "fn main() {}\n"})
            self.assertEqual(lib_rs.read_text(encoding="utf-8"), "pub fn real() {}\n")
            self.assertEqual(main_rs.read_text(encoding="utf-8"), "fn main() { real(); }\n")
            self.assertEqual(lib_rs.stat().st_mtime_ns, fixed_ns)
            self.assertEqual(main_rs.stat().st_mtime_ns, fixed_ns)

    def test_macos_build_uses_real_sources(self):
        scope = "dist-macos-arm64-nsh"
        with patch.object(warmup, "collect_stub_targets") as stub, patch.object(
            warmup.subprocess, "run"
        ) as build:
            warmup.main(["--allow-dirty", "--scope", scope])
        stub.assert_not_called()
        self.assertEqual(build.call_args.args[0], warmup.PROFILES[scope][0])

    def test_macos_profile_covers_daemon_and_supervisor(self):
        commands = warmup.PROFILES["dist-macos-arm64-nsh"]
        self.assertEqual(len(commands), 1)
        self.assertEqual(
            commands[0],
            (
                "cargo",
                "build",
                "--profile",
                "dist",
                "--locked",
                "-p",
                "morino-daemon",
                "-p",
                "morino-supervisor",
                "--bin",
                "morino-daemon",
                "--bin",
                "morino-supervisor",
            ),
        )


if __name__ == "__main__":
    unittest.main()
