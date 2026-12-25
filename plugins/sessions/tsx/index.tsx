/**
 * Colocated Sessions TSX plugin descriptor.
 *
 * Business state, session discovery and the native session surface belong to
 * the shared Rust ClientCore/SurfaceCore. The TSX host only forwards each
 * projected session panel to the generic `CorePanelHost` mount.
 */
import { definePlugin, type MorinoPlugin } from "@morino/sdk";
import { Text, View } from "nsh";
import { CorePanelHost } from "morino-client/native";

const mountCounts = new Map<string, number>();

function resourceKeyText(resourceKey: string): string {
  if (!resourceKey.startsWith("session:")) return "";
  const key = resourceKey.slice("session:".length);
  return key.startsWith("{") && key.endsWith("}") ? key : "";
}

function OfflinePlaceholder() {
  return (
    <View class="flex-1 w-full h-full flex-col items-center justify-center gap-[6px]">
      <Text class="text-[13px] text-muted-foreground">
        Ask anything to start a session in this workspace.
      </Text>
      <View
        testID="session-composer-send"
        class="rounded-full bg-secondary"
        style={{ width: 30, height: 30 }}
      />
    </View>
  );
}

function SessionRustHost(props: {
  resourceKey: string;
  workspaceKey: () => string | null;
  mountCount: number;
}) {
  return (
    <View
      testID={`session-mounts-${props.mountCount}`}
      class="flex-1 flex-col min-w-0 min-h-0"
    >
      <If when={props.workspaceKey() !== null} else={<OfflinePlaceholder />}>
        <CorePanelHost kind="session" resourceKey={resourceKeyText(props.resourceKey)} />
      </If>
    </View>
  );
}

export const sessionsPlugin: MorinoPlugin = definePlugin({
  id: "sessions",
  name: "Sessions",
  rustBackend: {
    id: "sessions",
    requiredCapabilities: ["daemon-worker", "composer-ime", "transcript-projection"],
  },
  panels: [
    {
      kind: "session",
      slot: "tiling",
      mountMode: "retained",
      title: "Session",
      icon: "message",
      closeOrderWeight: 10,
      primaryCandidate: true,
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
          <SessionRustHost
            resourceKey={ctx.instance().resourceKey}
            workspaceKey={() => ctx.workspace()?.key ?? null}
            mountCount={count}
          />
        );
      },
    },
  ],
  addMenu: [
    {
      id: "sessions.new",
      panelKind: "session",
      section: "primary",
      order: 10,
      icon: "message",
      label: "New Session",
    },
  ],
});

export default sessionsPlugin;
