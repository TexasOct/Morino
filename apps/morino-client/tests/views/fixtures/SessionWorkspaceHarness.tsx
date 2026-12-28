import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { Sidebar } from "@/shell/sidebar/Sidebar";
import { SurfaceCanvas } from "@/surface/views/SurfaceCanvas";
import { bindWorkspaceLayout } from "@/surface/layoutPersistence";
import { installBuiltinPlugins } from "@/plugins/catalog";
import { initAppStore, setWorkspaceSnapshotForTest } from "@/state";

installBuiltinPlugins();
initAppStore(false);
setWorkspaceSnapshotForTest({
  connected: true,
  linkPhase: "connected",
  status: "observing",
  serverHostname: "test-host",
  selectedWorkspaceKey: "ws-a",
  error: null,
  hosts: [],
  projects: [
    { id: "project-a", hostKey: ":primary", title: "Alpha", archived: false, archivedWorkspaceCount: 0 },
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
      projectId: "project-a",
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

function Harness() {
  bindWorkspaceLayout();
  return (
    <View class="flex-1 flex-row min-w-0 min-h-0">
      <Sidebar />
      <SurfaceCanvas />
    </View>
  );
}

mount(() => (
  <Window id="session-workspace" title="Session workspace" defaultSize={{ width: 1180, height: 780 }}>
    <Harness />
  </Window>
));
