# morino-ui-text

Selectable rich text and bounded image painting for NSH.

**Layer**: UI shared. Depends on `morino-ui-kit` and `morino-sync`.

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
| `selection_shape.rs` | rounded unified selection geometry, spring animator, and cross-block mapping |
| `smooth_selection/` | `SmoothText` and `SmoothMarkdown` components with smooth rounded selection canvases |
| `lib.rs` | `#[native_module("morino-ui-text/native")]` export for `SmoothText` and `SmoothMarkdown` |

## Boundaries

- Painting only: no business semantics, no session or file state.
- Images are bounded; oversized input degrades instead of allocating without limit.
- Selection and copy operate on this document model, not on platform widgets.

## Verify

```sh
cargo nextest run -p morino-ui-text --lib
```
