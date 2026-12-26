# Tabler Icons

Unmodified SVGs from [Tabler Icons v3.62.0](https://github.com/tabler/tabler-icons/tree/v3.62.0/icons), distributed under the [MIT license](LICENSE).

The [product registry](../../../ui/kit/src/icons.rs) maps Morino's icon keys
to this subset. Add only referenced SVGs, retaining upstream filenames. Default
to `filled` icons (24 × 24, `fill="currentColor"`), keeping `outline` icons
(24 × 24, stroke width 2) when upstream lacks a `filled` variant, for
unselected state-pair counterparts, for hollow desktop window controls, or
where solid `filled` loses small-size legibility (`search`, `copy`, `server`,
`columns-2`, `rows-2`), or to keep paired outline counterparts consistent
(`eye`/`eye-off`, `file-plus`/`folder-plus`). The renderer supplies the current
theme or status color.
