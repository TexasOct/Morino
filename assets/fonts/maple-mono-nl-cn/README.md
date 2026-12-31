# Maple Mono NL CN

Default monospace font fetched and SHA-256 verified at compile time from
`ui/kit/fonts.json` by `ui/kit/build.rs`, then registered across all platforms
via NSH's `Registry::assets` pipeline (`asset:/@morino-ui-kit/fonts/MapleMonoNL-CN-{Regular,Bold}.ttf`).

The NL (No Ligature) CN variant provides rounded Latin glyphs (`0.600em`,
empty `calt` lookup table) paired with exact 2:1 CJK glyphs (`1.200em`), while
Nerd Font symbols cascade to `Hack Nerd Font Mono`.

- **Version**: v7.9 (`subframe7536/maple-font`)
- **Family name**: `Maple Mono NL CN`
- **Fetched files**:
  - `MapleMonoNL-CN-Regular.ttf` (weight 400)
  - `MapleMonoNL-CN-Bold.ttf` (weight 700)
- **License**: See [LICENSE.md](LICENSE.md) (SIL Open Font License 1.1)
- **Upstream**: https://github.com/subframe7536/maple-font
