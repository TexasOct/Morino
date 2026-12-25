/**
 * Colocated Terminal TSX plugin descriptor.
 *
 * PTY custody, terminal observation and the retained native terminal grid
 * belong to the shared Rust ClientCore/SurfaceCore. The TSX host only forwards
 * each projected terminal panel to the generic `CorePanelHost` mount.
 */
import { definePlugin, type MorinoPlugin } from "@morino/sdk";
import { View } from "nsh";
import { CorePanelHost } from "morino-client/native";

// Plain Map tracks true RetainedLayer mounts without writing signals during render.
const mountCounts = new Map<string, number>();

function terminalResourceKey(resourceKey: string): string {
  if (!resourceKey.startsWith("terminal:")) return resourceKey;
  return resourceKey.slice("terminal:".length);
}

function TerminalRustHost(props: { resourceKey: string; mountCount: number }) {
  return (
    <View
      testID={`terminal-mounts-${props.mountCount}`}
      class="flex-1 flex-col min-w-0 min-h-0"
    >
      <CorePanelHost kind="terminal" resourceKey={terminalResourceKey(props.resourceKey)} />
    </View>
  );
}

export const terminalPlugin: MorinoPlugin = definePlugin({
  id: "terminal",
  name: "Terminal",
  rustBackend: {
    id: "terminal",
    requiredCapabilities: ["daemon-worker", "pty-stream", "native-terminal-grid"],
  },
  panels: [
    {
      kind: "terminal",
      slot: "tiling",
      mountMode: "retained",
      title: "Terminal",
      icon: "terminal",
      closeOrderWeight: 20,
      requiresBackend: true,
      headerDivider: "none",
      render(ctx) {
        const id = ctx.instance().id;
        let count = mountCounts.get(id);
        if (count === undefined) {
          count = 1;
          mountCounts.set(id, count);
        }
        return (
          <TerminalRustHost
            resourceKey={ctx.instance().resourceKey}
            mountCount={count}
          />
        );
      },
    },
  ],
  addMenu: [
    {
      id: "terminal.new",
      panelKind: "terminal",
      section: "profile",
      order: 10,
      icon: "terminal",
      label: "Terminal",
    },
  ],
});

export default terminalPlugin;
