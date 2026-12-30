import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { ShellModals } from "@/shell/ShellModals";
import { FrameworkFeedback } from "@/surface/close/feedback";
import { openArchivesDialog } from "@/state/dialogs";
import { setWorkspaceSnapshotForTest } from "@/state";
import { bindCommands } from "@/host/commands";

setWorkspaceSnapshotForTest({
  connected: true,
  linkPhase: "connected",
  status: "observing",
  serverHostname: "mini-texas",
  selectedWorkspaceKey: null,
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
      pairedDeviceCount: 0,
      hostIndex: 0,
      isLocal: true,
      isAttached: false,
      canEditHostName: true,
    },
    {
      key: "remote",
      label: "Remote",
      primary: false,
      connected: false,
      connecting: false,
      hostname: "remote-host",
      error: null,
      phase: "disconnected",
      endpointKind: "pairedTls",
      endpointAddress: "10.0.0.2:47879",
      canManageHost: true,
      canManagePairing: true,
      reconnectActive: false,
      pairedDeviceCount: 0,
      hostIndex: 1,
      isLocal: false,
      isAttached: false,
      canEditHostName: false,
    },
  ],
  projects: [],
  archivedProjects: [],
  archiveLoading: false,
  archiveError: null,
  archiveChips: [],
  archiveEntries: [],
  routeSyncSeq: 0,
  archivedWorkspaces: [
    {
      key: "ws-online",
      hostKey: ":primary",
      projectId: "p1",
      title: "Online workspace",
      projectTitle: "Alpha",
      rootPath: "/repo/a",
      activity: "idle",
      statusLight: "normal",
      selected: false,
      hostLabel: "This Mac",
      waiting: false,
      unread: false,
      attention: false,
      archived: true,
      branch: "main",
      worktree: null,
      linkedWorktree: false,
    },
    {
      key: "ws-offline",
      hostKey: "remote",
      projectId: "p2",
      title: "Offline workspace",
      projectTitle: "Beta",
      rootPath: "/repo/b",
      activity: "idle",
      statusLight: "normal",
      selected: false,
      hostLabel: "Remote",
      waiting: false,
      unread: false,
      attention: false,
      archived: true,
      branch: "dev",
      worktree: null,
      linkedWorktree: false,
    },
  ],
  workspaces: [],
});
openArchivesDialog();

function Harness() {
  bindCommands();
  return (
    <View class="flex-1 bg-shell">
      <ShellModals />
      <FrameworkFeedback />
    </View>
  );
}

mount(() => (
  <Window id="archive-harness" title="Archive harness" defaultSize={{ width: 1180, height: 780 }}>
    <Harness />
  </Window>
));
