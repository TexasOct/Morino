# Agent skills

Vendored copies of upstream skills, pinned to the version this repository builds
against. They live here rather than in a global agent directory so every agent
working in this checkout gets the same instructions.

| Skill | Upstream | Used for |
| --- | --- | --- |
| `nsh` | `longbridge/nsh` `skills/nsh` | NSH app development in TSX, TSX with Rust, and Rust: coding guides, tooling, recipes |
| `nsh-design-guides` | `longbridge/nsh` `skills/nsh-design-guides` | Design guides for screens, interactions and interface copy |

Both are pinned to NSH `v0.10.0`, the version the workspace `Cargo.toml` locks
convention on. Do not hand-edit the vendored copies; refresh them together with an
NSH upgrade:

```sh
npx skills add longbridge/nsh            # upstream installer, for reference
# or re-copy skills/, LICENSE-APACHE from the matching longbridge/nsh tag
```

`LICENSE-APACHE` is the upstream Apache-2.0 license for the vendored text.
