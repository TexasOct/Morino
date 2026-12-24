# octarium-ui-settings

The Settings feature: preference selection, its persistence worker and the Settings NSH
pages.

**Layer**: UI feature. Reads and writes client-owned documents; never connects to a
daemon itself.

## Entry points

| Module | Owns |
| --- | --- |
| `state/` | `SettingsState`: renderer-neutral selection, late hydration |
| `selection.rs` | per-category custody: submission, admitted revision, durable watermark, flush receipt |
| `preferences/` | worker over the one `ClientPreferenceCoordinator` writer |
| `view/` | `SettingsPanel` mount entry and the read-only live projection |

## Boundaries

- The client injects how the store is opened; this crate never opens a daemon
  connection.
- One custody per persisted category, so a category write never clears another's.
- Explicit `System` / `inherit` / `reset` intents; `reset` removes an override rather
  than writing a default value.
- The panel projects live values (theme preset, locale, fonts, syntax themes) for the
  client to fan out; it does not cache a second copy.

## Verify

```sh
cargo nextest run -p octarium-ui-settings --lib
```
