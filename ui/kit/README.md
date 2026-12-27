# morino-ui-kit

Shared design tokens, the NSH style adapter, themed UI component primitives,
and cross-feature file-link contracts.

**Layer**: UI shared. Depends only on `morino-domain`, `nsh-base`, and `nsh-core`.

## Entry points

| Module | Owns |
| --- | --- |
| `design`, `style/`, `fonts`, `icons`, `brand`, `native`, `occlusion/`, `viewport` | Material theme identity, design tokens, NSH style adapter, product icons, agent marks, and occlusion regions |
| `badge`, `button`, `control`, `dialog/`, `input`, `menu`, `row`, `surface` | Shared themed NSH component primitives |
| `exports/` | Direct `morino-ui-kit/native` exports: design tokens, material policy, icons, and shared native UI components |
| `tsx/` | `@morino/kit` entry re-exporting `morino-ui-kit/native` plus thin TSX composite wrappers (`Dialog`, `Select`, `SegmentedControl`) |
| `package.json`, `nsh.json`, `types/` | Publishable `@morino/kit` package manifest and checked-in ambient `morino-ui-kit/native` declarations (synced via `python3 scripts/sync_package_types.py`) |
| `file_links/` | `FileTarget`, `FileOpenHost`, `FileOpenSink`, `AnchorOpenSink`, and file link/token parsers |

## Boundaries

- One style adapter. Feature crates do not hand-roll colors or spacing; shared tokens and reusable primitives live here, while plugin-specific layout metrics and compositions stay closed-loop in each plugin's `style.rs`.
- Tokens are the only source of visual constants; no literal colors in views.
- No business state, daemon connections, or localization catalogs.
- Visual intent and acceptance: [DESIGN.md](../../DESIGN.md).

## Verify

Targets (`ui-rust`): `L1/ui-kit/lib`, `L2/ui-kit/component_contracts`.

```sh
cargo nextest run -p morino-ui-kit --lib --locked --offline
cargo nextest run -p morino-ui-kit --test component_contracts --locked --offline
```
