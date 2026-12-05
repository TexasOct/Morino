# octarium-ui-component

Shared NSH UI component primitives styled with `octarium-ui-theme`.

**Layer**: UI shared, directly above `octarium-ui-theme` and below `octarium-ui-text`,
`octarium-ui-surface`, and all feature crates.

## Entry points

| Module | Owns |
| --- | --- |
| `button.rs` | `ButtonTone`, `ButtonSize`, `button`, `labeled_button`, `icon_button`, `toolbar_icon_button`, `touch_button`, `compact_icon`, `with_availability`, `disclosure_toggle`, `disclosure_view`, `tile_button` |
| `input.rs` | `placeholder_quiet`, `text_field`, `yield_keyboard_on_focus`, `labeled_field`, `search_inner_input`, `search_field_frame`, `select_trigger` |
| `control.rs` | `switch`, `slider_bar`, `segmented_track` |
| `menu.rs` | `menu_item`, `menu_item_with_leading`, `reactive_menu_item`, `reactive_menu_radio_item`, `menu_separator`, `tooltip`, `fit_menu_body`, `fit_menu_popup_style`, `overlay_card` |
| `badge.rs` | `BadgeTone`, `chip`, `pill`, `count_badge`, `icon_circle`, `connection_dot`, `host_dot` |
| `surface.rs` | `style_code_box`, `code_box`, `item_card`, `reading_column`, `banner_strip`, `pane_notice`, `empty_state`, `loading_state`, `spinner`, `progress_bar` |
| `row.rs` | `section_heading`, `key_value_row`, `setting_row`, `collapsible_header`, `pane_toolbar` |
| `dialog.rs` | `DialogAction`, `overlay`, `gutter`, `backdrop`, `card`, `marker`, `heading`, `close_button`, `actions`, `action`, `text_action`, `notice`, `confirm_dialog` |

## Boundaries

- Components own visual styling, interactive states (`hover`/`active`/`focus_visible`/`selected`/`disabled`),
  and structural accessibility roles only.
- No business state, IPC, persistence, or `octarium-i18n` coupling lives here; callers supply localized
  strings and command callbacks.

## Verify

```sh
cargo nextest run -p octarium-ui-component --lib
```
