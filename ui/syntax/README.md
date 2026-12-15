# octarium-ui-syntax

Syntax resources, incremental parsing, the parser service and the NSH editor highlighter.

**Layer**: UI shared. Depends on `octarium-sync`.

## Entry points

| Module | Owns |
| --- | --- |
| `registry/` | grammar and theme inventory, diagnostics |
| `bundled.rs` | embedded production resources |
| `parsing.rs` | incremental parsing over a shared UTF-8 `SourceText` |
| `service/` | worker-owned parse service and request/response protocol |
| `highlight.rs` | token-to-style mapping for NSH |
| `editor.rs` | editor-side syntax integration |
| `preview/` | preview rendering of code blocks |

## Boundaries

- Parsing is incremental and off the UI thread; the UI receives styles, not parser state.
- Resource inventory is explicit; a missing grammar degrades to plain text with a
  diagnostic, never a panic.
- No file IO and no editor buffer ownership: callers supply text.

## Verify

```sh
cargo nextest run -p octarium-ui-syntax --lib
cargo nextest run -p octarium-ui-syntax --test bundled
cargo nextest run -p octarium-ui-syntax --test resources
```
