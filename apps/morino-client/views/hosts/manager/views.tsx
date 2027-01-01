import { MorinoHosts, MorinoRuntime } from "morino-client/native";
import { dispatch } from "@/host/actions";
import {
  AgentsHubSubpage,
  AgentPresetDetailSubpage,
  SessionAgentDetailSubpage,
  TerminalAgentDetailSubpage,
} from "@/hosts/HostAgentsSubpage";
import { HostDetails } from "@/hosts/HostDetails";
import {
  AddTransportDialogBody,
  EditProfileDialogBody,
  PairClientDialogBody,
  PairHostDialogBody,
  RemoveProfileDialogBody,
  RenameDialogBody,
  TailscaleAuthDialogBody,
  UpgradeHostDialogBody,
} from "@/hosts/HostSubdialogs";
import {
  DevicesSubpage,
  DirectConfigSubpage,
  ProjectsSubpage,
  TransportEntrySubpage,
  TransportsSubpage,
} from "@/hosts/HostSubpages";
import { findHostForTarget, type HostPage } from "@/hosts/model";
import { t, workspace } from "@/state";
import { openAddProjectDialog } from "@/state/dialogs";
import {
  beginHostPairing,
  cancelActivePairing,
  closeAll,
  dismissSubdialog,
  handleApplyUpdate,
  handleArchiveProject,
  handleCheckUpdate,
  handleConnect,
  handleDeletePreset,
  handleDeleteProfile,
  handleDeleteSessionAgent,
  handleDeleteTerminalAgent,
  handleDirectSet,
  handleMovePriority,
  handleProbeLatency,
  handleProbeSessionAgent,
  handleProbeTerminalAgent,
  handleRenameSubmit,
  handleReorderTerminalAgent,
  handleSaveHostEdit,
  handleSavePreset,
  handleSaveSessionAgent,
  handleSaveTerminalAgent,
  handleSetUpdateChannel,
  handleToggleTerminalAgent,
  handleTransportRemove,
  handleTransportUpdate,
  handleTransportUpsert,
  handleUpdateNaming,
  refreshAgents,
  refreshPairingStatus,
  refreshTransports,
} from "./actions";
import {
  agentSaving,
  agentsError,
  agentsTab,
  busy,
  clientDeviceName,
  clientPairing,
  currentAgents,
  currentDevices,
  currentHostSummary,
  currentTransports,
  currentUpdate,
  error,
  hostDisplayName,
  hostKeyFor,
  localColor,
  page,
  pairingPending,
  pairingRemaining,
  pairingSession,
  pairingTotal,
  probingLatency,
  profiles,
  showArchived,
  subpageTarget,
  transportError,
  transportSaving,
} from "./state";

export function renderMainContent() {
  const p = page();
  if (p.kind === "devices") {
    return (
      <DevicesSubpage
        snapshot={workspace}
        target={subpageTarget}
        devices={currentDevices}
        blocked={busy}
        onPair={(tgt, returnTo) => void beginHostPairing(tgt, returnTo)}
        onRevoke={(deviceId) => {
          const key = hostKeyFor(subpageTarget());
          if (!key) return;
          void MorinoHosts.pairingRevoke(key, deviceId).then((ok) => {
            if (ok) {
              void dispatch({ type: "ShowToast", message: t("navigator-pair-device-revoked"), level: "info" });
              void refreshPairingStatus(subpageTarget());
            }
          });
        }}
      />
    );
  }
  if (p.kind === "agents") {
    return (
      <AgentsHubSubpage
        snapshot={currentAgents}
        host={currentHostSummary}
        tab={agentsTab}
        setTab={(next) => agentsTab.set(next)}
        blocked={() => busy() || agentSaving()}
        saving={agentSaving}
        error={agentsError}
        onAddSessionAgent={() => {
          agentsError.set(null);
          agentsTab.set("session");
          page.set({ kind: "sessionAgentDetail", target: p.target, agentId: null });
        }}
        onOpenSessionAgent={(id) => {
          agentsError.set(null);
          agentsTab.set("session");
          page.set({ kind: "sessionAgentDetail", target: p.target, agentId: id });
        }}
        onAddPreset={() => {
          agentsError.set(null);
          agentsTab.set("presets");
          page.set({ kind: "presetDetail", target: p.target, presetId: null });
        }}
        onOpenPreset={(id) => {
          agentsError.set(null);
          agentsTab.set("presets");
          page.set({ kind: "presetDetail", target: p.target, presetId: id });
        }}
        onAddTerminalAgent={() => {
          agentsError.set(null);
          agentsTab.set("terminal");
          page.set({ kind: "terminalAgentDetail", target: p.target, agentId: null });
        }}
        onOpenTerminalAgent={(id) => {
          agentsError.set(null);
          agentsTab.set("terminal");
          page.set({ kind: "terminalAgentDetail", target: p.target, agentId: id });
        }}
        onToggleTerminalAgent={(agent, enabled) =>
          void handleToggleTerminalAgent(p.target, agent, enabled)
        }
        onReorderTerminalAgent={(agent, direction) =>
          void handleReorderTerminalAgent(p.target, agent, direction)
        }
        onUpdateNaming={(enabled, source) => void handleUpdateNaming(p.target, enabled, source)}
      />
    );
  }
  if (p.kind === "sessionAgentDetail") {
    return (
      <SessionAgentDetailSubpage
        snapshot={currentAgents}
        agentId={() => p.agentId}
        saving={agentSaving}
        error={agentsError}
        onSave={(agent) => void handleSaveSessionAgent(p.target, agent)}
        onDelete={(id) => void handleDeleteSessionAgent(p.target, id)}
        onProbe={(id) => void handleProbeSessionAgent(p.target, id)}
      />
    );
  }
  if (p.kind === "presetDetail") {
    return (
      <AgentPresetDetailSubpage
        snapshot={currentAgents}
        presetId={() => p.presetId}
        saving={agentSaving}
        error={agentsError}
        onSave={(preset) => void handleSavePreset(p.target, preset)}
        onDelete={(id) => void handleDeletePreset(p.target, id)}
      />
    );
  }
  if (p.kind === "terminalAgentDetail") {
    return (
      <TerminalAgentDetailSubpage
        snapshot={currentAgents}
        agentId={() => p.agentId}
        saving={agentSaving}
        error={agentsError}
        onSave={(agent) => void handleSaveTerminalAgent(p.target, agent)}
        onDelete={(id) => void handleDeleteTerminalAgent(p.target, id)}
        onProbe={(id) => void handleProbeTerminalAgent(p.target, id)}
      />
    );
  }
  if (p.kind === "projects") {
    return (
      <ProjectsSubpage
        snapshot={workspace}
        target={subpageTarget}
        showArchived={showArchived}
        setShowArchived={(next) => showArchived.set(next)}
        blocked={busy}
        onAddProject={() => {
          const hostKey = hostKeyFor(subpageTarget());
          closeAll();
          openAddProjectDialog(hostKey);
        }}
        onRenameProject={(tgt, project) => {
          error.set(null);
          page.set({ kind: "name", target: tgt, projectId: project.id, currentName: project.title });
        }}
        onArchiveProject={(tgt, project, archived) => void handleArchiveProject(tgt, project, archived)}
      />
    );
  }
  if (p.kind === "host_transports") {
    return (
      <TransportsSubpage
        snapshot={currentTransports}
        host={currentHostSummary}
        blocked={() => busy() || transportSaving()}
        error={transportError}
        onAddChannel={() => {
          error.set(null);
          page.set({ kind: "addTransport", target: subpageTarget() });
        }}
        onOpenDirect={() => {
          transportError.set(null);
          page.set({ kind: "direct_config", target: subpageTarget() });
        }}
        onOpenEntry={(endpointId) => {
          transportError.set(null);
          page.set({ kind: "transport_entry", target: subpageTarget(), endpointId });
        }}
        onToggleDirect={(enabled) => void handleDirectSet(subpageTarget(), { enabled })}
        onToggleEntry={(entry, enabled) =>
          void handleTransportUpdate(subpageTarget(), { endpointId: entry.id, enabled })
        }
      />
    );
  }
  if (p.kind === "direct_config") {
    return (
      <DirectConfigSubpage
        hostKey={() => hostKeyFor(subpageTarget()) ?? ""}
        snapshot={currentTransports}
        saving={transportSaving}
        error={transportError}
        onToggleDirect={(enabled) => void handleDirectSet(subpageTarget(), { enabled })}
        onSaveAdvertise={(hosts) => void handleDirectSet(subpageTarget(), { advertiseHosts: hosts })}
      />
    );
  }
  if (p.kind === "transport_entry") {
    return (
      <TransportEntrySubpage
        snapshot={currentTransports}
        host={currentHostSummary}
        endpointId={() => p.endpointId}
        saving={transportSaving}
        error={transportError}
        onUpdateEntry={(payload) => void handleTransportUpdate(subpageTarget(), payload)}
        onMovePriority={(entry, dir) => void handleMovePriority(subpageTarget(), entry, dir)}
        onDeleteEntry={(endpointId) => void handleTransportRemove(subpageTarget(), endpointId)}
        onOpenTailscaleAuth={(scope, authUrl) => {
          page.set({ kind: "tailscaleAuth", target: subpageTarget(), scope, authUrl });
        }}
      />
    );
  }
  return (
    <HostDetails
      snapshot={workspace}
      target={subpageTarget}
      profiles={profiles}
      update={currentUpdate}
      probingLatency={probingLatency}
      onProbeLatency={handleProbeLatency}
      blocked={busy}
      onPair={(tgt, returnTo) => void beginHostPairing(tgt, returnTo)}
      onOpenTransports={(tgt) => {
        transportError.set(null);
        void refreshTransports(tgt);
        page.set({ kind: "host_transports", target: tgt });
      }}
      onOpenDevices={(tgt) => {
        void refreshPairingStatus(tgt);
        page.set({ kind: "devices", target: tgt });
      }}
      onOpenProjects={(tgt) => {
        showArchived.set(false);
        page.set({ kind: "projects", target: tgt });
      }}
      onOpenAgents={(tgt) => {
        agentsError.set(null);
        agentsTab.set("session");
        void refreshAgents(tgt);
        page.set({ kind: "agents", target: tgt });
      }}
      onCheckUpdate={(tgt) => void handleCheckUpdate(tgt)}
      onSetUpdateChannel={(tgt, channel) => void handleSetUpdateChannel(tgt, channel)}
      onOpenUpgrade={(tgt, targetVersion) => {
        error.set(null);
        page.set({ kind: "upgradeHost", target: tgt, targetVersion });
      }}
      onConnect={handleConnect}
      onEditHost={(tgt, prof) => {
        error.set(null);
        page.set({ kind: "edit", target: tgt, profile: prof });
      }}
      onRemoveProfile={(prof) => {
        error.set(null);
        page.set({ kind: "remove", profile: prof });
      }}
    />
  );
}

export function renderSubdialogContent(p: HostPage) {
  if (p.kind === "pairHost") {
    return (
      <PairHostDialogBody
        session={pairingSession}
        pending={pairingPending}
        transports={currentTransports}
        remainingSecs={pairingRemaining}
        totalSecs={pairingTotal}
        error={error}
        busy={busy}
        onAddRelay={() => {
          cancelActivePairing();
          error.set(null);
          page.set({ kind: "addTransport", target: p.target, returnToPair: true });
        }}
        onRegenerate={() => void beginHostPairing(p.target, p.returnTo)}
        onCopyLink={() => {
          const uri = pairingSession()?.pairUri;
          if (uri) {
            MorinoRuntime.copyText(uri);
            void dispatch({ type: "ShowToast", message: t("navigator-pair-link-copied"), level: "info" });
          }
        }}
        onDecide={(reqId, approve) => {
          const key = hostKeyFor(p.target);
          if (!key) return;
          busy.set(true);
          void MorinoHosts.pairingDecide(key, reqId, approve)
            .then(() => refreshPairingStatus(p.target))
            .finally(() => busy.set(false));
        }}
      />
    );
  }
  if (p.kind === "pairClient") {
    return (
      <PairClientDialogBody
        state={clientPairing}
        deviceName={clientDeviceName}
        setDeviceName={(v) => clientDeviceName.set(v)}
        onSubmitCode={(pin, code) => {
          try {
            const res = JSON.parse(
              MorinoHosts.clientPairingSubmitCode(pin, code, clientDeviceName()),
            ) as { ok?: boolean; error?: string };
            if (!res.ok && res.error) {
              clientPairing.set({ ...clientPairing(), error: res.error });
            }
          } catch {
            clientPairing.set({ ...clientPairing(), error: t("navigator-pair-unavailable") });
          }
        }}
        onSubmitLink={(uri, remoteAddr) => {
          try {
            const res = JSON.parse(
              MorinoHosts.clientPairingSubmitLink(uri, remoteAddr, clientDeviceName()),
            ) as { ok?: boolean; error?: string };
            if (!res.ok && res.error) {
              clientPairing.set({ ...clientPairing(), error: res.error });
            }
          } catch {
            clientPairing.set({ ...clientPairing(), error: t("navigator-pair-unavailable") });
          }
        }}
        onCancel={dismissSubdialog}
      />
    );
  }
  if (p.kind === "addTransport") {
    return (
      <AddTransportDialogBody
        existing={() => currentTransports()?.transports ?? []}
        busy={transportSaving}
        error={error}
        onSubmit={(payload) => void handleTransportUpsert(p.target, {
          label: payload.label,
          enabled: true,
          standbyPolicy: { mode: "auto" },
          config: payload.config,
        }, p.returnToPair)}
        onCancel={dismissSubdialog}
      />
    );
  }
  if (p.kind === "tailscaleAuth") {
    return (
      <TailscaleAuthDialogBody
        authUrl={p.authUrl}
        onCancel={dismissSubdialog}
      />
    );
  }
  if (p.kind === "edit") {
    const host = findHostForTarget(workspace(), p.target);
    const isLocal = p.profile === null;
    return (
      <EditProfileDialogBody
        initialName={p.profile ? p.profile.label : hostDisplayName(p.target)}
        initialColor={p.profile ? p.profile.color : (localColor() ?? host?.color ?? "preset:green")}
        canEditName={isLocal ? host?.canEditHostName === true : true}
        busy={busy}
        error={error}
        onSave={(nextName, nextColor) => void handleSaveHostEdit(p.target, p.profile, nextName, nextColor)}
        onCancel={dismissSubdialog}
      />
    );
  }
  if (p.kind === "remove") {
    return (
      <RemoveProfileDialogBody
        profile={p.profile}
        busy={busy}
        error={error}
        onConfirm={() => void handleDeleteProfile(p.profile)}
        onCancel={dismissSubdialog}
      />
    );
  }
  if (p.kind === "upgradeHost") {
    const host = findHostForTarget(workspace(), p.target);
    const upd = currentUpdate();
    return (
      <UpgradeHostDialogBody
        hostName={hostDisplayName(p.target)}
        currentVersion={upd?.currentVersion || host?.appVersion || ""}
        targetVersion={p.targetVersion}
        channel={upd?.channel || host?.updateChannel || "stable"}
        installMode={upd?.installMode || host?.installMode || "external"}
        canUpgrade={upd?.canUpgrade ?? host?.canUpgrade === true}
        isRemote={p.target.kind === "remote"}
        busy={busy}
        error={error}
        onConfirm={() => void handleApplyUpdate(p.target, p.targetVersion)}
        onCancel={dismissSubdialog}
      />
    );
  }
  if (p.kind === "name") {
    return (
      <RenameDialogBody
        isProject={p.projectId !== null}
        initialValue={p.currentName}
        busy={busy}
        error={error}
        onSave={(nextName) => void handleRenameSubmit(p.target, p.projectId, nextName)}
        onCancel={dismissSubdialog}
      />
    );
  }
  return null;
}
