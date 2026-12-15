# octarium-logging

Safe, bounded local logging for headless workers and desktop executables. One instance
per process, independent of any global subscriber.

**Layer**: L1. Depends on `octarium-paths` only.

## Entry points

| Module | Owns |
| --- | --- |
| `event.rs` | `EventSpec`, `Level`, `FieldSpec`, `FieldKind`, identifier validation |
| `macros.rs` | the emit macros |
| `options.rs` | `LoggingOptions`, profiles (`daily`/`development`), retention limits |
| `runtime/` | instance lifecycle, writer thread, shutdown receipt |
| `storage.rs` | paired text/JSONL segments, ownership marker, segment cleanup |
| `delivery.rs` | bounded delivery and drop accounting |
| `record.rs` | record schema and encoding |
| `identity.rs` / `scope.rs` | producer identity and log scope |
| `advisory.rs` / `diagnostic.rs` / `color.rs` | advisory checks, diagnostics, TTY color |

## Boundaries

- `start` creates an independent instance; `init_client` additionally installs the
  explicit global tracing adapter. Only `Logger::emit` produces application records;
  ambient tracing messages and spans never bypass the safe field schema.
- Fields are declared by `FieldSpec`; a record cannot carry an undeclared shape.
- Startup failure degrades to stderr and never blocks the process.
- Only this crate's own marked segments are cleaned up.

## Verify

```sh
cargo nextest run -p octarium-logging --lib
cargo nextest run -p octarium-logging --test client_logging
```
