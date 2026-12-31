# Hack Nerd Font Mono

1-cell monospace Nerd Font fetched and SHA-256 verified at compile time from
`ui/kit/fonts.json` by `ui/kit/build.rs`, then registered across all platforms
via NSH's `Registry::assets` pipeline (`asset:/@morino-ui-kit/fonts/HackNerdFontMono-{Regular,Bold}.ttf`)
so terminal prompts, Starship/Powerline separators, and CLI icons render
strictly inside 1 cell without requiring user-installed system fonts.

- **Version**: Hack v3.003 (`[3114f1256]-release`) patched with Nerd Fonts v3.5.1 (Mono variant)
- **Family name**: `Hack Nerd Font Mono`
- **Fetched files**:
  - `HackNerdFontMono-Regular.ttf` (weight 400)
  - `HackNerdFontMono-Bold.ttf` (weight 700)
- **License**: See [LICENSE.md](LICENSE.md) (Hack MIT License, Bitstream Vera License, DejaVu public domain)
- **Upstream**:
  - Hack: https://github.com/source-foundry/Hack
  - Nerd Fonts: https://github.com/ryanoasis/nerd-fonts
