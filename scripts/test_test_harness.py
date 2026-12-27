#!/usr/bin/env python3
"""Unit tests for scripts/test_harness.py (stdlib only, no cargo/daemon calls)."""

from __future__ import annotations

import json
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import test_harness as harness


def all_ids(plan: dict) -> set[str]:
    return {t["id"] for t in plan["targets"]} | {t["id"] for t in plan["skipped"]}


class TomlSubsetParserTest(unittest.TestCase):
    def test_parses_tables_arrays_multiline_and_escapes(self):
        sample = """
        # leading comment
        schema_version = 1

        [meta]
        name = "demo"
        flags = [
            "a",
            'b', # trailing comment
        ]

        [[items]]
        id = "L0/a/b"
        compound = true
        note = "line1\\nline2"
        """
        parsed = harness._parse_toml_subset(sample)
        self.assertEqual(parsed["schema_version"], 1)
        self.assertEqual(parsed["meta"]["name"], "demo")
        self.assertEqual(parsed["meta"]["flags"], ["a", "b"])
        self.assertEqual(parsed["items"][0]["id"], "L0/a/b")
        self.assertTrue(parsed["items"][0]["compound"])
        self.assertEqual(parsed["items"][0]["note"], "line1\nline2")

    def test_rejects_duplicate_key(self):
        with self.assertRaises(ValueError):
            harness._parse_toml_subset('a = 1\na = 2\n')


class GlobAndRoutingTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.config = harness.load_config()

    def test_tsx_only_change_never_triggers_rust_or_service_tests(self):
        plan = harness.compute_plan(
            self.config,
            ["apps/morino-client/views/surface/model.ts"],
            host_platform="macos",
        )
        ids = all_ids(plan)
        self.assertEqual(plan["surfaces"], ["client-tsx"])
        self.assertIn("L0/client-tsx/sync-aliases", ids)
        self.assertIn("L0/client-tsx/tsc", ids)
        self.assertFalse(any(i.startswith(("L3/", "L4/", "full/")) for i in ids))
        self.assertNotIn("L1/client/lib", ids)
        self.assertNotIn("L1/client-tsx/nsh-test-compound", ids)
        self.assertEqual(plan["unclassified"], [])

    def test_tsx_contract_bridge_adds_architecture_guard(self):
        plan = harness.compute_plan(
            self.config,
            ["plugins/plugin-sdk/tsx/actions.ts"],
            host_platform="macos",
        )
        ids = all_ids(plan)
        self.assertIn("L0/workspace/architecture", ids)
        self.assertIn("L0/client-tsx/tsc", ids)
        self.assertFalse(any(i.startswith("L3/") for i in ids))

    def test_single_ui_crate_only_runs_that_crate(self):
        plan = harness.compute_plan(
            self.config,
            ["ui/kit/src/button.rs"],
            host_platform="linux",
        )
        ids = all_ids(plan)
        self.assertEqual(ids, {"L1/ui-kit/lib"})
        self.assertEqual(plan["surfaces"], ["ui-rust"])

    def test_single_daemon_internal_module_runs_only_bin(self):
        plan = harness.compute_plan(
            self.config,
            ["apps/morino-daemon/src/metadata.rs"],
            host_platform="linux",
        )
        ids = all_ids(plan)
        self.assertEqual(ids, {"L1/daemon/bin"})
        self.assertFalse(any(i.startswith("L3/") for i in ids))
        self.assertTrue(plan["escalations"])

    def test_single_service_suite_selects_only_that_suite(self):
        plan = harness.compute_plan(
            self.config,
            ["tests/cases/surface_sync.rs"],
            host_platform="macos",
        )
        ids = all_ids(plan)
        self.assertEqual(ids, {"L0/workspace/harness-lint", "L3/service/surface_sync"})
        service_entry = next(
            e for e in plan["targets"] + plan["skipped"] if e["id"] == "L3/service/surface_sync"
        )
        self.assertIn("--test", service_entry["command"])
        self.assertIn("surface_sync", service_entry["command"])
        self.assertIn("scripts/test_client_daemon.py", service_entry["command"])

    def test_docs_only_change_under_crate_does_not_compile_crate(self):
        plan = harness.compute_plan(
            self.config,
            ["crates/domain/README.md"],
            host_platform="linux",
        )
        ids = all_ids(plan)
        self.assertEqual(plan["surfaces"], ["docs-agent"])
        self.assertEqual(ids, {"L0/workspace/agent-text-audit", "L0/workspace/harness-lint"})

    def test_multi_surface_change_deduplicates_and_orders_by_layer(self):
        plan = harness.compute_plan(
            self.config,
            [
                "tests/cases/pty.rs",
                "crates/domain/src/lib.rs",
                "docs/engineering.md",
            ],
            host_platform="macos",
        )
        entries = plan["targets"] + plan["skipped"]
        ordered_ids = [e["id"] for e in entries]
        self.assertEqual(len(ordered_ids), len(set(ordered_ids)))
        layers = [harness.LAYER_ORDER[e["layer"]] for e in entries]
        self.assertEqual(layers, sorted(layers))

    def test_unclassified_path_fails_closed(self):
        plan = harness.compute_plan(self.config, ["completely-unknown/foo.bar"])
        self.assertEqual(plan["unclassified"], ["completely-unknown/foo.bar"])
        rc = harness.main(["plan", "--paths", "completely-unknown/foo.bar", "--json"])
        self.assertEqual(rc, 2)

    def test_macos_only_target_skipped_on_linux(self):
        plan = harness.compute_plan(
            self.config,
            ["apps/morino-client/tests/gpui_native_edit/main.rs"],
            host_platform="linux",
        )
        self.assertEqual([t["id"] for t in plan["targets"]], ["L0/workspace/architecture"])
        self.assertEqual([s["id"] for s in plan["skipped"]], ["L4/client/gpui_native_edit"])
        self.assertIn("macos", plan["skipped"][0]["skip_reason"])

    def test_native_bridge_reports_manual_l4_without_auto_running(self):
        plan = harness.compute_plan(
            self.config,
            ["apps/morino-client/src/platform/appkit.rs"],
            host_platform="macos",
        )
        ids = all_ids(plan)
        self.assertIn("L0/workspace/architecture", ids)
        self.assertIn("L1/client/lib", ids)
        self.assertFalse(any(i.startswith("L4/") for i in ids))
        self.assertEqual([m["id"] for m in plan["manual_required"]], ["L4/design/manual-visual"])

    def test_experiments_excluded_from_workspace_tests(self):
        plan = harness.compute_plan(self.config, ["experiments/supervisor-v2-lab/foo.rs"])
        self.assertEqual(plan["surfaces"], ["experiments"])
        self.assertEqual(plan["targets"], [])
        self.assertEqual(plan["skipped"], [])
        self.assertEqual(plan["unclassified"], [])

    def test_full_profile_is_explicit_only(self):
        plan = harness.compute_profile_plan(self.config, "service", host_platform="macos")
        self.assertEqual(plan["profile"], "service")
        ids = all_ids(plan)
        self.assertEqual(ids, {"full/service/all-suites"})


class LintGuardTest(unittest.TestCase):
    def test_rejects_compound_runner_in_default_targets(self):
        bad = json.loads(json.dumps(harness.load_config()))
        bad["surfaces"]["client-tsx"]["default_targets"].append("L1/client-tsx/nsh-test-compound")
        errors = harness.lint_config(bad, check_cargo=False)
        self.assertTrue(any("compound" in e for e in errors), errors)

    def test_rejects_free_command_string(self):
        bad = json.loads(json.dumps(harness.load_config()))
        bad["targets"][0]["command"] = "rm -rf /"
        errors = harness.lint_config(bad, check_cargo=False)
        self.assertTrue(any("free shell" in e for e in errors), errors)

    def test_rejects_never_violation(self):
        bad = json.loads(json.dumps(harness.load_config()))
        bad["surfaces"]["docs-agent"]["default_targets"].append("L3/service/pty")
        errors = harness.lint_config(bad, check_cargo=False)
        self.assertTrue(any("never" in e for e in errors), errors)


if __name__ == "__main__":
    unittest.main()
