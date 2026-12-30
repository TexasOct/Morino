/**
 * Colocated Git plugin TSX entry (`@morino/plugin-git`).
 *
 * Rust (`src/`) owns the daemon worker, single-flight reader, authority
 * checks, graph lane layout, patch parsing, and tree folding via
 * `morino-ui-git/native`. All UI surfaces (right drawer, tiled panel, and
 * pane header controls) are rendered in TSX under `views/`.
 */
import { definePlugin, type MorinoPlugin } from "@morino/sdk";
import { GitDrawer } from "./drawer/GitDrawer";
import { GitHeaderBadge, GitHeaderLeading } from "./header/GitPaneHeader";
import { gitI18n } from "./locales";
import { submitGitAction } from "./state/store";
import { GitTiledPane } from "./tiled/GitTiledPane";

export { gitI18n } from "./locales";

export { setGitBridgeAdapter } from "./state/store";
export type { GitBridgeAdapter, GitSnapshotDto } from "./state/types";
export { GitDrawer } from "./drawer/GitDrawer";
export { GitHeaderBadge, GitHeaderLeading } from "./header/GitPaneHeader";
export { GitTiledPane } from "./tiled/GitTiledPane";

export const gitPlugin: MorinoPlugin = definePlugin({
  id: "git",
  name: "Git",
  i18n: gitI18n,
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
      icon: "git",
      closeOrderWeight: 40,
      requiresBackend: true,
      headerDivider: "hairline",
      render(ctx) {
        return <GitTiledPane ctx={ctx} />;
      },
      renderHeaderLeading(ctx) {
        return <GitHeaderLeading ctx={ctx} />;
      },
      renderHeaderActions(ctx) {
        return <GitHeaderBadge ctx={ctx} />;
      },
      handleAction(ctx, action) {
        if (action !== "refresh") return false;
        const rk = ctx.instance().resourceKey;
        const wsKey = rk.startsWith("git:") && rk.length > 4
          ? rk.slice(4)
          : (ctx.workspace()?.key ?? null);
        submitGitAction(wsKey, { type: "observe" }, ctx.host);
        return true;
      },
    },
  ],
  drawers: [
    {
      id: "git-drawer",
      title: "Git",
      icon: "git",
      order: 20,
      defaultWidth: 320,
      minWidth: 288,
      maxWidth: 480,
      render(ctx) {
        return <GitDrawer ctx={ctx} />;
      },
    },
  ],
  addMenu: [
    {
      id: "git.open",
      panelKind: "git",
      section: "primary",
      order: 30,
      icon: "git",
      label: "Git",
    },
  ],
});

export default gitPlugin;
