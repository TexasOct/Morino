# octarium-i18n

GPUI-free application localization: typed messages plus embedded Fluent catalogs. Create
one instance per window's resolved locale.

**Layer**: UI shared. Depends on `octarium-domain` and `octarium-logging`.

## Entry points

| Module | Owns |
| --- | --- |
| `message/` | typed message ids and argument shapes |
| `catalog/` | embedded catalogs and lookup |
| `format/` | number, date and list formatting |
| `diagnostics.rs` | missing-key and fallback diagnostics |
| `tests/support/test_support.rs` | catalog assertions for views |

## Boundaries

- Views never concatenate user-facing strings; they select typed messages.
- A missing key is diagnosed and falls back, never panics.
- Locale resolution (explicit, system, inherit) belongs to settings; this crate formats.
- New strings need a message id and every catalog entry, not an inline literal.

## Verify

```sh
cargo nextest run -p octarium-i18n --lib
```
