# morino-test-support

Shared test fixtures for daemon-side crates: an in-process backend, Pi fixtures and
performance budgets. Test-only; nothing in the production graph depends on it.

**Layer**: test support.

| Module | Provides |
| --- | --- |
| `backend.rs` | composed backend fixtures for service/session tests |
| `fixtures/` | workspace, session and agent fixtures |
| `pi.rs` | Pi agent fixtures and recorded sources |
| `performance.rs` | budget assertions for bounded work |

## Boundaries

- Fixtures state what the product requires; they never make a real provider claim.
- Adding a fixture that duplicates a production constructor is a signal to fix the
  constructor instead.

## Verify

```sh
cargo nextest run -p morino-test-support --lib
```
