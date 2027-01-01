/**
 * Colocated Sessions plugin TSX entry (`@morino/plugin-sessions`).
 *
 * Rust (`src/`) owns the daemon worker mailbox, transcript projection and
 * grouping, history paging/recovery, IME composer binding/protocol, queue
 * custody, permissions, extensions, drafts store, and `.ftl` i18n catalogs
 * via `morino-ui-sessions/native`. All UI surfaces (session pane, transcript,
 * composer, header badges, rename dialog, sidebar section, and
 * empty-workspace draft) are rendered in TSX under `views/`.
 */
import { definePlugin, type MorinoPlugin } from "@morino/sdk";
import { View } from "nsh";
import { SessionDraftEmpty } from "./draft/SessionDraftEmpty";
import { SessionHeaderBadges } from "./header/SessionPaneHeader";
import { SubagentHeaderBadges } from "./header/SubagentPaneHeader";
import { SessionRenameOverlay } from "./overlays/SessionRenameOverlay";
import { SessionPane } from "./SessionPane";
import { SubagentPane } from "./SubagentPane";
import { ImageLightbox } from "./transcript/ImageLightbox";
import { trCommon } from "./state/i18n";
import { getArchivedSubagentKeys, projectVisibleSubagents } from "./header/subagents";
import {
  dispatchSessionCommand,
  openSessionRename,
  readSessionMetaOnce,
  readSessionSubagents,
  resourceKeyToSessionJson,
  useWorkspaceSessionsSnapshot,
} from "./state/store";

export { SessionDraftEmpty } from "./draft/SessionDraftEmpty";
export { SessionHeaderBadges } from "./header/SessionPaneHeader";
export { SubagentHeaderBadges } from "./header/SubagentPaneHeader";
export { SessionRenameOverlay } from "./overlays/SessionRenameOverlay";
export { SessionPane } from "./SessionPane";
export { SubagentPane } from "./SubagentPane";
export { SessionSidebarSection } from "./sidebar/SessionSidebarSection";
export { ComposerPanel } from "./composer/ComposerPanel";
export { SubagentSteerComposer } from "./composer/SubagentSteerComposer";
export * from "./message";
export { ImageLightbox } from "./transcript/ImageLightbox";
export { TranscriptView } from "./transcript/TranscriptView";
export { setSessionsBridgeAdapter } from "./state/store";
export type {
  SessionsBridgeAdapter,
  SessionConversationSnapshotDto,
  SubagentPanelSnapshotDto,
  WorkspaceSessionsSnapshotDto,
  DraftEmptySnapshotDto,
} from "./state/types";

const mountCounts = new Map<string, number>();

export const sessionsPlugin: MorinoPlugin = definePlugin({
  id: "sessions",
  name: "Sessions",
  rustBackend: {
    id: "sessions",
    requiredCapabilities: [
      "daemon-worker",
      "composer-ime",
      "transcript-projection",
    ],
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
        const count = (mountCounts.get(id) ?? 0) + 1;
        mountCounts.set(id, count);
        return (
          <View
            testID={`session-mounts-${count}`}
            class="flex-1 w-full h-full flex-col min-w-0 min-h-0"
          >
            <SessionPane ctx={ctx} />
          </View>
        );
      },
      renderHeaderActions(ctx) {
        return <SessionHeaderBadges ctx={ctx} />;
      },
      hideCompactHeader(ctx) {
        const key = resourceKeyToSessionJson(ctx.instance().resourceKey);
        if (!key) return true;
        const raw = readSessionSubagents(key);
        if (!raw) return true;
        return projectVisibleSubagents(raw, getArchivedSubagentKeys(key, ctx.host)) === null;
      },
      handleAction(ctx, action) {
        if (action !== "refresh") return false;
        const key = resourceKeyToSessionJson(ctx.instance().resourceKey);
        if (!key) return false;
        const meta = readSessionMetaOnce(key);
        if (meta && meta.history.load === "failed" && meta.history.hasEarlier) {
          dispatchSessionCommand(
            {
              type: "requestHistory",
              sessionKeyJson: key,
              direction: "older",
              trigger: "reader",
              generation: meta.history.requestGeneration,
            },
            ctx.host,
          );
        }
        return true;
      },
      tabMenuEntries(ctx) {
        return [
          {
            id: "rename",
            icon: "pencil",
            label: trCommon(ctx.host, "navigator-rename-open", "Rename"),
            disabled: () => {
              const key = resourceKeyToSessionJson(ctx.instance().resourceKey);
              if (!key) return true;
              const row = useWorkspaceSessionsSnapshot()().sessions.find(
                (item) => item.sessionKeyJson === key,
              );
              return row ? !row.canRename : true;
            },
            onSelect(selectedCtx) {
              const key = resourceKeyToSessionJson(selectedCtx.instance().resourceKey);
              if (!key) return;
              const row = useWorkspaceSessionsSnapshot()().sessions.find(
                (item) => item.sessionKeyJson === key,
              );
              openSessionRename(
                key,
                row?.title ?? selectedCtx.instance().title,
                selectedCtx.host,
              );
            },
          },
        ];
      },
    },
    {
      kind: "subagent",
      slot: "tiling",
      mountMode: "retained",
      title: "Subagent",
      icon: "bot",
      closeOrderWeight: 15,
      primaryCandidate: false,
      persisted: false,
      requiresBackend: true,
      headerDivider: "none",
      render(ctx) {
        return <SubagentPane ctx={ctx} />;
      },
      renderHeaderActions(ctx) {
        return <SubagentHeaderBadges ctx={ctx} />;
      },
      handleAction(ctx, action) {
        if (action !== "refresh") return false;
        const resource = ctx.instance().resourceKey;
        const key = resource.startsWith("subagent:")
          ? resource.slice("subagent:".length).trim()
          : resource.trim();
        if (!key.startsWith("{") || !key.endsWith("}")) return false;
        dispatchSessionCommand(
          { type: "inspectSubagent", subagentKeyJson: key },
          ctx.host,
        );
        return true;
      },
    },
  ],
  renderEmpty(host) {
    return <SessionDraftEmpty host={host} />;
  },
  renderShellOverlay(host) {
    return (
      <>
        <SessionRenameOverlay host={host} />
        <ImageLightbox host={host} />
      </>
    );
  },
  addMenu: [
    {
      id: "sessions.new",
      panelKind: "session",
      section: "primary",
      order: 10,
      icon: "message",
      label: "New Session",
      invoke(host) {
        const res = dispatchSessionCommand({ type: "createSession" }, host);
        return res.ok;
      },
    },
  ],
});

export default sessionsPlugin;
