# morino-terminal-agents

Native agent CLI configuration confined to one adapter crate. It prepares launches,
performs exact resume and reports observations for Claude Code, Codex, OpenCode
and Pi. Kilo, Copilot, Antigravity, Cursor, and Droid observe different subsets
of native TUI signals without managed resume. See the
[terminal profile contract](../../docs/business/code-and-terminal.md#终端内的-agent-cli).

**Layer**: L2. Daemon-side; depends on `morino-api` only.

## Entry points

| Module | Owns |
| --- | --- |
| `adapter/` | per-product executable, version line, resume syntax, event vocabulary |
| `adapter/codex/name.rs` | reading Codex's own session names from its native storage |
| `hooks.rs` | hook helper entry, invoked by the daemon executable |
| `shell.rs` | invocation-scoped observation for ordinary interactive shells |
| `restore.rs` | restore/resume plans and cancellable preparation |
| `inbox.rs` | observation inbox and drain |
| `codec.rs` | helper wire format |
| `names.rs` | native session naming lookup |

## Boundaries

- No native CLI schema escapes this crate; callers see `PreparedAgent`,
  `TerminalAgentResume` and `TerminalAgentObservation`.
- Never writes user startup or configuration files. Ordinary-shell observation does not
  parse output.
- Helper entrypoints run early in `morino-daemon` main and never start a UI.
- Observation failure leaves the terminal usable; `supported()` reports the absence.
- Startup and probe budgets are explicit; a timeout is reported as unavailable.

## Verify

The [observation scenarios](src/hooks.rs) replay a CLI's native hook payloads
through the production socket receiver. Implement
`ObservationScenario` with a profile kind and ordered `Step`s. Each step names
an action, supplies the native payload, and states the exact observations to
expect (`[]` means ignore it). `HookLifecycle` shares the session contract across
Cursor, Droid, and Copilot; Antigravity's status snapshots and Droid's
notifications have their own scenarios. A failure identifies the profile and
step. This is an offline replay, not a test that the live CLI emits the hooks.

Run just this suite with:

```sh
cargo nextest run -p morino-terminal-agents --lib --locked --offline -E 'test(observation_scenarios)'
```

Targets (`agent-adapters`): `L1/terminal-agents/lib`, `L1/terminal-agents/node`, `L2/terminal-agents/node_observers`.

Run the Rust unit suite with:

```sh
cargo nextest run -p morino-terminal-agents --lib --locked --offline
```

Run the Node observer contract target (`L2/terminal-agents/node_observers`) with:

```sh
cargo nextest run -p morino-terminal-agents --test node_observers --locked --offline
```

Run only the Node observer suite directly with:

```sh
node --test crates/terminal-agents/tests/node/observers.test.mjs
```
