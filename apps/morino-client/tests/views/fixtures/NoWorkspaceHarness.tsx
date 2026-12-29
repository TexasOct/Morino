import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { ProjectActionModal } from "@/projects/ProjectActionModal";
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
  selectedWorkspaceKey: null,
  error: null,
  hosts: [],
  projects: [
    { id: "project-a", hostKey: ":primary", title: "OneHOT", archived: false, archivedWorkspaceCount: 0 },
  ],
  archivedProjects: [],
  archivedWorkspaces: [],
  archiveLoading: false,
  archiveError: null,
  archiveChips: [],
  archiveEntries: [],
  routeSyncSeq: 0,
  workspaces: [],
});

function Harness() {
  bindWorkspaceLayout();
  return (
    <View class="flex-1 flex-row min-w-0 min-h-0">
      <Sidebar />
      <SurfaceCanvas />
      <ProjectActionModal />
    </View>
  );
}

mount(() => (
  <Window id="no-workspace" title="No workspace" defaultSize={{ width: 1180, height: 780 }}>
    <Harness />
  </Window>
));
