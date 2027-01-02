# Maple Mono NL / Maple Mono NL CN

Default monospace fonts fetched and SHA-256 verified at compile time from
`ui/kit/fonts.json` by `ui/kit/build.rs`, then registered across all platforms
via NSH's `Registry::assets` pipeline (`asset:/@morino-ui-kit/fonts/MapleMonoNL*.ttf`).

The Latin variable pair (`Maple Mono NL`) provides rounded upright and true
italic glyphs (`0.600em`, no ligatures) while `Maple Mono NL CN` supplies exact
2:1 CJK glyphs (`1.200em`) and Nerd Font symbols cascade to `Hack Nerd Font Mono`.

- **Version**: v7.9 (`subframe7536/maple-font`)
- **Family names**: `Maple Mono NL` (Latin variable upright + italic), `Maple Mono NL CN` (CJK fallback)
- **Fetched files**:
  - `MapleMonoNL-VF.ttf` (`MapleMonoNL[wght].ttf`, variable upright)
  - `MapleMonoNL-Italic-VF.ttf` (`MapleMonoNL-Italic[wght].ttf`, variable true italic)
  - `MapleMonoNL-CN-Regular.ttf` (weight 400)
  - `MapleMonoNL-CN-Bold.ttf` (weight 700)
- **License**: See [LICENSE.md](LICENSE.md) (SIL Open Font License 1.1)
- **Upstream**: https://github.com/subframe7536/maple-font
