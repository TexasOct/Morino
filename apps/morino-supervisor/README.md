# morino-supervisor

Thin generic process supervisor executable (`morino-supervisor`), independent of
business wire, domain, session, and UI lifetimes.

**Layer**: L5 entry. Depends only on the L0 `process-supervisor` infra crate and
`clap` (zero `morino-*` dependencies).

```sh
morino-supervisor --state-dir <private-directory> [--endpoint <path>] [--worker <path>] [--autostart] [--container-env <NAME>] [-- <worker-args...>]
morino-supervisor reload --state-dir <private-directory>
```

## Boundaries

- One supervisor per private state directory; status is published as JSON there.
- Only owned `Child` handles authorize primary worker stop/kill.
- Hosts long-lived PTY and piped-stdio child processes across worker reloads over
  `container.sock` (`supervisor.v2`).
- Planned reloads (`v1 reload`, `SIGHUP`, `worker_restart { planned: true }`) keep
  hosted processes alive and do not consume the crash-loop budget.
- Contains zero domain, wire, UI, or application logic.

## Verify

Target (`daemon-backend`): `L1/supervisor/bin`.

```sh
cargo nextest run -p morino-supervisor --bin morino-supervisor --locked --offline
```
