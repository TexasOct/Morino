import { signal, type Accessor } from "nsh";
import {
  findHostForTarget,
  type AgentsTab,
  type ClientPairingSnapshot,
  type HostAgentsSnapshot,
  type HostPage,
  type HostTarget,
  type HostTransportsSnapshot,
  type HostUpdateSnapshot,
  type PairedDevice,
  type PairingSession,
  type ProfileEntry,
} from "@/hosts/model";
import { t, workspace } from "@/state";

export const page = signal<HostPage>({ kind: "details", target: { kind: "local" } });
export const selectedTarget = signal<HostTarget>({ kind: "local" });
export const showArchived = signal(false);
export const profiles = signal<ProfileEntry[] | null>(null);
export const localColor = signal<string | null>(null);
export const profileRevision = signal(0);
export const busy = signal(false);
export const error = signal<string | null>(null);

// Per-host SWR caches with monotonic sequence guards against out-of-order responses.
export const transportsByHost = signal<Record<string, HostTransportsSnapshot>>({});
export const devicesByHost = signal<Record<string, PairedDevice[]>>({});
export const updateByHost = signal<Record<string, HostUpdateSnapshot>>({});
export const agentsByHost = signal<Record<string, HostAgentsSnapshot>>({});
export const liveHostAgentsSync = signal<Accessor<{ revision: number }> | null>(null);
export const agentsError = signal<string | null>(null);
export const agentSaving = signal(false);
export const agentsTab = signal<AgentsTab>("session");
export const reqSeq = new Map<string, number>();

export const pairingSession = signal<PairingSession | null>(null);
export const pairingPending = signal<PendingPairState>(null);
export const pairingRemaining = signal(0);
export const pairingTotal = signal(180);
export const pairingTarget = signal<HostTarget | null>(null);

export const transportSaving = signal(false);
export const transportError = signal<string | null>(null);
export const probingLatency = signal(false);

export const clientPairing = signal<ClientPairingSnapshot>({
  discovering: false,
  permissionState: "waiting",
  hosts: [],
  waitingHost: null,
  completedHost: null,
  error: null,
});
export const clientDeviceName = signal("");

type PendingPairState = import("@/hosts/model").PendingPair | null;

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
let hostAgentsSubscribed = false;
let lastHostAgentsSyncRev = -1;

export function setPairPollTimer(timer: ReturnType<typeof setInterval> | null) {
  pairPollTimer = timer;
}

export function setCountdownTimer(timer: ReturnType<typeof setInterval> | null) {
  countdownTimer = timer;
}

export function setClientPollTimer(timer: ReturnType<typeof setInterval> | null) {
  clientPollTimer = timer;
}

export function setUpdatePollTimer(timer: ReturnType<typeof setInterval> | null) {
  updatePollTimer = timer;
}

export function replaceLatencySpinTimer(timer: ReturnType<typeof setTimeout> | null) {
  if (latencySpinTimer !== null) {
    clearTimeout(latencySpinTimer);
  }
  latencySpinTimer = timer;
}

export function setAgentProbeRetryTimer(timer: ReturnType<typeof setTimeout> | null) {
  agentProbeRetryTimer = timer;
}

export function isPairPollInFlight(): boolean {
  return pairPollInFlight;
}

export function setPairPollInFlight(value: boolean) {
  pairPollInFlight = value;
}

export function isUpdatePollInFlight(): boolean {
  return updatePollInFlight;
}

export function setUpdatePollInFlight(value: boolean) {
  updatePollInFlight = value;
}

export function getAgentProbeRetryCount(): number {
  return agentProbeRetryCount;
}

export function resetAgentProbeRetryCount() {
  agentProbeRetryCount = 0;
}

export function bumpAgentProbeRetryCount() {
  agentProbeRetryCount += 1;
}

export function getLastRouteSyncSeq(): number {
  return lastRouteSyncSeq;
}

export function setLastRouteSyncSeq(value: number) {
  lastRouteSyncSeq = value;
}

export function isHostAgentsSubscribed(): boolean {
  return hostAgentsSubscribed;
}

export function setHostAgentsSubscribed(value: boolean) {
  hostAgentsSubscribed = value;
}

export function getLastHostAgentsSyncRev(): number {
  return lastHostAgentsSyncRev;
}

export function setLastHostAgentsSyncRev(value: number) {
  lastHostAgentsSyncRev = value;
}

export function nextSeq(slot: string): number {
  const next = (reqSeq.get(slot) ?? 0) + 1;
  reqSeq.set(slot, next);
  return next;
}

export function stopTimers() {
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

export function clearAgentProbeRetry() {
  if (agentProbeRetryTimer !== null) {
    clearTimeout(agentProbeRetryTimer);
    agentProbeRetryTimer = null;
  }
}

export function hasUnknownAgentProbe(snapshot: HostAgentsSnapshot): boolean {
  return (
    snapshot.sessionAgents.some((agent) => agent.probe.status === "unknown") ||
    snapshot.terminalAgents.some((agent) => agent.probe.status === "unknown")
  );
}

export function isOnAgentsPage(current: HostPage): boolean {
  return (
    current.kind === "agents" ||
    current.kind === "sessionAgentDetail" ||
    current.kind === "terminalAgentDetail"
  );
}

export function hostKeyFor(target: HostTarget): string | null {
  return findHostForTarget(workspace(), target)?.key ?? null;
}

export function hostDisplayName(target: HostTarget): string {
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

export function setHostTransports(key: string, snap: HostTransportsSnapshot) {
  transportsByHost.set({ ...transportsByHost(), [key]: snap });
}

export function setHostDevices(key: string, devices: PairedDevice[]) {
  devicesByHost.set({ ...devicesByHost(), [key]: devices });
}

export function setHostUpdate(key: string, snap: HostUpdateSnapshot) {
  updateByHost.set({ ...updateByHost(), [key]: snap });
}

export function setHostAgents(key: string, snap: HostAgentsSnapshot) {
  agentsByHost.set({ ...agentsByHost(), [key]: snap });
}

export function subpageTarget(): HostTarget {
  const p = page();
  if ("target" in p && p.target) return p.target;
  return selectedTarget();
}

export function currentTransports(): HostTransportsSnapshot | null {
  const key = hostKeyFor(subpageTarget());
  return key ? (transportsByHost()[key] ?? null) : null;
}

export function currentDevices(): PairedDevice[] {
  const key = hostKeyFor(subpageTarget());
  return key ? (devicesByHost()[key] ?? []) : [];
}

export function currentUpdate(): HostUpdateSnapshot | null {
  const key = hostKeyFor(subpageTarget());
  return key ? (updateByHost()[key] ?? null) : null;
}

export function currentAgents(): HostAgentsSnapshot | null {
  const key = hostKeyFor(subpageTarget());
  return key ? (agentsByHost()[key] ?? null) : null;
}

export function currentHostSummary() {
  return findHostForTarget(workspace(), subpageTarget());
}

export function subdialogTitle(p: HostPage): string {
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

export function isDetailSubpage(p: HostPage): boolean {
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
