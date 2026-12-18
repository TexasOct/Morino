# octarium-sync

Poison-tolerant lock access: the one place Morino's lock policy lives.

**Layer**: L0.

A `std::sync::Mutex` only fails to lock after a thread panicked while holding it. The
value is still owned by the mutex, and every caller rewrites or revalidates that state
on the next mutation. Panicking on poison would cascade one unrelated panic into every
later access.

## Boundary

- Use `PoisonExt::lock_or_recover` for shared state; keep `expect` for errors a caller
  can act on.

## Verify

```sh
cargo nextest run -p octarium-sync --lib
```
