import { mount, View } from "nsh";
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
    },
    {
      key: "prof-fedora",
      label: "fedora-texas",
      primary: false,
      connected: true,
      connecting: false,
      hostname: "fedora-texas",
      error: null,
      phase: "connected",
      endpointKind: "pairedTls",
      endpointAddress: "100.64.0.2:7777",
      canManageHost: true,
      canManagePairing: true,
      reconnectActive: false,
      pairedDeviceCount: 1,
      hostIndex: 1,
      isLocal: false,
      isAttached: false,
      canEditHostName: true,
      latencyMs: 12.4,
      appVersion: "0.2.0",
      updateChannel: "nightly",
    },
  ],
  projects: [],
  archivedProjects: [],
  archivedWorkspaces: [],
  archiveLoading: false,
  archiveError: null,
  archiveChips: [],
  archiveEntries: [],
  routeSyncSeq: 0,
  workspaces: [],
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

mount(() => <Harness />);
