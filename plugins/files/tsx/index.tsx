/**
 * Colocated Files TSX plugin descriptor.
 *
 * Business state, directory/editor actors and native views belong to the
 * shared Rust ClientCore/SurfaceCore. The TSX host forwards both the retained
 * file panel and the Files right drawer to the generic `CorePanelHost` mount.
 */
import { definePlugin, type MorinoPlugin } from "@morino/sdk";
import { View } from "nsh";
import { CorePanelHost } from "morino-client/native";

const mountCounts = new Map<string, number>();

function fileResourceKey(resourceKey: string): string {
  if (!resourceKey.startsWith("file:")) return resourceKey;
  return resourceKey.slice("file:".length);
}

function FilesRustHost(props: { resourceKey: string; mountCount: number }) {
  return (
    <View
      testID={`files-mounts-${props.mountCount}`}
      class="flex-1 flex-col min-w-0 min-h-0"
    >
      <CorePanelHost kind="file" resourceKey={fileResourceKey(props.resourceKey)} />
    </View>
  );
}

function FilesDrawerRustHost() {
  return (
    <View testID="files-drawer-host" class="flex-1 flex-col min-w-0 min-h-0">
      <CorePanelHost kind="morino.files" resourceKey="drawer" />
    </View>
  );
}

export const filesPlugin: MorinoPlugin = definePlugin({
  id: "files",
  name: "Files",
  rustBackend: {
    id: "files",
    requiredCapabilities: [
      "daemon-worker",
      "tree-sitter-syntax",
      "file-draft-store",
    ],
  },
  panels: [
    {
      kind: "file",
      slot: "tiling",
      mountMode: "retained",
      title: "Files",
      icon: "files",
      closeOrderWeight: 30,
      requiresBackend: true,
      headerDivider: "hairline",
      render(ctx) {
        const id = ctx.instance().id;
        let count = mountCounts.get(id);
        if (count === undefined) {
          count = 1;
          mountCounts.set(id, count);
        }
        return (
          <FilesRustHost
            resourceKey={ctx.instance().resourceKey}
            mountCount={count}
          />
        );
      },
    },
  ],
  drawers: [
    {
      id: "files-drawer",
      title: "Files",
      icon: "files",
      order: 10,
      defaultWidth: 320,
      minWidth: 288,
      maxWidth: 480,
      render() {
        return <FilesDrawerRustHost />;
      },
    },
  ],
  addMenu: [
    {
      id: "files.open",
      panelKind: "file",
      section: "primary",
      order: 20,
      icon: "files",
      label: "Files",
    },
  ],
});

export default filesPlugin;
