# Octarium

Use [docs/README.md](docs/README.md) to route a task to its current contract. Read only the relevant architecture or business page and the affected package README, then verify the behavior in source and tests.

For UI work, read [DESIGN.md](DESIGN.md) and the [NSH boundary](apps/octarium-client/src/nsh/README.md). Use the existing owner and test seam for the change.

Run `python3 scripts/agent_text_audit.py check` after changing agent-facing text or Cargo dependencies. Run the client architecture test when a package boundary changes. The commands for scoped tests, full gates, and release builds live in [docs/engineering.md](docs/engineering.md).
