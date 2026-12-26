# morino-i18n

GPUI-free localization for common and framework strings plus isolated
plugin-owned Fluent catalogs (`PluginCatalog`). Create one `I18n` instance per
window's resolved locale.

**Layer**: UI shared. Depends on `morino-domain` and `morino-logging`.

## Entry points

| Module | Owns |
| --- | --- |
| `message/` | shared framework `MessageId`s, `UiText::{Message, Plugin, Verbatim}`, and argument shapes |
| `catalog.rs` | embedded framework catalogs, lookup, and registered plugin catalog dispatch |
| `plugin.rs` | `PluginCatalog` for plugin-owned Fluent bundles (requires at least one default language) |
| `format.rs` | number, date and list formatting |
| `diagnostics.rs` | missing-key and fallback diagnostics |
| `tests/support/test_support.rs` | catalog assertions for views |

## Boundaries

- `morino-i18n` holds only common and framework/shell copy; feature plugins own
  their own translations (via `PluginCatalog` in Rust or `definePluginI18n` in
  TSX) and must define at least one language.
- A missing key is diagnosed and falls back (active locale → default locale →
  English → raw key), never panics.
- Locale resolution (explicit, system, inherit) belongs to settings; this crate
  formats.

## Verify

```sh
cargo nextest run -p morino-i18n --lib
```
