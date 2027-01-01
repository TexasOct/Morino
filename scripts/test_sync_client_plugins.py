"""Unit tests for scripts/sync_client_plugins.py."""

from __future__ import annotations

import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import sync_client_plugins as scp  # noqa: E402


HYBRID_TOML = """
schema_version = 1
id = "alpha"
name = "Alpha"
kind = "hybrid"
capabilities = ["daemon-worker"]

[rust]
crate = "morino-ui-alpha"
backend = "rust_plugin"
surface_install = "install_alpha_surface"

[tsx]
alias = "@morino/plugin-alpha"
entry = "tsx/index.tsx"

[[panels]]
kind = "alpha"
slot = "tiling"
mount_mode = "inline"
persisted = true
requires_backend = true
occludes_native = false
primary_candidate = true
singleton = false
listed_in_sidebar = true
close_order_weight = 10
header_divider = "hairline"
drag_policy = "movable"
min_width = 320
min_height = 180
icon = "message"

[[drawers]]
id = "alpha-drawer"
surface_kind = "morino.alpha"
order = 10
icon = "message"
default_width = 320
min_width = 288
max_width = 480
""".lstrip()

RUST_TOML = """
schema_version = 1
id = "beta"
name = "Beta"
kind = "rust"
capabilities = ["rust-only"]

[rust]
crate = "morino-ui-beta"
backend = "rust_plugin"

[[panels]]
kind = "beta"
slot = "tiling"
mount_mode = "inline"
persisted = true
requires_backend = true
occludes_native = false
primary_candidate = false
singleton = true
listed_in_sidebar = false
close_order_weight = 50
header_divider = "hairline"
drag_policy = "movable"
min_width = 320
min_height = 180
icon = "terminal"
""".lstrip()

TSX_TOML = """
schema_version = 1
id = "gamma"
name = "Gamma"
kind = "tsx"
capabilities = []

[tsx]
alias = "@morino/plugin-gamma"
entry = "tsx/index.tsx"

[[panels]]
kind = "gamma"
slot = "tiling"
mount_mode = "inline"
persisted = true
requires_backend = false
occludes_native = false
primary_candidate = false
singleton = false
listed_in_sidebar = false
close_order_weight = 50
header_divider = "hairline"
drag_policy = "movable"
min_width = 320
min_height = 180
icon = "info-circle"
""".lstrip()


def _make_repo(root: Path) -> None:
    app = root / "apps/morino-client"
    app.mkdir(parents=True)
    (app / "Cargo.toml").write_text(
        '[dependencies]\nmorino-ui-alpha = { workspace = true }\nmorino-ui-beta = { workspace = true }\n',
        encoding="utf-8",
    )
    (app / "nsh.json").write_text(
        json.dumps(
            {
                "resolve": {
                    "alias": {
                        "@morino/plugin-alpha": "../../plugins/alpha/tsx/index.tsx",
                        "@morino/plugin-gamma": "../../plugins/gamma/tsx/index.tsx",
                    }
                }
            }
        ),
        encoding="utf-8",
    )
    for name, content in [("alpha", HYBRID_TOML), ("beta", RUST_TOML), ("gamma", TSX_TOML)]:
        pdir = root / "plugins" / name
        pdir.mkdir(parents=True)
        (pdir / "plugin.toml").write_text(content, encoding="utf-8")
        if name in ("alpha", "gamma"):
            entry = pdir / "tsx/index.tsx"
            entry.parent.mkdir(parents=True)
            entry.write_text("export default {};\n", encoding="utf-8")


class SyncClientPluginsTests(unittest.TestCase):
    def test_generate_and_check_roundtrip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_repo(root)
            self.assertEqual(scp.sync(root, check=True), 1)
            self.assertEqual(scp.sync(root, check=False), 0)
            self.assertEqual(scp.sync(root, check=True), 0)

            rust_gen = (root / "apps/morino-client/src/composition/plugins/generated.rs").read_text()
            tsx_gen = (root / "apps/morino-client/views/plugins/catalog.generated.ts").read_text()
            self.assertIn("morino_ui_alpha::rust_plugin", rust_gen)
            self.assertIn("install_alpha_surface", rust_gen)
            self.assertIn("morino_ui_beta::rust_plugin", rust_gen)
            self.assertIn('id: "beta"', tsx_gen)
            self.assertIn("ui: null", tsx_gen)
            self.assertIn('import alphaPlugin from "@morino/plugin-alpha"', tsx_gen)

            # Corrupt generated file -> --check fails
            rust_path = root / "apps/morino-client/src/composition/plugins/generated.rs"
            rust_path.write_text(rust_gen + "// stale\n", encoding="utf-8")
            self.assertEqual(scp.sync(root, check=True), 1)

    def test_rejects_unknown_key_and_wrong_schema(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_repo(root)
            (root / "plugins/alpha/plugin.toml").write_text(
                HYBRID_TOML.replace("schema_version = 1", "schema_version = 2"),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(scp.ManifestError, "schema_version"):
                scp.load_and_validate(root)

            (root / "plugins/alpha/plugin.toml").write_text(
                HYBRID_TOML.replace('name = "Alpha"', 'name = "Alpha"\nextra = 1'),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(scp.ManifestError, "unknown key"):
                scp.load_and_validate(root)

    def test_rejects_kind_constraint_violations(self) -> None:
        cases = [
            ("alpha", HYBRID_TOML.split("[tsx]")[0], "hybrid plugin must define \\[tsx\\]"),
            ("alpha", HYBRID_TOML.replace('[rust]\ncrate = "morino-ui-alpha"\nbackend = "rust_plugin"\nsurface_install = "install_alpha_surface"\n', ""), "hybrid plugin must define \\[rust\\]"),
            ("beta", RUST_TOML + '\n[tsx]\nalias = "@morino/plugin-beta"\nentry = "tsx/index.tsx"\n', "rust plugin must not define \\[tsx\\]"),
            ("gamma", TSX_TOML + '\n[rust]\ncrate = "morino-ui-gamma"\nbackend = "rust_plugin"\n', "tsx plugin must not define \\[rust\\]"),
            ("gamma", TSX_TOML.replace("capabilities = []", 'capabilities = ["nope"]'), "empty array"),
            ("beta", RUST_TOML.replace('capabilities = ["rust-only"]', "capabilities = []"), "at least one capability"),
        ]
        for plugin_dir, body, pattern in cases:
            with self.subTest(plugin_dir=plugin_dir, pattern=pattern):
                with tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp)
                    _make_repo(root)
                    (root / "plugins" / plugin_dir / "plugin.toml").write_text(body, encoding="utf-8")
                    with self.assertRaisesRegex(scp.ManifestError, pattern):
                        scp.load_and_validate(root)

    def test_rejects_duplicates_and_bad_references(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_repo(root)
            (root / "plugins/beta/plugin.toml").write_text(
                RUST_TOML.replace('id = "beta"', 'id = "alpha"'),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(scp.ManifestError, "duplicate plugin id"):
                scp.load_and_validate(root)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_repo(root)
            (root / "plugins/beta/plugin.toml").write_text(
                RUST_TOML.replace('kind = "beta"', 'kind = "alpha"'),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(scp.ManifestError, "duplicate panel kind"):
                scp.load_and_validate(root)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_repo(root)
            (root / "plugins/gamma/plugin.toml").write_text(
                TSX_TOML + '\n[[drawers]]\nid = "alpha-drawer"\norder = 20\nicon = "x"\ndefault_width = 300\nmin_width = 240\nmax_width = 400\n',
                encoding="utf-8",
            )
            with self.assertRaisesRegex(scp.ManifestError, "duplicate drawer id"):
                scp.load_and_validate(root)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_repo(root)
            (root / "plugins/alpha/tsx/index.tsx").unlink()
            with self.assertRaisesRegex(scp.ManifestError, "does not exist"):
                scp.load_and_validate(root)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_repo(root)
            (root / "apps/morino-client/nsh.json").write_text(
                json.dumps({"resolve": {"alias": {"@morino/plugin-alpha": "../../plugins/wrong.tsx", "@morino/plugin-gamma": "../../plugins/gamma/tsx/index.tsx"}}}),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(scp.ManifestError, "points to"):
                scp.load_and_validate(root)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_repo(root)
            (root / "apps/morino-client/Cargo.toml").write_text(
                "[dependencies]\nmorino-ui-alpha = { workspace = true }\n",
                encoding="utf-8",
            )
            with self.assertRaisesRegex(scp.ManifestError, "missing from"):
                scp.load_and_validate(root)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_repo(root)
            (root / "plugins/alpha/plugin.toml").write_text(
                HYBRID_TOML.replace("min_width = 288", "min_width = 400"),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(scp.ManifestError, "width range"):
                scp.load_and_validate(root)

    def test_dev_only_gates_rust_and_omits_tsx_in_release_catalog(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_repo(root)
            (root / "plugins/beta/plugin.toml").write_text(
                RUST_TOML.replace("schema_version = 1", "schema_version = 1\ndev_only = true"),
                encoding="utf-8",
            )
            (root / "plugins/gamma/plugin.toml").write_text(
                TSX_TOML.replace("schema_version = 1", "schema_version = 1\ndev_only = true"),
                encoding="utf-8",
            )
            manifests = scp.load_and_validate(root)
            rust_gen = scp.render_rust(manifests)
            self.assertEqual(rust_gen.count("#[cfg(debug_assertions)]"), 4)
            self.assertIn("#[cfg(debug_assertions)]\nconst BETA_MANIFEST", rust_gen)
            self.assertIn("#[cfg(debug_assertions)]\n    ClientPluginEntry {\n        manifest: &BETA_MANIFEST", rust_gen)
            self.assertIn("#[cfg(debug_assertions)]\nconst GAMMA_MANIFEST", rust_gen)
            self.assertIn("#[cfg(debug_assertions)]\n    ClientPluginEntry {\n        manifest: &GAMMA_MANIFEST", rust_gen)

            dev_tsx = scp.render_tsx(manifests, include_dev_only=True)
            self.assertIn("devOnly: false,", dev_tsx)
            self.assertIn("devOnly: true,", dev_tsx)
            self.assertIn("@morino/plugin-gamma", dev_tsx)

            rel_tsx = scp.release_tsx_catalog(root)
            self.assertIn('id: "alpha"', rel_tsx)
            self.assertNotIn("beta", rel_tsx)
            self.assertNotIn("gamma", rel_tsx)
            self.assertNotIn("@morino/plugin-gamma", rel_tsx)

            (root / "plugins/beta/plugin.toml").write_text(
                RUST_TOML.replace("schema_version = 1", 'schema_version = 1\ndev_only = "yes"'),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(scp.ManifestError, "dev_only: must be a boolean"):
                scp.load_and_validate(root)

    def test_render_rust_matches_rustfmt_slice_layout(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_repo(root)
            rust_gen = scp.render_rust(scp.load_and_validate(root))
            self.assertIn("    panels: &[ClientPanelContract {\n        kind: \"alpha\",", rust_gen)
            self.assertIn("        icon: \"message\",\n    }],\n", rust_gen)
            self.assertIn("    drawers: &[ClientDrawerContract {\n        id: \"alpha-drawer\",", rust_gen)
            self.assertIn("        max_width: 480.0,\n    }],\n", rust_gen)

            second_panel = (
                "\n[[panels]]\n"
                'kind = "alpha-child"\n'
                'slot = "tiling"\n'
                'mount_mode = "inline"\n'
                "persisted = false\n"
                "requires_backend = true\n"
                "occludes_native = false\n"
                "primary_candidate = false\n"
                "singleton = false\n"
                "listed_in_sidebar = false\n"
                "close_order_weight = 20\n"
                'header_divider = "none"\n'
                'drag_policy = "movable"\n'
                "min_width = 320\n"
                "min_height = 180\n"
                'icon = "bot"\n'
            )
            alpha_toml = root / "plugins/alpha/plugin.toml"
            alpha_toml.write_text(alpha_toml.read_text(encoding="utf-8") + second_panel, encoding="utf-8")
            multi_gen = scp.render_rust(scp.load_and_validate(root))
            self.assertIn("    panels: &[\n        ClientPanelContract {\n            kind: \"alpha\",", multi_gen)
            self.assertIn("            icon: \"bot\",\n        },\n    ],\n", multi_gen)


if __name__ == "__main__":
    unittest.main()
