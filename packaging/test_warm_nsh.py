import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import warm_nsh


class WarmNshTests(unittest.TestCase):
    def test_benchmark_uses_release_inputs_and_restores_config(self):
        for platform in ("android", "ios", "macos"):
            with self.subTest(platform=platform), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                config = root / "apps/morino-client/nsh.json"
                config.parent.mkdir(parents=True)
                config.write_bytes(b"{}\n")
                summary = root / "summary"
                env = {"MORINO_OTA_PUBLIC_KEYS": "test-key", "GITHUB_STEP_SUMMARY": str(summary)}
                env["MORINO_OTA_NIGHTLY_IDENTITY"] = "0.1.0-nightly.202612281200"
                builds = []
                versions = set()

                def build(cmd, cwd, env, check):
                    self.assertEqual(cwd, root)
                    self.assertTrue(check)
                    self.assertNotIn("CARGO_LOG", env)
                    self.assertEqual(cmd[cmd.index("--target") + 1], platform)
                    expected_id = "app.morino.desktop" if platform == "macos" else "app.morino.mobile"
                    self.assertEqual(cmd[cmd.index("--id") + 1], expected_id)
                    self.assertNotIn("MORINO_OTA_NIGHTLY_IDENTITY", env)
                    self.assertEqual(env.get("NSH_RUSTC_CACHE"), None if platform == "android" else "0")
                    versions.add(cmd[cmd.index("--app-version") + 1])
                    self.assertIn("-v", cmd)
                    self.assertTrue({"--sign", "--keystore", "--profile"}.isdisjoint(cmd))
                    if platform == "macos":
                        self.assertEqual(config.read_bytes(), b"{}\n")
                    else:
                        self.assertEqual(env["MORINO_BUNDLE_ID"], "app.morino.mobile")
                        self.assertEqual(json.loads(config.read_text())["updater"]["publicKey"], "test-key")
                        self.assertIn("--abi" if platform == "android" else "--icon", cmd)
                    builds.append(Path(cmd[cmd.index("--out") + 1]))

                with patch.dict(os.environ, env, clear=True), patch.object(warm_nsh.subprocess, "run", build):
                    warm_nsh.warm(platform, True, root)
                self.assertEqual(len(set(builds)), 2)
                self.assertEqual(len(versions), 1 if platform == "macos" else 2)
                self.assertFalse(any(path.exists() for path in builds))
                self.assertEqual(config.read_bytes(), b"{}\n")
                self.assertEqual(len(summary.read_text().splitlines()), 2)

    def test_failed_build_restores_config(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            config = root / "apps/morino-client/nsh.json"
            config.parent.mkdir(parents=True)
            config.write_bytes(b"{}")
            with patch.dict(os.environ, {"MORINO_OTA_PUBLIC_KEYS": "test-key"}, clear=True), \
                    patch.object(warm_nsh.subprocess, "run", side_effect=RuntimeError("failed")):
                with self.assertRaisesRegex(RuntimeError, "failed"):
                    warm_nsh.warm("ios", root=root)
            self.assertEqual(config.read_bytes(), b"{}")
