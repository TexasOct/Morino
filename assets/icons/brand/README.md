# Brand marks

Official product marks identify agents in creation menus and terminal controls.
They are trademarks of their owners and do not imply endorsement. NSH renders
them through [`brand.rs`](../../../ui/kit/src/brand.rs) (`agent_mark` for a
registry or product key, `agent_icon` for an adapted agent); do not tint the
authored Claude or Pi fills into the generic icon color.

## Adapted agents

The following marks identify adapted `TerminalAgentKind` variants and appear on
terminal tabs, creation menus, and session marks.

Direct product marks (optical references; kept unmodified):

- `claude-code.svg`: Claude starburst, from <https://claude.ai/favicon.svg>.
  Brand color `#D97757` is kept. Its thin starburst rays intentionally overshoot
  the standard solid-mark keyline while staying centered on `24×24`.
- `codex.svg`: OpenAI mark, from <https://developers.openai.com/favicon.svg>.
  The blue tile and white fill were removed; the mark uses `currentColor` so it
  follows the tab and status-bar foreground in both themes.
- `opencode.svg`: OpenCode mark, from <https://opencode.ai/favicon.svg>.
  The dark tile was removed; the outer mark uses `currentColor` and the inner
  block uses the same color at 38% opacity.
- `pi.svg`: Pi three-block mark, from <https://pi.dev/logo-auto.svg>.
  The official coral, blue and yellow fills are kept.

Adapted ACP registry marks (also used for the corresponding adapted terminal
agents):

- `antigravity-acp.svg` (also registered as `agy`)
- `cursor.svg`
- `factory-droid.svg`
- `github-copilot.svg` (also covers `github-copilot-cli`)
- `kilo.svg`

Direct agent marks were fetched 2026-11-02, except Pi on 2026-11-03.

## Other ACP agents

Every ACP registry mark comes from the
[ACP registry](https://agentclientprotocol.com/registry), fetched 2026-11-27 from
`https://raw.githubusercontent.com/agentclientprotocol/registry/main/<id>/icon.svg`.
The file stem is the registry id and is the mark's primary key. Upstream vector
paths are preserved verbatim inside a normalizing `<g transform="...">` wrapper
on a square `24×24` canvas (`viewBox="0 0 24 24"`) matching the brand-mark
optical keyline defined in [`DESIGN.md`](../../../DESIGN.md) (XML prologs and
DOCTYPEs are stripped so markup starts at `<svg`; `cortex-code.svg` omits the
off-viewBox `®` subpaths already clipped by upstream `overflow="hidden"`). Registry icons use
`currentColor`, so they inherit the surrounding foreground. A registry mark
appears in Terminal Profiles only if it maps to an adapted terminal kind.

- `antigravity-acp.svg` is also the mark for the registered `agy` product.
- `github-copilot.svg` covers the registry's identical `github-copilot-cli`
  entry; `kimi.svg` covers its identical `kimi-code` entry.
- Two registry icons are not bundled: `dirac` and `vtcode` draw their mark with
  `<text>`, which the canvas vector replay has no fonts for, so those agents fall
  back to the generic icon instead of an empty box.

## Morino app icons (Monochrome Equilateral Triad)

- `AppIcon.icns`: Legacy/fallback macOS application icon (monochrome
  soft-rounded equilateral-triangle triad); formal macOS and iOS bundles compile
  the shared Light/Dark/Tinted Icon Composer bundle at
  [`../morino/platforms/AppIcon.icon`](../morino/platforms/AppIcon.icon) via
  `xcrun actool` (`packaging/apple_icons.py`).
- `morino-tray.pdf`: Morino's macOS menu-bar monochrome template icon (`18×18pt`, three-plane alpha triad),
  embedded by the client tray host.
- `morino.svg`: Morino's launcher mark, installed on Linux by
  [the packager](../../../packaging/distribute.py).

Full multi-platform SVG, rounded wordmark lockup, and iOS icon masters live under [`../morino/`](../morino/).

These marks are separate from the [Tabler UI icon family](../tabler/README.md).
