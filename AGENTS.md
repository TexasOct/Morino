# Morino

Use [docs/README.md](docs/README.md) to route a task to its current contract. Read only the relevant architecture or business page and the affected package README, then verify the behavior in source and tests.

For UI work, read [DESIGN.md](DESIGN.md) and the [platform boundary](apps/morino-client/src/platform/README.md). Use the existing owner and test seam for the change.

Before and after editing code, compute and run the minimal verification set with `python3 scripts/test_harness.py plan` and `python3 scripts/test_harness.py run` (config: [tests/harness.toml](tests/harness.toml)). Do not default to whole-package nextest, `--all-targets`, the entire `morino-service-tests` suite, or full workspace gates; treat escalations as explicit decisions.

Run `python3 scripts/agent_text_audit.py check` after changing agent-facing text or Cargo dependencies. Run the client architecture test when a package boundary changes. The commands for test layers, harness usage, explicit full gates, and release builds live in [docs/engineering.md](docs/engineering.md).
