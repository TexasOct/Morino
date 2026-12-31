import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button as BaseButton } from "nsh/base";
import type { WorkspaceBridgeSnapshot } from "morino-client/native";
import { AddProjectModal } from "@/projects/AddProjectModal";
import { ArchiveModal } from "@/projects/ArchiveModal";
import { ProjectActionModal } from "@/projects/ProjectActionModal";
import { Sidebar } from "@/shell/sidebar/Sidebar";
import {
  applyPreferencesSnapshot,
  setWorkspaceSnapshotForTest,
  uiFontStack,
  uiTypeStyle,
} from "@/state";

const snapshot: WorkspaceBridgeSnapshot = {
  connected: true,
  linkPhase: "connected",
  status: "observing",
  serverHostname: "mac",
  selectedWorkspaceKey: "\"ws-local\"",
  error: null,
  hosts: [
    {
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
    },
    {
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
    },
  ],
  projects: [
    { id: ":primary::/repo/local", hostKey: ":primary", title: "LocalApp", archived: false, archivedWorkspaceCount: 0 },
    { id: "remote-1::/repo/remote", hostKey: "remote-1", title: "RemoteApp", archived: false, archivedWorkspaceCount: 0 },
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
      key: "\"ws-local\"",
      hostKey: ":primary",
      projectId: ":primary::/repo/local",
      title: "Local WS",
      projectTitle: "LocalApp",
      rootPath: "/repo/local",
      activity: "active",
      statusLight: "running",
      selected: true,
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
      key: "\"ws-remote\"",
      hostKey: "remote-1",
      projectId: "remote-1::/repo/remote",
      title: "Remote WS",
      projectTitle: "RemoteApp",
      rootPath: "/repo/remote",
      activity: "idle",
      statusLight: "normal",
      selected: false,
      hostLabel: "fedora-texas",
      waiting: false,
      unread: false,
      attention: false,
      archived: false,
      branch: "dev",
      worktree: null,
      linkedWorktree: false,
    },
  ],
};

setWorkspaceSnapshotForTest(snapshot);

const customApplied = signal(false);

function applyCustomFont() {
  customApplied.set(true);
  applyPreferencesSnapshot({
    appearance: "light",
    settingsShortcut: "cmd+,",
    sidebarShortcut: "cmd+b",
    inspectorShortcut: "cmd+shift+i",
    saveShortcut: "cmd+s",
    preset: "original",
    themeIntensity: 5,
    locale: "en-US",
    materialEnabled: false,
    materialIntensity: 72,
    uiFontFamily: "Inter",
    uiFontStack: "Inter, system-ui",
    uiFontScale: 16 / 14,
    uiFontSize: 16,
    terminalFontFamily: "Hack Nerd Font Mono",
    terminalFontStack: "\"Hack Nerd Font Mono\", monospace",
    terminalFontSize: 12,
    fileFontFamily: "Hack Nerd Font Mono",
    fileFontStack: "\"Hack Nerd Font Mono\", monospace",
    fileFontSize: 12,
    lineHeightScale: 1.2,
    syntaxLight: "",
    syntaxDark: "",
  });
}

mount(() => (
  <Window id="sidebar-harness" title="Sidebar harness" defaultSize={{ width: 900, height: 700 }}>
    <View class="flex-1 flex-row bg-shell">
      <Sidebar />
      <View class="flex-1 flex-col gap-2 p-4">
        <BaseButton testID="apply-custom-font" onPress={applyCustomFont}>
          <Text>Apply Font</Text>
        </BaseButton>
        <Text testID="ui-font-stack">{uiFontStack()}</Text>
        <Text testID="ui-ws-size">{String(Math.round(Number(uiTypeStyle("workspace").fontSize) * 100) / 100)}</Text>
        <Text testID="custom-applied">{String(customApplied())}</Text>
      </View>
      <AddProjectModal />
      <ProjectActionModal />
      <ArchiveModal />
    </View>
  </Window>
));
