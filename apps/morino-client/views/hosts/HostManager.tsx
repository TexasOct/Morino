import { Icon, MOTION_CLASS, Spinner, TYPE } from "@morino/kit";
import { effect, platform, safeArea, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Dialog as ModalDialog } from "nsh/base";
import { MorinoHosts, MorinoRuntime, type ProjectSummary } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { useOcclusion } from "@/surface/guards/occlusion";
import {
  closeHostManagerDialog,
  hostManagerOpen,
  openAddProjectDialog,
  registerHostManagerEscapeHandler,
} from "@/shell/dialogs";
import { isCompactLayout, t, workspace } from "@/state";
import {
  agentPresetToWire,
  findHostForTarget,
  isSubdialogPage,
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
  type AgentsTab,
  type ClientPairingSnapshot,
  type HostAgentsSnapshot,
  type HostPage,
  type HostTarget,
  type HostTransportEntryStatus,
  type HostTransportsSnapshot,
  type HostUpdateSnapshot,
  type PairedDevice,
  type PairingSession,
  type PairReturn,
  type PendingPair,
  type ProfileEntry,
  type SessionAgentConfig,
  type TerminalAgentConfig,
} from "@/hosts/model";
import { HostRail } from "@/hosts/HostRail";
import { HostDetails } from "@/hosts/HostDetails";
import {
  AgentsHubSubpage,
  AgentPresetDetailSubpage,
  SessionAgentDetailSubpage,
  TerminalAgentDetailSubpage,
} from "@/hosts/HostAgentsSubpage";
import {
  DevicesSubpage,
  DirectConfigSubpage,
  ProjectsSubpage,
  TransportEntrySubpage,
  TransportsSubpage,
} from "@/hosts/HostSubpages";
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

const page = signal<HostPage>({ kind: "details", target: { kind: "local" } });
const selectedTarget = signal<HostTarget>({ kind: "local" });
const showArchived = signal(false);
const profiles = signal<ProfileEntry[] | null>(null);
const localColor = signal<string | null>(null);
const profileRevision = signal(0);
const busy = signal(false);
const error = signal<string | null>(null);

// Per-host SWR caches with monotonic sequence guards against out-of-order responses.
const transportsByHost = signal<Record<string, HostTransportsSnapshot>>({});
const devicesByHost = signal<Record<string, PairedDevice[]>>({});
const updateByHost = signal<Record<string, HostUpdateSnapshot>>({});
const agentsByHost = signal<Record<string, HostAgentsSnapshot>>({});
const agentsError = signal<string | null>(null);
const agentSaving = signal(false);
const agentsTab = signal<AgentsTab>("session");
const reqSeq = new Map<string, number>();

const pairingSession = signal<PairingSession | null>(null);
const pairingPending = signal<PendingPair | null>(null);
const pairingRemaining = signal(0);
const pairingTotal = signal(180);
const pairingTarget = signal<HostTarget | null>(null);

const transportSaving = signal(false);
const transportError = signal<string | null>(null);
const probingLatency = signal(false);

const clientPairing = signal<ClientPairingSnapshot>({
  discovering: false,
  permissionState: "waiting",
  hosts: [],
  waitingHost: null,
  completedHost: null,
  error: null,
});
const clientDeviceName = signal("");

let pairPollTimer: ReturnType<typeof setInterval> | null = null;
let countdownTimer: ReturnType<typeof setInterval> | null = null;
let clientPollTimer: ReturnType<typeof setInterval> | null = null;
let updatePollTimer: ReturnType<typeof setInterval> | null = null;
let latencySpinTimer: ReturnType<typeof setTimeout> | null = null;
let agentProbeRetryTimer: ReturnType<typeof setTimeout> | null = null;
let pairPollInFlight = false;
let updatePollInFlight = false;
let agentProbeRetryCount = 0;
let lastRouteSyncSeq = -1;

function nextSeq(slot: string): number {
  const next = (reqSeq.get(slot) ?? 0) + 1;
  reqSeq.set(slot, next);
  return next;
}

function stopTimers() {
  if (pairPollTimer !== null) {
    clearInterval(pairPollTimer);
    pairPollTimer = null;
  }
  if (countdownTimer !== null) {
    clearInterval(countdownTimer);
    countdownTimer = null;
  }
  if (clientPollTimer !== null) {
    clearInterval(clientPollTimer);
    clientPollTimer = null;
  }
  if (updatePollTimer !== null) {
    clearInterval(updatePollTimer);
    updatePollTimer = null;
  }
  if (latencySpinTimer !== null) {
    clearTimeout(latencySpinTimer);
    latencySpinTimer = null;
  }
  if (agentProbeRetryTimer !== null) {
    clearTimeout(agentProbeRetryTimer);
    agentProbeRetryTimer = null;
  }
  pairPollInFlight = false;
  updatePollInFlight = false;
  agentProbeRetryCount = 0;
}

function clearAgentProbeRetry() {
  if (agentProbeRetryTimer !== null) {
    clearTimeout(agentProbeRetryTimer);
    agentProbeRetryTimer = null;
  }
}

function hasUnknownAgentProbe(snapshot: HostAgentsSnapshot): boolean {
  return (
    snapshot.sessionAgents.some((agent) => agent.probe.status === "unknown") ||
    snapshot.terminalAgents.some((agent) => agent.probe.status === "unknown")
  );
}

function isOnAgentsPage(current: HostPage): boolean {
  return (
    current.kind === "agents" ||
    current.kind === "sessionAgentDetail" ||
    current.kind === "terminalAgentDetail"
  );
}

function scheduleAgentProbeFollowUp(target: HostTarget, snapshot: HostAgentsSnapshot) {
  if (!hasUnknownAgentProbe(snapshot)) {
    clearAgentProbeRetry();
    agentProbeRetryCount = 0;
    return;
  }
  if (!isOnAgentsPage(page()) || agentProbeRetryCount >= 4) return;
  clearAgentProbeRetry();
  agentProbeRetryCount += 1;
  agentProbeRetryTimer = setTimeout(() => {
    agentProbeRetryTimer = null;
    if (!isOnAgentsPage(page())) return;
    void refreshAgents(target, true);
  }, 600);
}

function probeLatency() {
  try {
    MorinoHosts.probeLatency();
  } catch {
    // Ignore in offline/test harnesses.
  }
}

function handleProbeLatency() {
  probeLatency();
  probingLatency.set(true);
  if (latencySpinTimer !== null) {
    clearTimeout(latencySpinTimer);
  }
  latencySpinTimer = setTimeout(() => {
    probingLatency.set(false);
    latencySpinTimer = null;
  }, 350);
}

function hostKeyFor(target: HostTarget): string | null {
  return findHostForTarget(workspace(), target)?.key ?? null;
}

function hostDisplayName(target: HostTarget): string {
  if (target.kind === "remote") {
    const prof = (profiles() ?? []).find((p) => p.id === target.profileId);
    if (prof) return prof.label;
  }
  const row = findHostForTarget(workspace(), target);
  if (row?.hostname) return row.hostname;
  if (target.kind === "local") return t("navigator-host-local");
  if (target.kind === "attached") return t("navigator-host-attached");
  return t("navigator-host-remote");
}

function setHostTransports(key: string, snap: HostTransportsSnapshot) {
  transportsByHost.set({ ...transportsByHost(), [key]: snap });
}

function setHostDevices(key: string, devices: PairedDevice[]) {
  devicesByHost.set({ ...devicesByHost(), [key]: devices });
}

function setHostUpdate(key: string, snap: HostUpdateSnapshot) {
  updateByHost.set({ ...updateByHost(), [key]: snap });
}

function setHostAgents(key: string, snap: HostAgentsSnapshot) {
  agentsByHost.set({ ...agentsByHost(), [key]: snap });
}

async function loadProfiles() {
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

async function refreshTransports(target: HostTarget) {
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

async function refreshPairingStatus(target: HostTarget) {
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

async function refreshAgents(target: HostTarget, isFollowUp = false) {
  const key = hostKeyFor(target);
  if (!key) return;
  const host = findHostForTarget(workspace(), target);
  if (!host?.connected) return;
  if (!isFollowUp) {
    clearAgentProbeRetry();
    agentProbeRetryCount = 0;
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
      agentProbeRetryCount = 0;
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

async function refreshUpdateStatus(target: HostTarget) {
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

async function handleCheckUpdate(target: HostTarget) {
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

async function handleSetUpdateChannel(target: HostTarget, channel: string) {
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

async function handleApplyUpdate(target: HostTarget, targetVersion: string) {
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

async function handleDirectSet(target: HostTarget, payload: { enabled?: boolean; advertiseHosts?: string[] }) {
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

async function handleTransportUpsert(target: HostTarget, payload: Record<string, unknown>, returnToPair?: boolean) {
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

async function handleTransportUpdate(target: HostTarget, payload: Record<string, unknown>) {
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

async function handleTransportRemove(target: HostTarget, endpointId: string) {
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

async function handleMovePriority(target: HostTarget, entry: HostTransportEntryStatus, direction: -1 | 1) {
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

function cancelActivePairing() {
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

async function beginHostPairing(target: HostTarget, returnTo: PairReturn) {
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

function startClientPairing() {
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

function dismissSubdialog() {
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

function subdialogTitle(p: HostPage): string {
  switch (p.kind) {
    case "pairHost": return t("navigator-pair-new-device");
    case "pairClient": return t("navigator-host-add");
    case "addTransport": return t("navigator-transport-add");
    case "tailscaleAuth":
      return t(p.scope === "host" ? "navigator-transport-ts-auth-host-title" : "navigator-transport-ts-auth-client-title");
    case "edit": return t("navigator-host-edit");
    case "remove": return t("navigator-host-delete");
    case "upgradeHost": return t("navigator-host-upgrade-title");
    case "name": return t(p.projectId ? "navigator-rename-project" : "navigator-host-name");
    default: return t("navigator-host-manage");
  }
}

function closeAll() {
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

function isDetailSubpage(p: HostPage): boolean {
  return (
    p.kind === "devices" ||
    p.kind === "projects" ||
    p.kind === "agents" ||
    p.kind === "sessionAgentDetail" ||
    p.kind === "presetDetail" ||
    p.kind === "terminalAgentDetail" ||
    p.kind === "host_transports" ||
    p.kind === "direct_config" ||
    p.kind === "transport_entry"
  );
}

export function HostManager() {
  const open = () => hostManagerOpen();
  useOcclusion("host-manager", open);

  effect(() => {
    const isOpen = open();
    const compact = isCompactLayout();
    let cancelled = false;
    if (!isOpen) {
      stopTimers();
      queueMicrotask(() => {
        if (!cancelled) {
          cancelActivePairing();
          probingLatency.set(false);
        }
      });
      return () => {
        cancelled = true;
      };
    }
    // 0ms SWR open: paint immediately from snapshot, hydrate asynchronously.
    queueMicrotask(() => {
      if (cancelled) return;
      selectedTarget.set({ kind: "local" });
      showArchived.set(false);
      error.set(null);
      transportError.set(null);
      agentsError.set(null);
      lastRouteSyncSeq = workspace().routeSyncSeq ?? 0;
      page.set(compact ? { kind: "list" } : { kind: "details", target: { kind: "local" } });
      void loadProfiles();
      probeLatency();
      void refreshUpdateStatus({ kind: "local" });
      void refreshAgents({ kind: "local" });
    });

    stopTimers();
    // Only poll pairing status when an active pairHost session is open (with in-flight guard).
    pairPollTimer = setInterval(() => {
      if (!open() || pairPollInFlight) return;
      const current = page();
      if (current.kind !== "pairHost") return;
      pairPollInFlight = true;
      void refreshPairingStatus(current.target).finally(() => {
        pairPollInFlight = false;
      });
    }, 1500);
    countdownTimer = setInterval(() => {
      if (!open() || pairingSession() === null) return;
      const rem = pairingRemaining();
      if (rem > 0) pairingRemaining.set(rem - 1);
    }, 1000);
    clientPollTimer = setInterval(() => {
      if (!open() || page().kind !== "pairClient") return;
      try {
        const next = parseClientPairingSnapshot(MorinoHosts.clientPairingPoll());
        clientPairing.set(next);
        if (next.completedHost) {
          void dispatch({ type: "ShowToast", message: t("navigator-pair-succeeded", { host: next.completedHost }), level: "info" });
          closeAll();
        }
      } catch {
        // Ignore in offline test harnesses.
      }
    }, 200);
    // Poll update status only while an active async check/download/install/restart is in flight.
    updatePollTimer = setInterval(() => {
      if (!open() || updatePollInFlight) return;
      const tgt = selectedTarget();
      const key = hostKeyFor(tgt);
      if (!key) return;
      const cur = updateByHost()[key];
      const st = cur?.state.state;
      if (st !== "checking" && st !== "downloading" && st !== "installing" && st !== "restarting") {
        return;
      }
      updatePollInFlight = true;
      void refreshUpdateStatus(tgt)
        .then(() => {
          const next = updateByHost()[key];
          const nextState = next?.state;
          if (!nextState) return;
          if (st === "checking" && nextState.state === "up_to_date") {
            void dispatch({ type: "ShowToast", message: t("navigator-host-update-up-to-date"), level: "info" });
          } else if (nextState.state === "failed") {
            void dispatch({
              type: "ShowToast",
              message: nextState.message || t("navigator-host-update-failed"),
              level: "error",
            });
          }
        })
        .finally(() => {
          updatePollInFlight = false;
        });
    }, 500);
    return () => {
      cancelled = true;
      stopTimers();
    };
  });

  // Event-driven route sync refresh (replaces unconditional 1500ms background polling).
  effect(() => {
    const seq = workspace().routeSyncSeq ?? 0;
    if (!open() || seq === lastRouteSyncSeq) return;
    lastRouteSyncSeq = seq;
    const tgt = selectedTarget();
    void refreshTransports(tgt);
    void refreshPairingStatus(tgt);
    void refreshAgents(tgt);
  });

  const selectTarget = (target: HostTarget) => {
    selectedTarget.set(target);
    showArchived.set(false);
    error.set(null);
    transportError.set(null);
    agentsError.set(null);
    agentsTab.set("session");
    page.set({ kind: "details", target });
    probeLatency();
    void refreshUpdateStatus(target);
    void refreshAgents(target);
  };

  const handleConnect = (hostKeyOrProfileId: string) => {
    try {
      MorinoHosts.connectHost(hostKeyOrProfileId);
    } catch {
      MorinoHosts.reconnectHost(hostKeyOrProfileId);
    }
  };

  const handleSaveHostEdit = async (target: HostTarget, profile: ProfileEntry | null, nextName: string, nextColor: string) => {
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
  };

  const handleDeleteProfile = async (profile: ProfileEntry) => {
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
  };

  const handleRenameSubmit = async (target: HostTarget, projectId: string | null, nextName: string) => {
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
  };

  const handleArchiveProject = async (target: HostTarget, project: ProjectSummary, archived: boolean) => {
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
  };

  const subpageTarget = (): HostTarget => {
    const p = page();
    if ("target" in p && p.target) return p.target;
    return selectedTarget();
  };

  const currentTransports = (): HostTransportsSnapshot | null => {
    const key = hostKeyFor(subpageTarget());
    return key ? (transportsByHost()[key] ?? null) : null;
  };

  const currentDevices = (): PairedDevice[] => {
    const key = hostKeyFor(subpageTarget());
    return key ? (devicesByHost()[key] ?? []) : [];
  };

  const currentUpdate = (): HostUpdateSnapshot | null => {
    const key = hostKeyFor(subpageTarget());
    return key ? (updateByHost()[key] ?? null) : null;
  };

  const currentAgents = (): HostAgentsSnapshot | null => {
    const key = hostKeyFor(subpageTarget());
    return key ? (agentsByHost()[key] ?? null) : null;
  };

  const handleSaveSessionAgent = async (target: HostTarget, agent: SessionAgentConfig) => {
    const ok = await mutateHostAgents(target, (key) =>
      MorinoHosts.hostSessionAgentUpsert(key, JSON.stringify(sessionAgentToWire(agent))),
    );
    if (ok) page.set({ kind: "agents", target });
  };

  const handleDeleteSessionAgent = async (target: HostTarget, id: string) => {
    const ok = await mutateHostAgents(target, (key) => MorinoHosts.hostSessionAgentRemove(key, id));
    if (ok) page.set({ kind: "agents", target });
  };

  const handleProbeSessionAgent = async (target: HostTarget, id: string) => {
    await mutateHostAgents(target, (key) => MorinoHosts.hostSessionAgentProbe(key, id));
  };

  const handleSavePreset = async (target: HostTarget, preset: AgentPreset) => {
    const ok = await mutateHostAgents(target, (key) =>
      MorinoHosts.hostAgentPresetUpsert(key, JSON.stringify(agentPresetToWire(preset))),
    );
    if (ok) page.set({ kind: "agents", target });
  };

  const handleDeletePreset = async (target: HostTarget, id: string) => {
    const ok = await mutateHostAgents(target, (key) => MorinoHosts.hostAgentPresetRemove(key, id));
    if (ok) page.set({ kind: "agents", target });
  };

  const handleSaveTerminalAgent = async (target: HostTarget, agent: TerminalAgentConfig) => {
    const ok = await mutateHostAgents(target, (key) =>
      MorinoHosts.hostTerminalAgentUpsert(key, JSON.stringify(terminalAgentToWire(agent))),
    );
    if (ok) page.set({ kind: "agents", target });
  };

  const handleDeleteTerminalAgent = async (target: HostTarget, id: string) => {
    const ok = await mutateHostAgents(target, (key) => MorinoHosts.hostTerminalAgentRemove(key, id));
    if (ok) page.set({ kind: "agents", target });
  };

  const handleToggleTerminalAgent = async (
    target: HostTarget,
    agent: TerminalAgentConfig,
    enabled: boolean,
  ) => {
    await mutateHostAgents(target, (key) =>
      MorinoHosts.hostTerminalAgentUpsert(
        key,
        JSON.stringify(terminalAgentToWire({ ...agent, enabled })),
      ),
    );
  };

  const handleReorderTerminalAgent = async (
    target: HostTarget,
    agent: TerminalAgentConfig,
    direction: -1 | 1,
  ) => {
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
  };

  const handleProbeTerminalAgent = async (target: HostTarget, id: string) => {
    await mutateHostAgents(target, (key) => MorinoHosts.hostTerminalAgentProbe(key, id));
  };

  const currentHostSummary = () => findHostForTarget(workspace(), subpageTarget());

  const handleBackNavigation = () => {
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
  };

  const backLabel = () => {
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
  };

  const renderMainContent = () => {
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
  };

  const renderSubdialogContent = (p: HostPage) => {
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
  };

  return (
    <ModalDialog
      testID="host-manager-dialog"
      open={open()}
      accessibilityLabel={t("navigator-host-manage")}
      onOpenChange={(event) => {
        if (!event.open) {
          if (busy()) return;
          if (isSubdialogPage(page())) {
            dismissSubdialog();
          } else {
            closeAll();
          }
        }
      }}
      animation="fade"
      backdropClass={platform.desktop ? "bg-black/25" : "bg-black/45"}
      class={
        isCompactLayout()
          ? "mt-auto mx-0 flex-col w-full max-w-full h-[84%] max-h-[92%] overflow-hidden rounded-t-[24px] rounded-b-none border-t border-border/60 bg-popover shadow-xl"
          : "m-auto flex-col w-[760px] max-w-full h-[560px] max-h-full overflow-hidden rounded-[18px] border border-border/60 bg-popover shadow-xl"
      }
    >
      <View class="relative flex-1 w-full h-full min-h-0">
        <If
          when={!isCompactLayout()}
          else={
            /* Compact / mobile push-pop NavStack bottom sheet */
            <View
              class="flex-col w-full flex-1 min-h-0"
              style={{ paddingBottom: safeArea().bottom }}
            >
              <View class="items-center justify-center pt-2.5 pb-1 flex-none">
                <View class="w-9 h-1 rounded-full bg-border/80" />
              </View>
              <View class="flex-row flex-none items-center gap-2 px-4 pb-3 pt-1 border-b border-border/35">
                <If when={page().kind !== "list"}>
                  <BaseButton
                    testID="host-subpage-back"
                    disabled={busy()}
                    accessibilityLabel={t("navigator-host-back")}
                    onPress={handleBackNavigation}
                    class={`h-10 w-10 items-center justify-center rounded-full bg-inset/80 hover:bg-hover ${MOTION_CLASS.iconButton}`}
                  >
                    <Icon name="chevron-left" size={18} tintColor={token("icon-active")} />
                  </BaseButton>
                </If>
                <Text class={`${TYPE.workspace} font-semibold text-foreground flex-1`} style={{ numberOfLines: 1 }}>
                  {isSubdialogPage(page())
                    ? subdialogTitle(page())
                    : page().kind === "list"
                      ? t("navigator-host-manage")
                      : hostDisplayName(subpageTarget())}
                </Text>
                <If when={page().kind === "list"}>
                  <BaseButton
                    testID="host-manager-add"
                    disabled={busy()}
                    accessibilityLabel={t("navigator-host-add")}
                    onPress={startClientPairing}
                    class={`h-10 w-10 items-center justify-center rounded-full bg-inset/80 hover:bg-hover ${MOTION_CLASS.iconButton}`}
                  >
                    <Icon name="plus" size={18} tintColor={token("icon-active")} />
                  </BaseButton>
                </If>
                <BaseButton
                  testID="host-manager-close"
                  disabled={busy()}
                  accessibilityLabel={t("navigator-host-manager-close")}
                  onPress={closeAll}
                  class={`h-10 w-10 items-center justify-center rounded-full bg-inset/80 hover:bg-hover ${MOTION_CLASS.iconButton}`}
                >
                  <Icon name="close" size={18} tintColor={token("icon")} />
                </BaseButton>
              </View>
              <Scroll class="flex-1 min-h-0" contentClass="flex-col p-4 gap-3">
                <If when={page().kind === "list"}>
                  <HostRail
                    snapshot={workspace}
                    selected={selectedTarget}
                    localColor={localColor}
                    profiles={profiles}
                    blocked={busy}
                    onSelect={selectTarget}
                    onAddHost={startClientPairing}
                    onReloadProfiles={() => void loadProfiles()}
                    onPair={(tgt, returnTo) => void beginHostPairing(tgt, returnTo)}
                    onConnect={handleConnect}
                    onEdit={(tgt, prof) => { error.set(null); page.set({ kind: "edit", target: tgt, profile: prof }); }}
                    onRemove={(prof) => { error.set(null); page.set({ kind: "remove", profile: prof }); }}
                  />
                </If>
                <If when={page().kind !== "list" && !isSubdialogPage(page())}>
                  {renderMainContent()}
                </If>
                <If when={isSubdialogPage(page())}>
                  {renderSubdialogContent(page())}
                </If>
              </Scroll>
            </View>
          }
        >
          <View class="relative flex-1 w-full h-full min-h-0">
            {/* Desktop Master–Detail Workbench (760 × 560) + layered sub-dialog overlay */}
            <View class="flex-row w-[760px] max-w-full h-[560px] max-h-full">
              {/* Left host rail (224px) */}
              <View class="flex-col flex-none w-[224px] h-full min-h-0 bg-shell border-r border-border/35">
                <View class="flex-row flex-none items-center gap-2 px-4 pt-3.5 pb-2.5">
                  <Icon name="server" size={13.5} tintColor={token("icon")} />
                  <Text class={`${TYPE.workspace} font-semibold text-foreground flex-1`} style={{ numberOfLines: 1 }}>
                    {t("navigator-host-manage")}
                  </Text>
                  <BaseButton
                    testID="host-manager-add"
                    disabled={busy()}
                    accessibilityLabel={t("navigator-host-add")}
                    onPress={startClientPairing}
                    class={`h-[26px] w-[26px] items-center justify-center rounded-full hover:bg-foreground/10 ${MOTION_CLASS.iconButton}`}
                  >
                    <Icon name="plus" size={13} tintColor={token("icon-active")} />
                  </BaseButton>
                </View>
                <Scroll class="flex-1 min-h-0" contentClass="flex-col pb-3">
                  <HostRail
                    snapshot={workspace}
                    selected={selectedTarget}
                    localColor={localColor}
                    profiles={profiles}
                    blocked={busy}
                    onSelect={selectTarget}
                    onAddHost={startClientPairing}
                    onReloadProfiles={() => void loadProfiles()}
                    onPair={(tgt, returnTo) => void beginHostPairing(tgt, returnTo)}
                    onConnect={handleConnect}
                    onEdit={(tgt, prof) => { error.set(null); page.set({ kind: "edit", target: tgt, profile: prof }); }}
                    onRemove={(prof) => { error.set(null); page.set({ kind: "remove", profile: prof }); }}
                  />
                </Scroll>
              </View>

              {/* Right detail pane: borderless header, NO duplicate host label on details */}
              <View class="flex-col flex-1 min-w-0 min-h-0 h-full bg-popover">
                <View class="flex-row flex-none items-center justify-between gap-2 h-[42px] pl-[18px] pr-[14px]">
                  <If
                    when={isDetailSubpage(page())}
                    else={<View class="flex-1" />}
                  >
                    <BaseButton
                      testID="host-subpage-back"
                      disabled={busy()}
                      accessibilityLabel={t("navigator-host-back")}
                      onPress={handleBackNavigation}
                      class={`h-7 -ml-1.5 px-2.5 flex-row items-center gap-1 rounded-full hover:bg-foreground/6 ${MOTION_CLASS.button}`}
                    >
                      <Icon name="chevron-left" size={13} tintColor={token("icon")} />
                      <Text class={`${TYPE.secondary} font-medium text-muted-foreground`} style={{ numberOfLines: 1 }}>
                        {backLabel()}
                      </Text>
                    </BaseButton>
                  </If>
                  <BaseButton
                    testID="host-manager-close"
                    disabled={busy()}
                    accessibilityLabel={t("navigator-host-manager-close")}
                    onPress={closeAll}
                    class={`h-7 w-7 items-center justify-center rounded-full hover:bg-foreground/10 ${MOTION_CLASS.iconButton}`}
                  >
                    <Icon name="close" size={13} tintColor={token("icon")} />
                  </BaseButton>
                </View>

                <Scroll class="flex-1 min-h-0" contentClass="flex-col px-5 pt-1 pb-5 gap-4">
                  <If when={busy() && !isSubdialogPage(page())}>
                    <View class="flex-row items-center gap-2 rounded-[10px] bg-inset/60 px-3 py-2">
                      <Spinner size={13} tintColor={token("icon")} />
                      <Text class={`${TYPE.secondary} text-muted-foreground`}>
                        {t("navigator-host-profiles-pending")}
                      </Text>
                    </View>
                  </If>
                  {renderMainContent()}
                </Scroll>
              </View>
            </View>

            {/* Layered sub-dialog overlay over the desktop workbench */}
            <If when={isSubdialogPage(page())}>
              <View class="absolute inset-0 items-center justify-center rounded-[18px]">
                <BaseButton
                  accessibilityLabel={t("common-cancel")}
                  onPress={() => { if (!busy()) dismissSubdialog(); }}
                  class={`absolute inset-0 rounded-[18px] ${platform.desktop ? "bg-black/25" : "bg-black/45"}`}
                />
                <View class="relative w-[420px] max-w-[92%] max-h-[92%] flex-col rounded-[16px] border border-border/60 bg-popover p-[18px] shadow-xl gap-3">
                  <View class="flex-row flex-none items-center justify-between gap-2">
                    <Text class={`${TYPE.heading} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
                      {subdialogTitle(page())}
                    </Text>
                    <BaseButton
                      testID={page().kind === "pairHost" ? "host-pairing-cancel" : "host-subdialog-close"}
                      disabled={busy()}
                      accessibilityLabel={t("common-cancel")}
                      onPress={dismissSubdialog}
                      class={`h-7 w-7 items-center justify-center rounded-full hover:bg-foreground/10 ${MOTION_CLASS.iconButton}`}
                    >
                      <Icon name="close" size={13} tintColor={token("icon")} />
                    </BaseButton>
                  </View>
                  <Scroll class="min-h-0" contentClass="flex-col gap-3">
                    {renderSubdialogContent(page())}
                  </Scroll>
                </View>
              </View>
            </If>
          </View>
        </If>
      </View>
    </ModalDialog>
  );
}
