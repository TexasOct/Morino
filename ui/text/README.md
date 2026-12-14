# octarium-ui-text

Selectable rich text and bounded image painting for NSH.

**Layer**: UI shared. Depends on `octarium-ui-kit` and `octarium-sync`.

## Entry points

| Module | Owns |
| --- | --- |
| `document/` | text document model, selection and layout values |
| `retained_text.rs` | retained text widget state |
| `prose.rs` | prose formatting and wrapping |
| `markdown.rs` | markdown rendering (`markdown` crate) |
| `ansi/` | ANSI-styled text |
| `image.rs` | bounded image decoding and painting |
| `native.rs` | native text interaction hooks |

## Boundaries

- Painting only: no business semantics, no session or file state.
- Images are bounded; oversized input degrades instead of allocating without limit.
- Selection and copy operate on this document model, not on platform widgets.

## Verify

```sh
cargo nextest run -p octarium-ui-text --lib
```
