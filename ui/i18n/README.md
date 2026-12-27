# morino-i18n

GPUI-free localization for common and framework strings plus isolated
plugin-owned Fluent catalogs (`PluginCatalog`). Create one `I18n` instance per
window's resolved locale.

**Layer**: UI shared. Depends on `morino-domain` and `morino-logging`.

## Entry points

| Module | Owns |
| --- | --- |
| `message/` | shared framework `MessageId`s, `MessageRef`, `plugin_messages!`, `UiText::{Message, Plugin, Verbatim}`, and argument shapes |
| `catalog.rs` | embedded framework catalogs, `tr_key` / `tr_ref` / `tr_plugin` lookup, and unified plugin registry fallback |
| `plugin.rs` | `PluginCatalog` and process-wide registry (`register_plugin`, `unregister_plugin`, `has_plugin`, `validate_plugin_ftl`) shared by Rust and TSX plugins |
| `format.rs` | number, date and list formatting |
| `diagnostics.rs` | missing-key and fallback diagnostics |
| `tests/support/test_support.rs` | catalog assertions for views |

## Boundaries

- `morino-i18n` holds only common and framework/shell copy; feature crates and
  plugins own their own translations (via `plugin_messages!` with optional
  `register = register;` + `register_plugin` in Rust, or `definePluginI18n` /
  `MorinoI18n.registerPlugin` + `trPlugin` in TSX) and must define at least one
  language.
- Rust and TSX plugins share one process-wide registry inside the same `I18n` /
  `MorinoI18n` instance, while per-instance overrides remain supported.
- A missing key is diagnosed and falls back (active locale → default locale →
  English → raw key), never panics.
- Locale resolution (explicit, system, inherit) belongs to settings; this crate
  formats.

## Verify

```sh
cargo nextest run -p morino-i18n --lib
```
