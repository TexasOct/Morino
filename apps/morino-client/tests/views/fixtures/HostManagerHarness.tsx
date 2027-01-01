import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { HostManager } from "@/hosts/HostManager";
import { FrameworkFeedback } from "@/surface/close/feedback";
import { bindCommands } from "@/host/commands";
import { openHostManagerDialog } from "@/state/dialogs";
import { setWorkspaceSnapshotForTest } from "@/state";

setWorkspaceSnapshotForTest({
  connected: true,
  linkPhase: "connected",
  status: "observing",
  serverHostname: "mini-texas",
  selectedWorkspaceKey: "ws-a",
  error: null,
  hosts: [
    {
      key: ":primary",
      label: "This Mac",
      primary: true,
      connected: true,
      connecting: false,
      hostname: "mini-texas",
      error: null,
      phase: "connected",
      endpointKind: "local",
      endpointAddress: "/tmp/daemon.sock",
      canManageHost: true,
      canManagePairing: true,
      reconnectActive: false,
      pairedDeviceCount: 1,
      hostIndex: 0,
      isLocal: true,
      isAttached: false,
      canEditHostName: true,
      latencyMs: 1.4,
      appVersion: "0.2.0",
      updateChannel: "stable",
      installMode: "standalone_supervised",
    },
  ],
  projects: [
    { id: ":primary::/repo/a", hostKey: ":primary", title: "Alpha", archived: false, archivedWorkspaceCount: 0 },
  ],
  archivedProjects: [],
  archivedWorkspaces: [],
  archiveLoading: false,
  archiveError: null,
  archiveChips: [],
  archiveEntries: [],
  routeSyncSeq: 0,
  workspaces: [
    {
      key: "ws-a",
      hostKey: ":primary",
      projectId: ":primary::/repo/a",
      title: "Main",
      projectTitle: "Alpha",
      rootPath: "/repo/a",
      activity: "active",
      statusLight: "running",
      selected: true,
      hostLabel: "This Mac",
      waiting: false,
      unread: false,
      attention: false,
      archived: false,
      branch: "main",
      worktree: null,
      linkedWorktree: false,
    },
  ],
});
openHostManagerDialog();

function Harness() {
  bindCommands();
  return (
    <View class="flex-1 bg-shell">
      <HostManager />
      <FrameworkFeedback />
    </View>
  );
}

mount(() => (
  <Window id="host-manager-harness" title="Host manager harness" defaultSize={{ width: 1180, height: 780 }}>
    <Harness />
  </Window>
));
