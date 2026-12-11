# Octarium UI plugin

The plugin composition root. It defines one descriptor per feature and
installs the client's single plugin list; it owns no window or worker behavior.

| Type | Owns |
| --- | --- |
| `compose::Plugin` | a manifest plus an optional worker factory and window factory |
| `compose::WindowFactory` | builds a `WindowPlugin` from `WindowInstall { owner, bus, commands }` |
| `compose::WorkerFactory` | builds a `WorkerPlugin` from `WorkerInstall { env }` |
| `compose::PluginHost` | the installed descriptors: `install`, `mount`, `workers`, `manifests` |

The contracts themselves live in the kernels: [`octarium-ui-window`](../window/README.md)
(`TabKind`/`TabClose`/`TabDrag`/`TabPersistence`, `TabItem`, `WindowHost`) and
[`octarium-ui-runtime`](../runtime/README.md) (`WorkerPlugin`, `WorkerEvent`,
`WorkerHost`, `RuntimeEnv`).

## Conventions

- A feature crate exposes one plugin entry, usually `plugin(...)` or
  `kernel::plugin(...)`, returning `Plugin`. Its dependencies are captured by
  the factory closures; it reads no global table.
- The client keeps one list of `Plugin` values and installs it in
  `PluginHost`. Adding a feature changes its own crate and one line of that
  list.
- Install validation belongs to `WindowHost`/`PluginHost`: duplicate plugin,
  kind, page or menu ids, schema mismatch, competing primary claims and frame
  cycles are refused with a structured error at startup.

```sh
cargo nextest run -p octarium-ui-plugin --lib --locked --offline
```
