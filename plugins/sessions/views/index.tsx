/**
 * Colocated Sessions plugin TSX entry (`@morino/plugin-sessions`).
 *
 * Rust (`src/`) owns the daemon worker mailbox, transcript projection and
 * grouping, history paging/recovery, IME composer binding/protocol, queue
 * custody, permissions, extensions, drafts store, and `.ftl` i18n catalogs
 * via `morino-ui-sessions/native`. All UI surfaces (session pane, transcript,
 * composer, header badges, inline rename, rename dialog, sidebar section, and
 * empty-workspace draft) are rendered in TSX under `views/`.
 */
import { definePlugin, type MorinoPlugin } from "@morino/sdk";
import { SessionDraftEmpty } from "./draft/SessionDraftEmpty";
import {
  SessionHeaderBadges,
  SessionInlineRenameEditor,
} from "./header/SessionPaneHeader";
import { SessionRenameOverlay } from "./overlays/SessionRenameOverlay";
import { SessionPane } from "./SessionPane";
import { trCommon } from "./state/i18n";
import {
  dispatchSessionCommand,
  openSessionRename,
  resourceKeyToSessionJson,
  useSessionRename,
  useWorkspaceSessionsSnapshot,
} from "./state/store";

export { SessionDraftEmpty } from "./draft/SessionDraftEmpty";
export {
  SessionHeaderBadges,
  SessionInlineRenameEditor,
} from "./header/SessionPaneHeader";
export { SessionRenameOverlay } from "./overlays/SessionRenameOverlay";
export { SessionPane } from "./SessionPane";
export { SessionSidebarSection } from "./sidebar/SessionSidebarSection";
export { ComposerPanel } from "./composer/ComposerPanel";
export * from "./message";
export { TranscriptView } from "./transcript/TranscriptView";
export { setSessionsBridgeAdapter } from "./state/store";
export type {
  SessionsBridgeAdapter,
  SessionConversationSnapshotDto,
  WorkspaceSessionsSnapshotDto,
  DraftEmptySnapshotDto,
} from "./state/types";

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
        return <SessionPane ctx={ctx} />;
      },
      renderHeaderActions(ctx) {
        return <SessionHeaderBadges ctx={ctx} />;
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
      tabInlineEditor(ctx) {
        const key = resourceKeyToSessionJson(ctx.instance().resourceKey);
        const rename = useSessionRename(ctx.host);
        return {
          active: () => rename()?.sessionKeyJson === key,
          render(editorCtx) {
            return <SessionInlineRenameEditor ctx={editorCtx} />;
          },
        };
      },
    },
  ],
  renderEmpty(host) {
    return <SessionDraftEmpty host={host} />;
  },
  renderShellOverlay(host) {
    return <SessionRenameOverlay host={host} />;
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
