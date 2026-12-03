# Octarium

Project documentation starts at [docs/README.md](docs/README.md).
For work scoped to a crate, start with that crate's `README.md` beside its
`Cargo.toml` for module entrypoints, applicable contracts and scoped tests.
Use the [architecture overview](docs/architecture/README.md) to locate owners or
navigate changes spanning crates, then load only the relevant crate READMEs.
Read only the contract relevant to the code being changed, and verify behavior
against current source and tests.

## Module registration

A module's name equals its file name: production modules are declared as
`mod foo;` beside `foo.rs`, and `#[path]` is reserved for test-only modules.
Moving code moves the file. See
[engineering conventions](docs/engineering.md#模块与目录).

## Inner loop

After each edit, check only the affected package:

```sh
cargo ck -p <crate>     # cargo check --message-format=short
cargo ckt -p <crate>    # only when the change touches that package's tests
```

Keep the inner loop cheap. Prefer targeted edits over rewriting a whole file, and
batch `Cargo.toml` changes: each change invalidates dependency fingerprints.

Scoped tests run through nextest (`.config/nextest.toml`, 4 test processes by
default); nextest does not run doctests, so use `cargo test -p <crate> --doc`
for those:

```sh
cargo nextest run -p <crate> --lib
cargo nextest run -p <crate> --lib -j num-cpus   # fast local pass
```

测试会拉起真实 daemon，句柄 `Drop` 不杀进程。跑过带 `OCTARIUM_TEST_DAEMON` 的测试后
用 `python3 scripts/daemon_gc.py --check` 确认没有残留（gate wrapper 会自动回收，原因与
判定条件见[守护进程残留](docs/engineering.md#守护进程残留)）。

Run the full workspace validation from
[engineering conventions](docs/engineering.md#全量门禁) before hand-off or
publishing, not after every edit. That page also owns release builds
(`cargo rel`, `cargo ship`, `python3 packaging/distribute.py`).

## UI work

For user-facing changes, including those made during IPC or window migrations,
apply [操作习惯与设计依据](DESIGN.md#操作习惯与设计依据). Use familiar
Agent-product and platform patterns by default. Document the user problem and
evidence before implementing an exception.

UI work targets NSH in `apps/octarium-client/src/nsh/`; read the
[NSH implementation boundary](apps/octarium-client/src/nsh/README.md).
For layout, styling, interaction states, or UI review, start with
[project design](DESIGN.md). Framework documentation and the locked NSH source
are routed from the NSH README; do not apply GPUI APIs to NSH.
The former repository-local GPUI skills and legacy `reference/` sources have
been removed. Restoring GPUI from Git history is explicit historical work, not
a prerequisite or fallback for current UI development.
