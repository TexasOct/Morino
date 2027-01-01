import { type Accessor } from "nsh";
import { MorinoHosts, type ProjectSummary } from "morino-client/native";
import { dispatch } from "@/host/actions";
import {
  agentPresetToWire,
  findHostForTarget,
  isSubdialogPage,
  namingUpdateToWire,
  parseClientPairingSnapshot,
  parseHostAgentsEnvelope,
  parseHostUpdateEnvelope,
  parsePairingEnvelope,
  parseProfileCatalog,
  parseTransportsEnvelope,
  parseTransportUpsertEnvelope,
  sessionAgentToWire,
  terminalAgentToWire,
  type AgentPreset,
  type HostAgentsSnapshot,
  type HostTarget,
  type HostTransportEntryStatus,
  type HostTransportsSnapshot,
  type NamingSource,
  type PairReturn,
  type ProfileEntry,
  type SessionAgentConfig,
  type TerminalAgentConfig,
} from "@/hosts/model";
import { isCompactLayout, t, workspace } from "@/state";
import {
  closeHostManagerDialog,
  hostManagerOpen,
  registerHostManagerEscapeHandler,
} from "@/state/dialogs";
import {
  agentsByHost,
  agentSaving,
  agentsError,
  agentsTab,
  bumpAgentProbeRetryCount,
  busy,
  clearAgentProbeRetry,
  clientDeviceName,
  clientPairing,
  error,
  getAgentProbeRetryCount,
  hasUnknownAgentProbe,
  hostDisplayName,
  hostKeyFor,
  isHostAgentsSubscribed,
  isOnAgentsPage,
  liveHostAgentsSync,
  localColor,
  nextSeq,
  page,
  pairingPending,
  pairingRemaining,
  pairingSession,
  pairingTarget,
  pairingTotal,
  probingLatency,
  profileRevision,
  profiles,
  replaceLatencySpinTimer,
  reqSeq,
  resetAgentProbeRetryCount,
  selectedTarget,
  setAgentProbeRetryTimer,
  setHostAgents,
  setHostAgentsSubscribed,
  setHostDevices,
  setHostTransports,
  setHostUpdate,
  showArchived,
  stopTimers,
  subpageTarget,
  transportError,
  transportsByHost,
  transportSaving,
  updateByHost,
} from "./state";

function scheduleAgentProbeFollowUp(target: HostTarget, snapshot: HostAgentsSnapshot) {
  if (!hasUnknownAgentProbe(snapshot)) {
    clearAgentProbeRetry();
    resetAgentProbeRetryCount();
    return;
  }
  if (!isOnAgentsPage(page()) || getAgentProbeRetryCount() >= 4) return;
  clearAgentProbeRetry();
  bumpAgentProbeRetryCount();
  setAgentProbeRetryTimer(
    setTimeout(() => {
      setAgentProbeRetryTimer(null);
      if (!isOnAgentsPage(page())) return;
      void refreshAgents(target, true);
    }, 600),
  );
}

export function probeLatency() {
  try {
    MorinoHosts.probeLatency();
  } catch {
    // Ignore in offline/test harnesses.
  }
}

export function handleProbeLatency() {
  probeLatency();
  probingLatency.set(true);
  replaceLatencySpinTimer(
    setTimeout(() => {
      probingLatency.set(false);
      replaceLatencySpinTimer(null);
    }, 350),
  );
}

export async function loadProfiles() {
  const seq = nextSeq("profiles");
  try {
    const parsed = parseProfileCatalog(await MorinoHosts.loadProfiles());
    if (reqSeq.get("profiles") !== seq) return;
    if (parsed.ok) {
      profileRevision.set(parsed.revision);
      localColor.set(parsed.localColor);
      profiles.set(parsed.profiles);
      error.set(null);
    } else {
      profiles.set(null);
    }
  } catch {
    if (reqSeq.get("profiles") === seq) profiles.set(null);
  }
}

export async function refreshTransports(target: HostTarget) {
  const key = hostKeyFor(target);
  if (!key) return;
  const host = findHostForTarget(workspace(), target);
  if (!host?.connected || !host.canManagePairing) return;
  const seq = nextSeq(`transports:${key}`);
  try {
    const parsed = parseTransportsEnvelope(await MorinoHosts.transportsGet(key));
    if (reqSeq.get(`transports:${key}`) !== seq) return;
    if (parsed.ok && parsed.transports) {
      setHostTransports(key, parsed.transports);
      transportError.set(null);
    } else if (parsed.error) {
      transportError.set(parsed.error);
    }
  } catch {
    // Keep cached snapshot.
  }
}

export async function refreshPairingStatus(target: HostTarget) {
  const key = hostKeyFor(target);
  if (!key) return;
  const host = findHostForTarget(workspace(), target);
  if (!host?.connected || !host.canManagePairing) return;
  const seq = nextSeq(`pairing:${key}`);
  try {
    const parsed = parsePairingEnvelope(await MorinoHosts.pairingStatus(key));
    if (reqSeq.get(`pairing:${key}`) !== seq) return;
    if (parsed.ok && parsed.status) {
      setHostDevices(key, parsed.status.devices);
      pairingPending.set(parsed.status.pending);
      if (parsed.status.active) {
        pairingSession.set(parsed.status.active);
        pairingRemaining.set(parsed.status.active.expiresInSecs);
        if (pairingTotal() < parsed.status.active.expiresInSecs) {
          pairingTotal.set(Math.max(1, parsed.status.active.expiresInSecs));
        }
      }
    }
  } catch {
    // Keep cached snapshot.
  }
}

export function hydrateCachedAgents(target: HostTarget): boolean {
  const key = hostKeyFor(target);
  if (!key) return false;
  try {
    const raw = (MorinoHosts as { hostAgentsCached?: (key: string) => string }).hostAgentsCached?.(key);
    if (typeof raw !== "string") return false;
    const parsed = parseHostAgentsEnvelope(raw);
    if (parsed.ok && parsed.agents) {
      setHostAgents(key, parsed.agents);
      agentsError.set(null);
      return true;
    }
  } catch {
    // Ignore when the native bridge is mocked without cached agent access.
  }
  return false;
}

export function ensureHostAgentsSubscription() {
  if (isHostAgentsSubscribed()) return;
  setHostAgentsSubscribed(true);
  try {
    const maybePromise = (
      MorinoHosts as { subscribeHostAgents?: () => Promise<Accessor<{ revision: number }>> }
    ).subscribeHostAgents?.();
    if (!maybePromise || typeof maybePromise.then !== "function") return;
    maybePromise
      .then((accessor) => {
        if (typeof accessor === "function") {
          liveHostAgentsSync.set(accessor);
        }
      })
      .catch(() => {
        setHostAgentsSubscribed(false);
      });
  } catch {
    setHostAgentsSubscribed(false);
  }
}

export async function refreshAgents(target: HostTarget, isFollowUp = false) {
  const key = hostKeyFor(target);
  if (!key) return;
  const host = findHostForTarget(workspace(), target);
  if (!host?.connected) return;
  if (!isFollowUp) {
    clearAgentProbeRetry();
    resetAgentProbeRetryCount();
  }
  const seq = nextSeq(`agents:${key}`);
  try {
    const parsed = parseHostAgentsEnvelope(await MorinoHosts.hostAgentsGet(key));
    if (reqSeq.get(`agents:${key}`) !== seq) return;
    if (parsed.ok && parsed.agents) {
      setHostAgents(key, parsed.agents);
      agentsError.set(null);
      scheduleAgentProbeFollowUp(target, parsed.agents);
    } else if (parsed.error) {
      agentsError.set(parsed.error);
    }
  } catch {
    // Keep cached snapshot.
  }
}

async function mutateHostAgents(
  target: HostTarget,
  invoke: (key: string) => Promise<string>,
): Promise<boolean> {
  const key = hostKeyFor(target);
  if (!key) return false;
  agentSaving.set(true);
  agentsError.set(null);
  try {
    const parsed = parseHostAgentsEnvelope(await invoke(key));
    if (parsed.ok && parsed.agents) {
      setHostAgents(key, parsed.agents);
      resetAgentProbeRetryCount();
      scheduleAgentProbeFollowUp(target, parsed.agents);
      return true;
    }
    agentsError.set(parsed.error ?? t("navigator-agents-unavailable"));
    return false;
  } catch {
    agentsError.set(t("navigator-agents-unavailable"));
    return false;
  } finally {
    agentSaving.set(false);
  }
}

export async function refreshUpdateStatus(target: HostTarget) {
  const key = hostKeyFor(target);
  if (!key) return;
  const host = findHostForTarget(workspace(), target);
  if (!host?.connected) return;
  const seq = nextSeq(`update:${key}`);
  try {
    const parsed = parseHostUpdateEnvelope(await MorinoHosts.hostUpdateStatus(key));
    if (reqSeq.get(`update:${key}`) !== seq) return;
    if (parsed.ok && parsed.update) {
      setHostUpdate(key, parsed.update);
    }
  } catch {
    // Keep cached snapshot.
  }
}

export async function handleCheckUpdate(target: HostTarget) {
  const key = hostKeyFor(target);
  if (!key) return;
  const prev = updateByHost()[key];
  if (prev) {
    setHostUpdate(key, { ...prev, state: { state: "checking" } });
  }
  try {
    const parsed = parseHostUpdateEnvelope(await MorinoHosts.hostUpdateCheck(key));
    if (parsed.ok && parsed.update) {
      setHostUpdate(key, parsed.update);
      if (parsed.update.state.state === "up_to_date") {
        void dispatch({ type: "ShowToast", message: t("navigator-host-update-up-to-date"), level: "info" });
      }
    } else if (parsed.error) {
      void dispatch({ type: "ShowToast", message: parsed.error, level: "error" });
    }
  } catch {
    void dispatch({ type: "ShowToast", message: t("navigator-host-update-failed"), level: "error" });
  }
}

export async function handleSetUpdateChannel(target: HostTarget, channel: string) {
  const key = hostKeyFor(target);
  if (!key) return;
  const prev = updateByHost()[key];
  if (prev) {
    setHostUpdate(key, { ...prev, channel, state: { state: "checking" } });
  }
  try {
    const parsed = parseHostUpdateEnvelope(await MorinoHosts.hostUpdateSetChannel(key, channel));
    if (parsed.ok && parsed.update) {
      setHostUpdate(key, parsed.update);
    } else {
      if (prev) setHostUpdate(key, prev);
      if (parsed.error) {
        void dispatch({ type: "ShowToast", message: parsed.error, level: "error" });
      }
    }
  } catch {
    if (prev) setHostUpdate(key, prev);
    void dispatch({ type: "ShowToast", message: t("navigator-host-update-failed"), level: "error" });
  }
}

export async function handleApplyUpdate(target: HostTarget, targetVersion: string) {
  const key = hostKeyFor(target);
  if (!key) return;
  busy.set(true);
  error.set(null);
  try {
    const parsed = parseHostUpdateEnvelope(await MorinoHosts.hostUpdateApply(key, targetVersion));
    if (parsed.ok && parsed.update) {
      setHostUpdate(key, parsed.update);
      dismissSubdialog();
    } else {
      error.set(parsed.error ?? t("navigator-host-update-failed"));
    }
  } catch {
    error.set(t("navigator-host-update-failed"));
  } finally {
    busy.set(false);
  }
}

export async function handleDirectSet(target: HostTarget, payload: { enabled?: boolean; advertiseHosts?: string[] }) {
  const key = hostKeyFor(target);
  if (!key) return;
  transportSaving.set(true);
  transportError.set(null);
  try {
    const parsed = parseTransportsEnvelope(
      await MorinoHosts.transportDirectSet(key, JSON.stringify(payload)),
    );
    if (parsed.ok && parsed.transports) {
      setHostTransports(key, parsed.transports);
      void dispatch({ type: "ShowToast", message: t("navigator-transport-channel-updated"), level: "info" });
    } else {
      transportError.set(parsed.error ?? t("navigator-transport-unavailable"));
    }
  } catch {
    transportError.set(t("navigator-transport-unavailable"));
  } finally {
    transportSaving.set(false);
  }
}

export async function handleTransportUpsert(target: HostTarget, payload: Record<string, unknown>, returnToPair?: boolean) {
  const key = hostKeyFor(target);
  if (!key) return;
  transportSaving.set(true);
  error.set(null);
  try {
    const parsed = parseTransportUpsertEnvelope(
      await MorinoHosts.transportUpsert(key, JSON.stringify(payload)),
    );
    if (parsed.ok && parsed.transports) {
      setHostTransports(key, parsed.transports);
      void dispatch({ type: "ShowToast", message: t("navigator-transport-channel-updated"), level: "info" });
      if (returnToPair) {
        void beginHostPairing(target, "details");
      } else {
        page.set({ kind: "host_transports", target });
      }
    } else {
      error.set(parsed.error ?? t("navigator-transport-unavailable"));
    }
  } catch {
    error.set(t("navigator-transport-unavailable"));
  } finally {
    transportSaving.set(false);
  }
}

export async function handleTransportUpdate(target: HostTarget, payload: Record<string, unknown>) {
  const key = hostKeyFor(target);
  if (!key) return;
  transportSaving.set(true);
  transportError.set(null);
  try {
    const parsed = parseTransportsEnvelope(
      await MorinoHosts.transportUpdate(key, JSON.stringify(payload)),
    );
    if (parsed.ok && parsed.transports) {
      setHostTransports(key, parsed.transports);
      void dispatch({ type: "ShowToast", message: t("navigator-transport-channel-updated"), level: "info" });
    } else {
      transportError.set(parsed.error ?? t("navigator-transport-unavailable"));
    }
  } catch {
    transportError.set(t("navigator-transport-unavailable"));
  } finally {
    transportSaving.set(false);
  }
}

export async function handleTransportRemove(target: HostTarget, endpointId: string) {
  const key = hostKeyFor(target);
  if (!key) return;
  transportSaving.set(true);
  transportError.set(null);
  try {
    const parsed = parseTransportsEnvelope(await MorinoHosts.transportRemove(key, endpointId));
    if (parsed.ok && parsed.transports) {
      setHostTransports(key, parsed.transports);
      void dispatch({ type: "ShowToast", message: t("navigator-transport-channel-removed"), level: "info" });
      page.set({ kind: "host_transports", target });
    } else {
      transportError.set(parsed.error ?? t("navigator-transport-unavailable"));
    }
  } catch {
    transportError.set(t("navigator-transport-unavailable"));
  } finally {
    transportSaving.set(false);
  }
}

export async function handleMovePriority(target: HostTarget, entry: HostTransportEntryStatus, direction: -1 | 1) {
  const key = hostKeyFor(target);
  if (!key) return;
  const snap = transportsByHost()[key];
  if (!snap) return;
  const sorted = snap.transports
    .slice()
    .sort((a, b) => a.priority - b.priority || a.id.localeCompare(b.id));
  const idx = sorted.findIndex((item) => item.id === entry.id);
  const swapIdx = idx + direction;
  if (idx < 0 || swapIdx < 0 || swapIdx >= sorted.length) return;
  if (sorted[idx]!.managedByEnv || sorted[swapIdx]!.managedByEnv) return;
  const reordered = sorted.slice();
  const moved = reordered[idx]!;
  reordered[idx] = reordered[swapIdx]!;
  reordered[swapIdx] = moved;
  const updates = reordered
    .map((item, position) => ({ item, nextPriority: (position + 1) * 10 }))
    .filter(({ item, nextPriority }) => !item.managedByEnv && item.priority !== nextPriority);
  if (updates.length === 0) return;

  transportSaving.set(true);
  transportError.set(null);
  try {
    let latest: HostTransportsSnapshot | null = null;
    for (const { item, nextPriority } of updates) {
      const parsed = parseTransportsEnvelope(
        await MorinoHosts.transportUpdate(
          key,
          JSON.stringify({ endpointId: item.id, priority: nextPriority }),
        ),
      );
      if (!parsed.ok || !parsed.transports) {
        transportError.set(parsed.error ?? t("navigator-transport-unavailable"));
        break;
      }
      latest = parsed.transports;
    }
    if (latest) {
      setHostTransports(key, latest);
      void dispatch({ type: "ShowToast", message: t("navigator-transport-channel-updated"), level: "info" });
    }
  } catch {
    transportError.set(t("navigator-transport-unavailable"));
  } finally {
    transportSaving.set(false);
  }
}

export function cancelActivePairing() {
  const target = pairingTarget();
  const active = pairingSession() !== null || pairingPending() !== null;
  pairingSession.set(null);
  pairingPending.set(null);
  pairingRemaining.set(0);
  if (active && target) {
    const key = hostKeyFor(target);
    if (key) {
      // Fire-and-forget async cancel; never blocks UI thread.
      void MorinoHosts.pairingCancel(key).catch(() => {});
    }
  }
}

export async function beginHostPairing(target: HostTarget, returnTo: PairReturn) {
  const key = hostKeyFor(target);
  if (!key) return;
  error.set(null);
  pairingTarget.set(target);
  pairingPending.set(null);
  busy.set(true);
  page.set({ kind: "pairHost", target, returnTo });
  try {
    const parsed = parsePairingEnvelope(await MorinoHosts.pairingBegin(key));
    if (parsed.ok && parsed.session) {
      pairingSession.set(parsed.session);
      pairingRemaining.set(parsed.session.expiresInSecs);
      pairingTotal.set(Math.max(1, parsed.session.expiresInSecs));
      void refreshTransports(target);
    } else {
      error.set(parsed.error ?? t("navigator-pair-unavailable"));
    }
  } catch {
    error.set(t("navigator-pair-unavailable"));
  } finally {
    busy.set(false);
  }
}

export function startClientPairing() {
  error.set(null);
  try {
    clientDeviceName.set(MorinoHosts.defaultDeviceName());
    MorinoHosts.clientPairingReset();
    clientPairing.set(parseClientPairingSnapshot(MorinoHosts.clientPairingDiscover()));
  } catch {
    clientPairing.set({
      discovering: false,
      permissionState: "waiting",
      hosts: [],
      waitingHost: null,
      completedHost: null,
      error: t("navigator-pair-unavailable"),
    });
  }
  page.set({ kind: "pairClient" });
}

export function dismissSubdialog() {
  const current = page();
  error.set(null);
  if (current.kind === "pairHost") {
    cancelActivePairing();
    if (current.returnTo === "devices") {
      page.set({ kind: "devices", target: current.target });
    } else if (current.returnTo === "list" && isCompactLayout()) {
      page.set({ kind: "list" });
    } else {
      page.set({ kind: "details", target: current.target });
    }
    return;
  }
  if (current.kind === "pairClient") {
    try {
      MorinoHosts.clientPairingReset();
    } catch {
      // Safe cleanup.
    }
    page.set(isCompactLayout() ? { kind: "list" } : { kind: "details", target: selectedTarget() });
    return;
  }
  if (current.kind === "addTransport") {
    if (current.returnToPair) {
      void beginHostPairing(current.target, "details");
    } else {
      page.set({ kind: "host_transports", target: current.target });
    }
    return;
  }
  if (current.kind === "tailscaleAuth") {
    page.set({ kind: "host_transports", target: current.target });
    return;
  }
  if (current.kind === "name") {
    page.set(
      current.projectId !== null
        ? { kind: "projects", target: current.target }
        : { kind: "details", target: current.target },
    );
    return;
  }
  if (current.kind === "edit" || current.kind === "remove" || current.kind === "upgradeHost") {
    page.set(isCompactLayout() ? { kind: "list" } : { kind: "details", target: selectedTarget() });
  }
}

export function closeAll() {
  cancelActivePairing();
  stopTimers();
  error.set(null);
  busy.set(false);
  probingLatency.set(false);
  closeHostManagerDialog();
}

registerHostManagerEscapeHandler(() => {
  if (!hostManagerOpen()) return false;
  if (busy()) return true;
  if (isSubdialogPage(page())) {
    dismissSubdialog();
  } else {
    closeAll();
  }
  return true;
});

export function selectTarget(target: HostTarget) {
  selectedTarget.set(target);
  showArchived.set(false);
  error.set(null);
  transportError.set(null);
  agentsError.set(null);
  agentsTab.set("session");
  page.set({ kind: "details", target });
  hydrateCachedAgents(target);
  probeLatency();
  void refreshUpdateStatus(target);
  void refreshAgents(target);
}

export function handleConnect(hostKeyOrProfileId: string) {
  try {
    MorinoHosts.connectHost(hostKeyOrProfileId);
  } catch {
    MorinoHosts.reconnectHost(hostKeyOrProfileId);
  }
}

export async function handleSaveHostEdit(target: HostTarget, profile: ProfileEntry | null, nextName: string, nextColor: string) {
  busy.set(true);
  error.set(null);
  try {
    if (profile === null) {
      const catalogRes = parseProfileCatalog(await MorinoHosts.editLocalColor(nextColor));
      if (catalogRes.ok) {
        profileRevision.set(catalogRes.revision);
        localColor.set(catalogRes.localColor);
        profiles.set(catalogRes.profiles);
      }
      const host = findHostForTarget(workspace(), target);
      const currentName = host?.hostname || host?.label || "";
      if (host?.canEditHostName && nextName && nextName !== currentName) {
        await MorinoHosts.renameHost(host.key, nextName);
      }
      dismissSubdialog();
    } else {
      const parsed = parseProfileCatalog(
        await MorinoHosts.editHostAppearance(profile.id, nextName, nextColor),
      );
      if (parsed.ok) {
        profileRevision.set(parsed.revision);
        localColor.set(parsed.localColor);
        profiles.set(parsed.profiles);
        dismissSubdialog();
      } else {
        error.set(parsed.error ?? t("navigator-host-profiles-unavailable"));
      }
    }
  } catch {
    error.set(t("navigator-host-profiles-unavailable"));
  } finally {
    busy.set(false);
  }
}

export async function handleDeleteProfile(profile: ProfileEntry) {
  busy.set(true);
  error.set(null);
  try {
    const parsed = parseProfileCatalog(await MorinoHosts.deleteProfile(profileRevision(), profile.id));
    if (parsed.ok) {
      profileRevision.set(parsed.revision);
      localColor.set(parsed.localColor);
      profiles.set(parsed.profiles);
      const sel = selectedTarget();
      if (sel.kind === "remote" && sel.profileId === profile.id) {
        selectedTarget.set({ kind: "local" });
      }
      dismissSubdialog();
    } else {
      error.set(parsed.error ?? t("navigator-host-profiles-unavailable"));
    }
  } catch {
    error.set(t("navigator-host-profiles-unavailable"));
  } finally {
    busy.set(false);
  }
}

export async function handleRenameSubmit(target: HostTarget, projectId: string | null, nextName: string) {
  const key = hostKeyFor(target);
  if (!key) return;
  busy.set(true);
  error.set(null);
  try {
    const raw = projectId
      ? await MorinoHosts.renameHostProject(key, projectId, nextName)
      : await MorinoHosts.renameHost(key, nextName);
    const parsed = JSON.parse(raw) as { ok?: boolean; error?: string };
    if (parsed.ok) {
      dismissSubdialog();
    } else {
      error.set(parsed.error ?? t("navigator-host-observation-unavailable"));
    }
  } catch {
    error.set(t("navigator-host-observation-unavailable"));
  } finally {
    busy.set(false);
  }
}

export async function handleArchiveProject(target: HostTarget, project: ProjectSummary, archived: boolean) {
  const key = hostKeyFor(target);
  if (!key) return;
  busy.set(true);
  try {
    const parsed = JSON.parse(
      await MorinoHosts.archiveHostProject(key, project.id, archived),
    ) as { ok?: boolean; error?: string };
    if (!parsed.ok) {
      error.set(parsed.error ?? t("navigator-host-observation-unavailable"));
    }
  } catch {
    error.set(t("navigator-host-observation-unavailable"));
  } finally {
    busy.set(false);
  }
}

export async function handleSaveSessionAgent(target: HostTarget, agent: SessionAgentConfig) {
  const ok = await mutateHostAgents(target, (key) =>
    MorinoHosts.hostSessionAgentUpsert(key, JSON.stringify(sessionAgentToWire(agent))),
  );
  if (ok) page.set({ kind: "agents", target });
}

export async function handleDeleteSessionAgent(target: HostTarget, id: string) {
  const ok = await mutateHostAgents(target, (key) => MorinoHosts.hostSessionAgentRemove(key, id));
  if (ok) page.set({ kind: "agents", target });
}

export async function handleProbeSessionAgent(target: HostTarget, id: string) {
  await mutateHostAgents(target, (key) => MorinoHosts.hostSessionAgentProbe(key, id));
}

export async function handleSavePreset(target: HostTarget, preset: AgentPreset) {
  const ok = await mutateHostAgents(target, (key) =>
    MorinoHosts.hostAgentPresetUpsert(key, JSON.stringify(agentPresetToWire(preset))),
  );
  if (ok) page.set({ kind: "agents", target });
}

export async function handleDeletePreset(target: HostTarget, id: string) {
  const ok = await mutateHostAgents(target, (key) => MorinoHosts.hostAgentPresetRemove(key, id));
  if (ok) page.set({ kind: "agents", target });
}

export async function handleUpdateNaming(
  target: HostTarget,
  enabled: boolean,
  source: NamingSource,
) {
  await mutateHostAgents(target, (key) =>
    MorinoHosts.hostNamingUpdate(key, JSON.stringify(namingUpdateToWire(enabled, source))),
  );
}

export async function handleSaveTerminalAgent(target: HostTarget, agent: TerminalAgentConfig) {
  const ok = await mutateHostAgents(target, (key) =>
    MorinoHosts.hostTerminalAgentUpsert(key, JSON.stringify(terminalAgentToWire(agent))),
  );
  if (ok) page.set({ kind: "agents", target });
}

export async function handleDeleteTerminalAgent(target: HostTarget, id: string) {
  const ok = await mutateHostAgents(target, (key) => MorinoHosts.hostTerminalAgentRemove(key, id));
  if (ok) page.set({ kind: "agents", target });
}

export async function handleToggleTerminalAgent(
  target: HostTarget,
  agent: TerminalAgentConfig,
  enabled: boolean,
) {
  await mutateHostAgents(target, (key) =>
    MorinoHosts.hostTerminalAgentUpsert(
      key,
      JSON.stringify(terminalAgentToWire({ ...agent, enabled })),
    ),
  );
}

export async function handleReorderTerminalAgent(
  target: HostTarget,
  agent: TerminalAgentConfig,
  direction: -1 | 1,
) {
  const key = hostKeyFor(target);
  if (!key) return;
  const snap = agentsByHost()[key];
  if (!snap) return;
  const sorted = snap.terminalAgents
    .slice()
    .sort((a, b) => a.order - b.order || a.id.localeCompare(b.id));
  const index = sorted.findIndex((item) => item.id === agent.id);
  const swap = index + direction;
  if (index < 0 || swap < 0 || swap >= sorted.length) return;
  const ids = sorted.map((item) => item.id);
  const moved = ids[index]!;
  ids[index] = ids[swap]!;
  ids[swap] = moved;
  await mutateHostAgents(target, (nextKey) =>
    MorinoHosts.hostTerminalAgentReorder(nextKey, JSON.stringify(ids)),
  );
}

export async function handleProbeTerminalAgent(target: HostTarget, id: string) {
  await mutateHostAgents(target, (key) => MorinoHosts.hostTerminalAgentProbe(key, id));
}

export function handleBackNavigation() {
  const p = page();
  if (isSubdialogPage(p)) {
    dismissSubdialog();
  } else if (p.kind === "direct_config" || p.kind === "transport_entry") {
    page.set({ kind: "host_transports", target: p.target });
  } else if (
    p.kind === "sessionAgentDetail" ||
    p.kind === "presetDetail" ||
    p.kind === "terminalAgentDetail"
  ) {
    agentsError.set(null);
    page.set({ kind: "agents", target: p.target });
  } else if (
    p.kind === "devices" ||
    p.kind === "projects" ||
    p.kind === "agents" ||
    p.kind === "host_transports"
  ) {
    page.set({ kind: "details", target: p.target });
  } else {
    page.set({ kind: "list" });
  }
}

export function backLabel(): string {
  const p = page();
  if (p.kind === "direct_config" || p.kind === "transport_entry") {
    return t("navigator-transport-channels-title");
  }
  if (
    p.kind === "sessionAgentDetail" ||
    p.kind === "presetDetail" ||
    p.kind === "terminalAgentDetail"
  ) {
    return t("navigator-agents-title");
  }
  return hostDisplayName(subpageTarget());
}
