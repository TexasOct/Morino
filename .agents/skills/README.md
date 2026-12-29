# Agent skills

Vendored copies of upstream skills, pinned to the version this repository builds
against. They live here rather than in a global agent directory so every agent
working in this checkout gets the same instructions.

| Skill | Upstream | Used for |
| --- | --- | --- |
| `nsh` | `longbridge/nsh` `skills/nsh` | NSH app development in TSX, TSX with Rust, and Rust: coding guides, tooling, recipes |
| `nsh-design-guides` | `longbridge/nsh` `skills/nsh-design-guides` | Design guides for screens, interactions and interface copy |

Both are pinned to NSH `v0.11.1`, the version the workspace `Cargo.lock` resolves
(`Cargo.toml` tracks the `0.11` line). Do not hand-edit the vendored copies; refresh
them together with an NSH upgrade:

```sh
npx skills add longbridge/nsh            # upstream installer, for reference
# or re-copy skills/, LICENSE-APACHE from the matching longbridge/nsh tag
```

After copying, rewrite the relative doc links (`./page.md`, `../elements/page.md`,
`../modules/page.md`) in the reference files to their published `https://nsh.dev/`
URLs (`/docs/page/`, `/elements/page/`, `/modules/page/`). Upstream resolves them
against its docs tree; the audit in `scripts/agent_text_audit.py` requires every
local Markdown link target to exist.

`LICENSE-APACHE` is the upstream Apache-2.0 license for the vendored text.
