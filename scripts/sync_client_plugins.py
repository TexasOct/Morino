#!/usr/bin/env python3
"""Validate client plugin manifests and generate Rust/TSX plugin catalogs.

Each built-in client plugin owns exactly one `plugins/<dir>/plugin.toml`.
This script validates those manifests against `apps/morino-client/nsh.json`
and `apps/morino-client/Cargo.toml`, then generates:

- `apps/morino-client/src/composition/plugins/generated.rs`
- `apps/morino-client/views/plugins/catalog.generated.ts`

Usage:
    python3 scripts/sync_client_plugins.py          # rewrite generated files
    python3 scripts/sync_client_plugins.py --check  # validate without writing
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import sys
import tomllib
from typing import Any

ROOT = Path(__file__).resolve().parent.parent

SCHEMA_VERSION = 1
VALID_KINDS = ("hybrid", "rust", "tsx")
KIND_ORDER = {"hybrid": 0, "rust": 1, "tsx": 2}
VALID_SLOTS = ("tiling", "rightDrawer", "mainPage")
VALID_MOUNT_MODES = ("inline", "retained")
VALID_HEADER_DIVIDERS = ("hairline", "none")
VALID_DRAG_POLICIES = ("movable", "fixed")

TOP_KEYS = frozenset(
    {
        "schema_version",
        "id",
        "name",
        "kind",
        "dev_only",
        "capabilities",
        "rust",
        "tsx",
        "panels",
        "drawers",
    }
)
RUST_KEYS = frozenset({"crate", "backend", "surface_install"})
TSX_KEYS = frozenset({"alias", "entry"})
PANEL_KEYS = frozenset(
    {
        "kind",
        "surface_kind",
        "slot",
        "mount_mode",
        "persisted",
        "requires_backend",
        "occludes_native",
        "primary_candidate",
        "singleton",
        "listed_in_sidebar",
        "close_order_weight",
        "header_divider",
        "drag_policy",
        "min_width",
        "min_height",
        "icon",
    }
)
DRAWER_KEYS = frozenset(
    {
        "id",
        "surface_kind",
        "order",
        "icon",
        "default_width",
        "min_width",
        "max_width",
    }
)

IDENT_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
CRATE_RE = re.compile(r"^[A-Za-z][A-Za-z0-9_-]*$")


class ManifestError(ValueError):
    """Raised when a plugin manifest or cross-file contract is invalid."""


@dataclass(frozen=True)
class RustSpec:
    crate: str
    backend: str
    surface_install: str | None


@dataclass(frozen=True)
class TsxSpec:
    alias: str
    entry: str


@dataclass(frozen=True)
class PanelSpec:
    kind: str
    surface_kind: str
    slot: str
    mount_mode: str
    persisted: bool
    requires_backend: bool
    occludes_native: bool
    primary_candidate: bool
    singleton: bool
    listed_in_sidebar: bool
    close_order_weight: int
    header_divider: str
    drag_policy: str
    min_width: float
    min_height: float
    icon: str


@dataclass(frozen=True)
class DrawerSpec:
    id: str
    surface_kind: str
    order: int
    icon: str
    default_width: float
    min_width: float
    max_width: float


@dataclass(frozen=True)
class PluginManifest:
    dir_name: str
    path: Path
    id: str
    name: str
    kind: str
    capabilities: tuple[str, ...]
    rust: RustSpec | None
    tsx: TsxSpec | None
    panels: tuple[PanelSpec, ...]
    drawers: tuple[DrawerSpec, ...]
    dev_only: bool = False


def _check_keys(
    table: dict[str, Any], allowed: frozenset[str], ctx: str
) -> None:
    unknown = sorted(set(table.keys()) - allowed)
    if unknown:
        raise ManifestError(f"{ctx}: unknown key(s): {', '.join(unknown)}")


def _req_str(table: dict[str, Any], key: str, ctx: str) -> str:
    if key not in table:
        raise ManifestError(f"{ctx}: missing required key '{key}'")
    value = table[key]
    if not isinstance(value, str) or not value.strip():
        raise ManifestError(f"{ctx}.{key}: must be a non-empty string")
    return value


def _opt_str(table: dict[str, Any], key: str, ctx: str) -> str | None:
    if key not in table:
        return None
    value = table[key]
    if not isinstance(value, str) or not value.strip():
        raise ManifestError(f"{ctx}.{key}: must be a non-empty string")
    return value


def _req_bool(table: dict[str, Any], key: str, ctx: str) -> bool:
    if key not in table:
        raise ManifestError(f"{ctx}: missing required key '{key}'")
    value = table[key]
    if not isinstance(value, bool):
        raise ManifestError(f"{ctx}.{key}: must be a boolean")
    return value


def _opt_bool(table: dict[str, Any], key: str, ctx: str, *, default: bool = False) -> bool:
    if key not in table:
        return default
    value = table[key]
    if not isinstance(value, bool):
        raise ManifestError(f"{ctx}.{key}: must be a boolean")
    return value


def _req_int(table: dict[str, Any], key: str, ctx: str) -> int:
    if key not in table:
        raise ManifestError(f"{ctx}: missing required key '{key}'")
    value = table[key]
    if isinstance(value, bool) or not isinstance(value, int):
        raise ManifestError(f"{ctx}.{key}: must be an integer")
    return value


def _req_num(table: dict[str, Any], key: str, ctx: str) -> float:
    if key not in table:
        raise ManifestError(f"{ctx}: missing required key '{key}'")
    value = table[key]
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ManifestError(f"{ctx}.{key}: must be a number")
    return float(value)


def _req_enum(
    table: dict[str, Any], key: str, allowed: tuple[str, ...], ctx: str
) -> str:
    value = _req_str(table, key, ctx)
    if value not in allowed:
        raise ManifestError(
            f"{ctx}.{key}: invalid value '{value}' (expected one of {', '.join(allowed)})"
        )
    return value


def _parse_panel(raw: Any, ctx: str) -> PanelSpec:
    if not isinstance(raw, dict):
        raise ManifestError(f"{ctx}: must be a table")
    _check_keys(raw, PANEL_KEYS, ctx)
    kind = _req_str(raw, "kind", ctx)
    surface_kind = _opt_str(raw, "surface_kind", ctx) or kind
    min_width = _req_num(raw, "min_width", ctx)
    min_height = _req_num(raw, "min_height", ctx)
    if min_width <= 0 or min_height <= 0:
        raise ManifestError(f"{ctx}: min_width and min_height must be > 0")
    return PanelSpec(
        kind=kind,
        surface_kind=surface_kind,
        slot=_req_enum(raw, "slot", VALID_SLOTS, ctx),
        mount_mode=_req_enum(raw, "mount_mode", VALID_MOUNT_MODES, ctx),
        persisted=_req_bool(raw, "persisted", ctx),
        requires_backend=_req_bool(raw, "requires_backend", ctx),
        occludes_native=_req_bool(raw, "occludes_native", ctx),
        primary_candidate=_req_bool(raw, "primary_candidate", ctx),
        singleton=_req_bool(raw, "singleton", ctx),
        listed_in_sidebar=_req_bool(raw, "listed_in_sidebar", ctx),
        close_order_weight=_req_int(raw, "close_order_weight", ctx),
        header_divider=_req_enum(raw, "header_divider", VALID_HEADER_DIVIDERS, ctx),
        drag_policy=_req_enum(raw, "drag_policy", VALID_DRAG_POLICIES, ctx),
        min_width=min_width,
        min_height=min_height,
        icon=_req_str(raw, "icon", ctx),
    )


def _parse_drawer(raw: Any, ctx: str) -> DrawerSpec:
    if not isinstance(raw, dict):
        raise ManifestError(f"{ctx}: must be a table")
    _check_keys(raw, DRAWER_KEYS, ctx)
    drawer_id = _req_str(raw, "id", ctx)
    surface_kind = _opt_str(raw, "surface_kind", ctx) or drawer_id
    default_width = _req_num(raw, "default_width", ctx)
    min_width = _req_num(raw, "min_width", ctx)
    max_width = _req_num(raw, "max_width", ctx)
    if min_width <= 0:
        raise ManifestError(f"{ctx}: min_width must be > 0")
    if not (min_width <= default_width <= max_width):
        raise ManifestError(
            f"{ctx}: width range must satisfy min_width <= default_width <= max_width "
            f"(got {min_width}, {default_width}, {max_width})"
        )
    return DrawerSpec(
        id=drawer_id,
        surface_kind=surface_kind,
        order=_req_int(raw, "order", ctx),
        icon=_req_str(raw, "icon", ctx),
        default_width=default_width,
        min_width=min_width,
        max_width=max_width,
    )


def _parse_manifest(path: Path) -> PluginManifest:
    ctx = str(path)
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except tomllib.TOMLDecodeError as exc:
        raise ManifestError(f"{ctx}: invalid TOML: {exc}") from exc

    _check_keys(data, TOP_KEYS, ctx)
    version = _req_int(data, "schema_version", ctx)
    if version != SCHEMA_VERSION:
        raise ManifestError(
            f"{ctx}.schema_version: expected {SCHEMA_VERSION}, got {version}"
        )

    plugin_id = _req_str(data, "id", ctx)
    name = _req_str(data, "name", ctx)
    kind = _req_enum(data, "kind", VALID_KINDS, ctx)
    dev_only = _opt_bool(data, "dev_only", ctx, default=False)

    if "capabilities" not in data:
        raise ManifestError(f"{ctx}: missing required key 'capabilities'")
    raw_caps = data["capabilities"]
    if not isinstance(raw_caps, list):
        raise ManifestError(f"{ctx}.capabilities: must be an array of strings")
    seen_caps: set[str] = set()
    caps: list[str] = []
    for index, item in enumerate(raw_caps):
        if not isinstance(item, str) or not item.strip():
            raise ManifestError(
                f"{ctx}.capabilities[{index}]: must be a non-empty string"
            )
        if item in seen_caps:
            raise ManifestError(
                f"{ctx}.capabilities[{index}]: duplicate capability '{item}'"
            )
        seen_caps.add(item)
        caps.append(item)

    if kind == "tsx" and caps:
        raise ManifestError(
            f"{ctx}.capabilities: pure TSX plugin must declare an empty array"
        )
    if kind in ("hybrid", "rust") and not caps:
        raise ManifestError(
            f"{ctx}.capabilities: {kind} plugin must declare at least one capability"
        )

    rust_spec: RustSpec | None = None
    if "rust" in data:
        if kind == "tsx":
            raise ManifestError(f"{ctx}: tsx plugin must not define [rust]")
        raw_rust = data["rust"]
        if not isinstance(raw_rust, dict):
            raise ManifestError(f"{ctx}.rust: must be a table")
        _check_keys(raw_rust, RUST_KEYS, f"{ctx}.rust")
        crate = _req_str(raw_rust, "crate", f"{ctx}.rust")
        if not CRATE_RE.match(crate):
            raise ManifestError(f"{ctx}.rust.crate: invalid crate name '{crate}'")
        backend = _req_str(raw_rust, "backend", f"{ctx}.rust")
        if not IDENT_RE.match(backend):
            raise ManifestError(
                f"{ctx}.rust.backend: invalid Rust identifier '{backend}'"
            )
        surface_install = _opt_str(raw_rust, "surface_install", f"{ctx}.rust")
        if surface_install is not None and not IDENT_RE.match(surface_install):
            raise ManifestError(
                f"{ctx}.rust.surface_install: invalid Rust identifier '{surface_install}'"
            )
        rust_spec = RustSpec(
            crate=crate,
            backend=backend,
            surface_install=surface_install,
        )
    elif kind in ("hybrid", "rust"):
        raise ManifestError(f"{ctx}: {kind} plugin must define [rust]")

    tsx_spec: TsxSpec | None = None
    if "tsx" in data:
        if kind == "rust":
            raise ManifestError(f"{ctx}: rust plugin must not define [tsx]")
        raw_tsx = data["tsx"]
        if not isinstance(raw_tsx, dict):
            raise ManifestError(f"{ctx}.tsx: must be a table")
        _check_keys(raw_tsx, TSX_KEYS, f"{ctx}.tsx")
        alias = _req_str(raw_tsx, "alias", f"{ctx}.tsx")
        entry = _req_str(raw_tsx, "entry", f"{ctx}.tsx")
        if os.path.isabs(entry) or ".." in Path(entry).parts:
            raise ManifestError(
                f"{ctx}.tsx.entry: must be a relative path inside the plugin directory"
            )
        tsx_spec = TsxSpec(alias=alias, entry=entry)
    elif kind in ("hybrid", "tsx"):
        raise ManifestError(f"{ctx}: {kind} plugin must define [tsx]")

    raw_panels = data.get("panels", [])
    if not isinstance(raw_panels, list):
        raise ManifestError(f"{ctx}.panels: must be an array of tables")
    panels = tuple(
        _parse_panel(item, f"{ctx}.panels[{idx}]")
        for idx, item in enumerate(raw_panels)
    )

    raw_drawers = data.get("drawers", [])
    if not isinstance(raw_drawers, list):
        raise ManifestError(f"{ctx}.drawers: must be an array of tables")
    drawers = tuple(
        _parse_drawer(item, f"{ctx}.drawers[{idx}]")
        for idx, item in enumerate(raw_drawers)
    )

    return PluginManifest(
        dir_name=path.parent.name,
        path=path,
        id=plugin_id,
        name=name,
        kind=kind,
        capabilities=tuple(caps),
        rust=rust_spec,
        tsx=tsx_spec,
        panels=panels,
        drawers=drawers,
        dev_only=dev_only,
    )


def load_and_validate(root: Path) -> list[PluginManifest]:
    plugins_dir = root / "plugins"
    manifest_paths = sorted(plugins_dir.glob("*/plugin.toml"))
    if not manifest_paths:
        raise ManifestError(f"no plugin.toml files found under {plugins_dir}")

    app_dir = root / "apps/morino-client"
    nsh_path = app_dir / "nsh.json"
    cargo_path = app_dir / "Cargo.toml"

    nsh_data = json.loads(nsh_path.read_text(encoding="utf-8"))
    aliases = nsh_data.get("resolve", {}).get("alias", {})
    if not isinstance(aliases, dict):
        raise ManifestError(f"{nsh_path}: resolve.alias must be an object")

    cargo_data = tomllib.loads(cargo_path.read_text(encoding="utf-8"))
    cargo_deps = cargo_data.get("dependencies", {})
    if not isinstance(cargo_deps, dict):
        raise ManifestError(f"{cargo_path}: [dependencies] must be a table")

    manifests = [_parse_manifest(path) for path in manifest_paths]
    manifests.sort(key=lambda m: (KIND_ORDER[m.kind], m.id))

    seen_ids: dict[str, Path] = {}
    seen_panel_kinds: dict[str, Path] = {}
    seen_surface_panel_kinds: dict[str, Path] = {}
    seen_drawer_ids: dict[str, Path] = {}
    seen_surface_drawer_ids: dict[str, Path] = {}

    for m in manifests:
        if m.id in seen_ids:
            raise ManifestError(
                f"duplicate plugin id '{m.id}' in {seen_ids[m.id]} and {m.path}"
            )
        seen_ids[m.id] = m.path

        if m.rust is not None:
            if m.rust.crate not in cargo_deps:
                raise ManifestError(
                    f"{m.path}: Rust crate '{m.rust.crate}' is missing from {cargo_path} [dependencies]"
                )

        if m.tsx is not None:
            entry_file = (m.path.parent / m.tsx.entry).resolve()
            if not entry_file.is_file():
                raise ManifestError(
                    f"{m.path}: TSX entry '{m.tsx.entry}' does not exist ({entry_file})"
                )
            if m.tsx.alias not in aliases:
                raise ManifestError(
                    f"{m.path}: TSX alias '{m.tsx.alias}' is missing from {nsh_path} resolve.alias"
                )
            alias_target = aliases[m.tsx.alias]
            if not isinstance(alias_target, str):
                raise ManifestError(
                    f"{nsh_path}: resolve.alias['{m.tsx.alias}'] must be a string"
                )
            resolved_alias = (app_dir / alias_target).resolve()
            if resolved_alias != entry_file:
                raise ManifestError(
                    f"{m.path}: TSX alias '{m.tsx.alias}' points to {resolved_alias}, "
                    f"expected {entry_file}"
                )

        for panel in m.panels:
            if panel.kind in seen_panel_kinds:
                raise ManifestError(
                    f"duplicate panel kind '{panel.kind}' in "
                    f"{seen_panel_kinds[panel.kind]} and {m.path}"
                )
            seen_panel_kinds[panel.kind] = m.path
            if panel.surface_kind in seen_surface_panel_kinds:
                raise ManifestError(
                    f"duplicate surface panel kind '{panel.surface_kind}' in "
                    f"{seen_surface_panel_kinds[panel.surface_kind]} and {m.path}"
                )
            seen_surface_panel_kinds[panel.surface_kind] = m.path

        for drawer in m.drawers:
            if drawer.id in seen_drawer_ids:
                raise ManifestError(
                    f"duplicate drawer id '{drawer.id}' in "
                    f"{seen_drawer_ids[drawer.id]} and {m.path}"
                )
            seen_drawer_ids[drawer.id] = m.path
            if drawer.surface_kind in seen_surface_drawer_ids:
                raise ManifestError(
                    f"duplicate surface drawer kind '{drawer.surface_kind}' in "
                    f"{seen_surface_drawer_ids[drawer.surface_kind]} and {m.path}"
                )
            seen_surface_drawer_ids[drawer.surface_kind] = m.path

    return manifests


def _rust_str(value: str) -> str:
    return json.dumps(value, ensure_ascii=False)


def _rust_bool(value: bool) -> str:
    return "true" if value else "false"


def _rust_f32(value: float) -> str:
    if value.is_integer():
        return f"{int(value)}.0"
    return repr(value)


def _rust_kind(kind: str) -> str:
    return {
        "hybrid": "ClientPluginKind::Hybrid",
        "rust": "ClientPluginKind::Rust",
        "tsx": "ClientPluginKind::Tsx",
    }[kind]


def _rust_slot(slot: str) -> str:
    return {
        "tiling": "SurfaceSlot::Tiling",
        "rightDrawer": "SurfaceSlot::RightDrawer",
        "mainPage": "SurfaceSlot::MainPage",
    }[slot]


def _rust_mount_mode(mode: str) -> str:
    return {
        "inline": "MountMode::Inline",
        "retained": "MountMode::RetainedLayer",
    }[mode]


def _const_ident(plugin_id: str) -> str:
    return re.sub(r"[^A-Za-z0-9]+", "_", plugin_id).upper() + "_MANIFEST"


def _ts_ident(plugin_id: str) -> str:
    parts = [p for p in re.split(r"[^A-Za-z0-9]+", plugin_id) if p]
    if not parts:
        return "pluginEntry"
    return parts[0].lower() + "".join(p[:1].upper() + p[1:] for p in parts[1:]) + "Plugin"


def render_rust(manifests: list[PluginManifest]) -> str:
    lines: list[str] = [
        "// @generated by scripts/sync_client_plugins.py — do not edit by hand.",
        "",
        "use morino_ui_surface::plugin::{MountMode, SurfaceSlot};",
        "",
        "use super::{",
        "    ClientDrawerContract, ClientPanelContract, ClientPluginEntry, ClientPluginKind,",
        "    ClientPluginManifest,",
        "};",
        "",
    ]

    def _append_struct_slice(
        field_name: str,
        type_name: str,
        items: list[list[str]],
    ) -> None:
        if not items:
            lines.append(f"    {field_name}: &[],")
        elif len(items) == 1:
            lines.append(f"    {field_name}: &[{type_name} {{")
            for field_line in items[0]:
                lines.append(f"        {field_line}")
            lines.append("    }],")
        else:
            lines.append(f"    {field_name}: &[")
            for fields in items:
                lines.append(f"        {type_name} {{")
                for field_line in fields:
                    lines.append(f"            {field_line}")
                lines.append("        },")
            lines.append("    ],")

    for m in manifests:
        const_name = _const_ident(m.id)
        caps = ", ".join(_rust_str(c) for c in m.capabilities)
        if m.dev_only:
            lines.append("#[cfg(debug_assertions)]")
        lines.append(f"const {const_name}: ClientPluginManifest = ClientPluginManifest {{")
        lines.append(f"    id: {_rust_str(m.id)},")
        lines.append(f"    name: {_rust_str(m.name)},")
        lines.append(f"    kind: {_rust_kind(m.kind)},")
        lines.append(f"    capabilities: &[{caps}],")
        _append_struct_slice(
            "panels",
            "ClientPanelContract",
            [
                [
                    f"kind: {_rust_str(p.kind)},",
                    f"surface_kind: {_rust_str(p.surface_kind)},",
                    f"slot: {_rust_slot(p.slot)},",
                    f"mount_mode: {_rust_mount_mode(p.mount_mode)},",
                    f"persisted: {_rust_bool(p.persisted)},",
                    f"requires_backend: {_rust_bool(p.requires_backend)},",
                    f"occludes_native: {_rust_bool(p.occludes_native)},",
                    f"primary_candidate: {_rust_bool(p.primary_candidate)},",
                    f"singleton: {_rust_bool(p.singleton)},",
                    f"listed_in_sidebar: {_rust_bool(p.listed_in_sidebar)},",
                    f"close_order_weight: {p.close_order_weight},",
                    f"header_divider: {_rust_str(p.header_divider)},",
                    f"drag_policy: {_rust_str(p.drag_policy)},",
                    f"min_width: {_rust_f32(p.min_width)},",
                    f"min_height: {_rust_f32(p.min_height)},",
                    f"icon: {_rust_str(p.icon)},",
                ]
                for p in m.panels
            ],
        )
        _append_struct_slice(
            "drawers",
            "ClientDrawerContract",
            [
                [
                    f"id: {_rust_str(d.id)},",
                    f"surface_kind: {_rust_str(d.surface_kind)},",
                    f"order: {d.order},",
                    f"icon: {_rust_str(d.icon)},",
                    f"default_width: {_rust_f32(d.default_width)},",
                    f"min_width: {_rust_f32(d.min_width)},",
                    f"max_width: {_rust_f32(d.max_width)},",
                ]
                for d in m.drawers
            ],
        )
        lines.append("};")
        lines.append("")

    lines.append("pub(super) const CLIENT_PLUGINS: &[ClientPluginEntry] = &[")
    for m in manifests:
        const_name = _const_ident(m.id)
        if m.rust is not None:
            crate_ident = m.rust.crate.replace("-", "_")
            backend_expr = f"Some({crate_ident}::{m.rust.backend})"
            surface_expr = (
                f"Some(super::{m.rust.surface_install})"
                if m.rust.surface_install is not None
                else "None"
            )
        else:
            backend_expr = "None"
            surface_expr = "None"
        if m.dev_only:
            lines.append("    #[cfg(debug_assertions)]")
        lines.append("    ClientPluginEntry {")
        lines.append(f"        manifest: &{const_name},")
        lines.append(f"        backend: {backend_expr},")
        lines.append(f"        surface_install: {surface_expr},")
        lines.append("    },")
    lines.append("];")
    lines.append("")
    return "\n".join(lines)


def _ts_num(value: float) -> str:
    if value.is_integer():
        return str(int(value))
    return repr(value)


def render_tsx(manifests: list[PluginManifest], *, include_dev_only: bool = True) -> str:
    selected = manifests if include_dev_only else [m for m in manifests if not m.dev_only]
    lines: list[str] = [
        "// @generated by scripts/sync_client_plugins.py — do not edit by hand.",
        "",
        'import type { ClientPluginManifestEntry } from "@/plugins/registry";',
    ]

    imports = [m for m in selected if m.tsx is not None]
    for m in imports:
        assert m.tsx is not None
        lines.append(f"import {_ts_ident(m.id)} from {json.dumps(m.tsx.alias)};")

    lines.append("")
    lines.append("export const BUILTIN_CLIENT_PLUGINS: readonly ClientPluginManifestEntry[] = [")
    for m in selected:
        ui_expr = _ts_ident(m.id) if m.tsx is not None else "null"
        caps_expr = ", ".join(json.dumps(c) for c in m.capabilities)
        lines.append("  {")
        lines.append(f"    id: {json.dumps(m.id)},")
        lines.append(f"    name: {json.dumps(m.name)},")
        lines.append(f"    kind: {json.dumps(m.kind)},")
        lines.append(f"    devOnly: {_rust_bool(m.dev_only)},")
        lines.append(f"    capabilities: [{caps_expr}],")
        if m.panels:
            lines.append("    panels: [")
            for p in m.panels:
                lines.append("      {")
                lines.append(f"        kind: {json.dumps(p.kind)},")
                lines.append(f"        surfaceKind: {json.dumps(p.surface_kind)},")
                lines.append(f"        slot: {json.dumps(p.slot)},")
                lines.append(f"        mountMode: {json.dumps(p.mount_mode)},")
                lines.append(f"        persisted: {_rust_bool(p.persisted)},")
                lines.append(f"        requiresBackend: {_rust_bool(p.requires_backend)},")
                lines.append(f"        occludesNative: {_rust_bool(p.occludes_native)},")
                lines.append(f"        primaryCandidate: {_rust_bool(p.primary_candidate)},")
                lines.append(f"        singleton: {_rust_bool(p.singleton)},")
                lines.append(f"        listedInSidebar: {_rust_bool(p.listed_in_sidebar)},")
                lines.append(f"        closeOrderWeight: {p.close_order_weight},")
                lines.append(f"        headerDivider: {json.dumps(p.header_divider)},")
                lines.append(f"        dragPolicy: {json.dumps(p.drag_policy)},")
                lines.append(f"        minWidth: {_ts_num(p.min_width)},")
                lines.append(f"        minHeight: {_ts_num(p.min_height)},")
                lines.append(f"        icon: {json.dumps(p.icon)},")
                lines.append("      },")
            lines.append("    ],")
        else:
            lines.append("    panels: [],")
        if m.drawers:
            lines.append("    drawers: [")
            for d in m.drawers:
                lines.append("      {")
                lines.append(f"        id: {json.dumps(d.id)},")
                lines.append(f"        surfaceKind: {json.dumps(d.surface_kind)},")
                lines.append(f"        order: {d.order},")
                lines.append(f"        icon: {json.dumps(d.icon)},")
                lines.append(f"        defaultWidth: {_ts_num(d.default_width)},")
                lines.append(f"        minWidth: {_ts_num(d.min_width)},")
                lines.append(f"        maxWidth: {_ts_num(d.max_width)},")
                lines.append("      },")
            lines.append("    ],")
        else:
            lines.append("    drawers: [],")
        lines.append(f"    ui: {ui_expr},")
        lines.append("  },")
    lines.append("];")
    lines.append("")
    return "\n".join(lines)


def release_tsx_catalog(root: Path) -> str:
    """Render the TSX plugin catalog with `dev_only` plugins excluded."""
    manifests = load_and_validate(root)
    return render_tsx(manifests, include_dev_only=False)


def sync(root: Path, check: bool) -> int:
    manifests = load_and_validate(root)
    rust_out = root / "apps/morino-client/src/composition/plugins/generated.rs"
    tsx_out = root / "apps/morino-client/views/plugins/catalog.generated.ts"

    targets = [
        (rust_out, render_rust(manifests)),
        (tsx_out, render_tsx(manifests)),
    ]

    if check:
        stale: list[str] = []
        for path, expected in targets:
            actual = path.read_text(encoding="utf-8") if path.is_file() else None
            if actual != expected:
                stale.append(str(path.relative_to(root)))
        if stale:
            print(
                f"generated plugin catalog(s) out of sync: {', '.join(stale)}; "
                "run `python3 scripts/sync_client_plugins.py`",
                file=sys.stderr,
            )
            return 1
        print(
            f"validated {len(manifests)} client plugin manifests; generated catalogs are up to date"
        )
        return 0

    for path, expected in targets:
        path.parent.mkdir(parents=True, exist_ok=True)
        actual = path.read_text(encoding="utf-8") if path.is_file() else None
        if actual != expected:
            path.write_text(expected, encoding="utf-8")
            print(f"updated {path.relative_to(root)}")
        else:
            print(f"{path.relative_to(root)} is already up to date")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check", action="store_true", help="validate manifests and verify generated files"
    )
    args = parser.parse_args(argv)
    try:
        return sync(ROOT, check=args.check)
    except ManifestError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
