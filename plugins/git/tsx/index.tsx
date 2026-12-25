/**
 * Colocated Git TSX plugin descriptor.
 *
 * Business state, repository observation and diff/topology views belong to
 * the shared Rust ClientCore/SurfaceCore. The TSX host forwards both the Git
 * tiling panel and the Git right drawer to the generic `CorePanelHost` mount.
 */
import { definePlugin, type MorinoPlugin } from "@morino/sdk";
import { View } from "nsh";
import { CorePanelHost } from "morino-client/native";

function gitResourceKey(resourceKey: string): string {
  if (!resourceKey.startsWith("git:")) return resourceKey;
  return resourceKey.slice("git:".length);
}

function GitRustHost(props: { resourceKey: string }) {
  return (
    <View testID="git-panel-host" class="flex-1 flex-col min-w-0 min-h-0">
      <CorePanelHost kind="git" resourceKey={gitResourceKey(props.resourceKey)} />
    </View>
  );
}

function GitDrawerRustHost() {
  return (
    <View testID="git-drawer-host" class="flex-1 flex-col min-w-0 min-h-0">
      <CorePanelHost kind="morino.git" resourceKey="drawer" />
    </View>
  );
}

export const gitPlugin: MorinoPlugin = definePlugin({
  id: "git",
  name: "Git",
  rustBackend: {
    id: "git",
    requiredCapabilities: ["daemon-worker", "git-diff-engine", "topology-canvas"],
  },
  panels: [
    {
      kind: "git",
      slot: "tiling",
      mountMode: "inline",
      title: "Git",
      icon: "git-branch",
      closeOrderWeight: 40,
      requiresBackend: true,
      headerDivider: "hairline",
      render(ctx) {
        return <GitRustHost resourceKey={ctx.instance().resourceKey} />;
      },
    },
  ],
  drawers: [
    {
      id: "git-drawer",
      title: "Git",
      icon: "git-branch",
      order: 20,
      defaultWidth: 360,
      render() {
        return <GitDrawerRustHost />;
      },
    },
  ],
  addMenu: [
    {
      id: "git.open",
      panelKind: "git",
      section: "primary",
      order: 30,
      icon: "git-branch",
      label: "Git",
    },
  ],
});

export default gitPlugin;
