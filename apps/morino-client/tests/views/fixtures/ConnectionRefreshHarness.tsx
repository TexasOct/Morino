import { definePlugin } from "@morino/sdk";
import { mount, signal, Text, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Window } from "nsh/desktop";
import type { WorkspaceBridgeSnapshot } from "morino-client/native";
import { Sidebar } from "@/shell/sidebar/Sidebar";
import { SurfaceCanvas } from "@/surface/views/SurfaceCanvas";
import { installBuiltinPlugins } from "@/plugins/catalog";
import { registerPlugin } from "@/plugins/registry";
import { openHostManagerDialog, closeHostManagerDialog } from "@/state/dialogs";
import {
  initAppStore,
  isCompactLayout,
  setWorkspaceSnapshotForTest,
} from "@/state";
import {
  closeMainPage,
  getOpenPanels,
  openMainPage,
  openPanel,
  resetFrameForTest,
  resetFrameForWorkspace,
  retirePanel,
  splitLeaf,
} from "@/surface/store";

const SAVED_WS = JSON.stringify({ backend: "local-b", workspace: "saved-ws" });
const LOCAL_WS = JSON.stringify({ backend: "local-b", workspace: "ws-local" });
const REMOTE_WS = JSON.stringify({ backend: "remote-b", workspace: "ws-remote" });

const BASE_SNAPSHOT: WorkspaceBridgeSnapshot = {
  connected: false,
  linkPhase: "connecting",
  status: "connecting",
  serverHostname: null,
  selectedWorkspaceKey: null,
  error: null,
  hosts: [],
  projects: [],
  workspaces: [],
  archivedProjects: [],
  archivedWorkspaces: [],
  archiveLoading: false,
  archiveError: null,
  archiveChips: [],
  archiveEntries: [],
  routeSyncSeq: 0,
};

const localHost = {
  key: ":primary",
  label: "Local",
  primary: true,
  connected: true,
  connecting: false,
  hostname: "mac",
  error: null,
  phase: "connected",
  endpointKind: "local",
  endpointAddress: "/tmp/local.sock",
  canManageHost: true,
  canManagePairing: false,
  reconnectActive: false,
  pairedDeviceCount: 0,
  hostIndex: 0,
  isLocal: true,
  isAttached: false,
  canEditHostName: true,
  backendId: "local-b",
};

const remoteHost = {
  key: "remote-1",
  label: "fedora-texas",
  primary: false,
  connected: false,
  connecting: false,
  hostname: "fedora-texas",
  error: "offline",
  phase: "disconnected",
  endpointKind: "pairedTls",
  endpointAddress: "10.0.0.2:7777",
  canManageHost: true,
  canManagePairing: true,
  reconnectActive: false,
  pairedDeviceCount: 1,
  hostIndex: 1,
  isLocal: false,
  isAttached: false,
  canEditHostName: false,
  backendId: "remote-b",
};

function multiSnapshot(selectedWorkspaceKey: string, includeWorkspaces = true): WorkspaceBridgeSnapshot {
  return {
    ...BASE_SNAPSHOT,
    connected: true,
    linkPhase: "connected",
    status: "observing",
    serverHostname: "mac",
    selectedWorkspaceKey: includeWorkspaces ? selectedWorkspaceKey : null,
    hosts: [localHost, remoteHost],
    projects: includeWorkspaces
      ? [
          { id: ":primary::/repo/local", hostKey: ":primary", title: "LocalApp", archived: false, archivedWorkspaceCount: 0 },
          { id: "remote-1::/repo/remote", hostKey: "remote-1", title: "RemoteApp", archived: false, archivedWorkspaceCount: 0 },
        ]
      : [],
    workspaces: includeWorkspaces
      ? [
          {
            key: LOCAL_WS,
            hostKey: ":primary",
            projectId: ":primary::/repo/local",
            title: "Local WS",
            projectTitle: "LocalApp",
            rootPath: "/repo/local",
            activity: "active",
            statusLight: "running",
            selected: selectedWorkspaceKey === LOCAL_WS,
            hostLabel: "Local",
            waiting: true,
            unread: false,
            attention: false,
            archived: false,
            branch: "main",
            worktree: null,
            linkedWorktree: false,
          },
          {
            key: REMOTE_WS,
            hostKey: "remote-1",
            projectId: "remote-1::/repo/remote",
            title: "Remote WS",
            projectTitle: "RemoteApp",
            rootPath: "/repo/remote",
            activity: "idle",
            statusLight: "normal",
            selected: selectedWorkspaceKey === REMOTE_WS,
            hostLabel: "fedora-texas",
            waiting: false,
            unread: false,
            attention: false,
            archived: false,
            branch: "dev",
            worktree: null,
            linkedWorktree: false,
          },
        ]
      : [],
  };
}

const refreshLog = signal<string[]>([]);

const livePanelIds = () => {
  const panels = getOpenPanels();
  const first = panels.find((panel) => panel.kind === "offline-page")?.id ?? "";
  const second = panels.find((panel) => panel.kind === "retained-page")?.id ?? "";
  const browser = panels.find((panel) => panel.kind === "local-browser")?.id ?? "";
  return `${first}|${second}|${browser}`;
};

const livePanelMeta = () =>
  getOpenPanels()
    .map((p) => `${p.id}:${p.resourceKey}:${p.workspaceKey ?? ""}`)
    .join(",");

function recordRefresh(id: string) {
  refreshLog.update((prev) => [...prev, id]);
}

installBuiltinPlugins();
initAppStore(false);
registerPlugin(
  definePlugin({
    id: "connection-refresh-fixture",
    name: "Connection refresh fixture",
    panels: [
      {
        kind: "offline-page",
        title: "Offline Page",
        icon: "stack",
        slot: "tiling",
        mountMode: "inline",
        requiresBackend: true,
        render: () => <Text>Restored offline page</Text>,
        handleAction: (ctx, action) => {
          if (action === "refresh") {
            recordRefresh(ctx.instance().id);
            return true;
          }
          return false;
        },
      },
      {
        kind: "retained-page",
        title: "Retained Page",
        icon: "stack",
        slot: "tiling",
        mountMode: "retained",
        requiresBackend: true,
        render: () => <Text>Restored retained page</Text>,
        handleAction: (ctx, action) => {
          if (action === "refresh") {
            recordRefresh(ctx.instance().id);
            return true;
          }
          return false;
        },
      },
      {
        kind: "local-browser",
        title: "Local Browser",
        icon: "globe",
        slot: "tiling",
        mountMode: "inline",
        requiresBackend: false,
        render: () => <Text>Local browser content</Text>,
      },
    ],
  }),
);

function mountPage(workspaceKey: string, resourceKey = "offline:page") {
  resetFrameForWorkspace(workspaceKey);
  retirePanel("session-1");
  openPanel("offline-page", workspaceKey, "leaf-1", resourceKey);
  refreshLog.set([]);
}

function mountSplitRetainedAndInline(workspaceKey: string) {
  resetFrameForWorkspace(workspaceKey);
  retirePanel("session-1");
  openPanel("offline-page", workspaceKey, "leaf-1", "offline:split-a");
  splitLeaf("leaf-1", "horizontal", "retained-page", workspaceKey, "second", "retained:split-b");
  refreshLog.set([]);
}

function mountSplitWithLocalBrowser(workspaceKey: string) {
  resetFrameForWorkspace(workspaceKey);
  retirePanel("session-1");
  openPanel("offline-page", workspaceKey, "leaf-1", "offline:with-browser");
  splitLeaf("leaf-1", "horizontal", "local-browser", workspaceKey, "second", "browser:local");
  refreshLog.set([]);
}

function clearPage() {
  resetFrameForTest();
  retirePanel("session-1");
  refreshLog.set([]);
}

function setSnapshot(next: WorkspaceBridgeSnapshot) {
  setWorkspaceSnapshotForTest(next);
}

setSnapshot(BASE_SNAPSHOT);
mountPage(SAVED_WS);

function Harness() {
  return (
    <View class="flex-1 flex-col min-w-0 min-h-0">
      <View class="flex-1 flex-row min-w-0 min-h-0">
        <If when={!isCompactLayout()}>
          <Sidebar />
        </If>
        <SurfaceCanvas />
      </View>
      <View class="flex-row flex-wrap gap-1 p-1">
        <Text testID="fixture-panel-ids">{livePanelIds()}</Text>
        <Text testID="fixture-panel-meta">{livePanelMeta()}</Text>
        <Text testID="fixture-refresh-log">{refreshLog().join(",")}</Text>
        <BaseButton testID="fixture-set-connecting" onPress={() => setSnapshot({ ...BASE_SNAPSHOT })}>
          <Text>connecting</Text>
        </BaseButton>
        <BaseButton
          testID="fixture-set-syncing"
          onPress={() => setSnapshot({ ...BASE_SNAPSHOT, connected: true, linkPhase: "syncing", status: "observationUnavailable" })}
        >
          <Text>syncing</Text>
        </BaseButton>
        <BaseButton
          testID="fixture-set-reconnecting"
          onPress={() => setSnapshot({ ...BASE_SNAPSHOT, connected: false, linkPhase: "reconnecting", status: "reconnecting" })}
        >
          <Text>reconnecting</Text>
        </BaseButton>
        <BaseButton
          testID="fixture-set-disconnected"
          onPress={() => setSnapshot({ ...BASE_SNAPSHOT, connected: false, linkPhase: "disconnected", status: "selectWorkspace" })}
        >
          <Text>disconnected</Text>
        </BaseButton>
        <BaseButton
          testID="fixture-set-stale-host-offline"
          onPress={() => {
            setSnapshot({
              ...multiSnapshot(LOCAL_WS, true),
              connected: false,
              linkPhase: "disconnected",
              status: "selectWorkspace",
            });
            mountPage(LOCAL_WS, "offline:stale-host");
          }}
        >
          <Text>stale host offline</Text>
        </BaseButton>
        <BaseButton
          testID="fixture-set-connected"
          onPress={() => setSnapshot({ ...BASE_SNAPSHOT, connected: true, linkPhase: "connected", status: "observing" })}
        >
          <Text>connected</Text>
        </BaseButton>
        <BaseButton testID="fixture-clear-page" onPress={clearPage}>
          <Text>clear page</Text>
        </BaseButton>
        <BaseButton testID="fixture-mount-saved-page" onPress={() => mountPage(SAVED_WS)}>
          <Text>mount saved page</Text>
        </BaseButton>
        <BaseButton testID="fixture-mount-split-backend" onPress={() => mountSplitRetainedAndInline(SAVED_WS)}>
          <Text>split backend</Text>
        </BaseButton>
        <BaseButton testID="fixture-mount-split-browser" onPress={() => mountSplitWithLocalBrowser(SAVED_WS)}>
          <Text>split browser</Text>
        </BaseButton>
        <BaseButton testID="fixture-open-settings" onPress={() => openMainPage("settings")}>
          <Text>open settings</Text>
        </BaseButton>
        <BaseButton testID="fixture-close-settings" onPress={() => closeMainPage()}>
          <Text>close settings</Text>
        </BaseButton>
        <BaseButton testID="fixture-open-host-manager" onPress={() => openHostManagerDialog()}>
          <Text>open host manager</Text>
        </BaseButton>
        <BaseButton testID="fixture-close-host-manager" onPress={() => closeHostManagerDialog()}>
          <Text>close host manager</Text>
        </BaseButton>
        <BaseButton
          testID="fixture-set-multi-remote"
          onPress={() => {
            setSnapshot(multiSnapshot(REMOTE_WS, true));
            mountPage(REMOTE_WS, "offline:remote");
          }}
        >
          <Text>multi remote</Text>
        </BaseButton>
        <BaseButton
          testID="fixture-set-multi-remote-cold"
          onPress={() => {
            setSnapshot(multiSnapshot(REMOTE_WS, false));
            mountPage(REMOTE_WS, "offline:remote-cold");
          }}
        >
          <Text>multi remote cold</Text>
        </BaseButton>
        <BaseButton
          testID="fixture-set-multi-local"
          onPress={() => {
            setSnapshot(multiSnapshot(LOCAL_WS, true));
            mountPage(LOCAL_WS, "offline:local");
          }}
        >
          <Text>multi local</Text>
        </BaseButton>
        <BaseButton
          testID="fixture-set-mobile-no-hosts"
          onPress={() => {
            clearPage();
            setSnapshot({
              ...BASE_SNAPSHOT,
              connected: false,
              linkPhase: "disconnected",
              status: "noWorkspaces",
              hosts: [],
            });
          }}
        >
          <Text>mobile no hosts</Text>
        </BaseButton>
        <BaseButton
          testID="fixture-set-mobile-offline-host"
          onPress={() => {
            clearPage();
            setSnapshot({
              ...BASE_SNAPSHOT,
              connected: false,
              linkPhase: "disconnected",
              status: "noWorkspaces",
              hosts: [remoteHost],
            });
          }}
        >
          <Text>mobile offline host</Text>
        </BaseButton>
      </View>
    </View>
  );
}

mount(() => (
  <Window id="connection-refresh-fixture" title="Connection refresh fixture" defaultSize={{ width: 1180, height: 780 }}>
    <Harness />
  </Window>
));
