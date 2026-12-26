import type { HostSummary, WorkspaceBridgeSnapshot } from "morino-client/native";

export type HostPhase = "connected" | "syncing" | "connecting" | "reconnecting" | "disconnected" | "unsupported";
export type HostTone = "done" | "running" | "error" | "idle";
export type LatencyTone = "done" | "warning" | "error" | "idle";

export function hasLatency(ms: number | null | undefined): ms is number {
  return typeof ms === "number" && Number.isFinite(ms) && ms >= 0;
}

export function formatLatencyMs(ms: number | null | undefined): string {
  if (!hasLatency(ms)) return "—";
  if (ms < 1) return "<1 ms";
  return `${Math.round(ms)} ms`;
}

export function latencyTone(ms: number | null | undefined): LatencyTone {
  if (!hasLatency(ms)) return "idle";
  if (ms < 80) return "done";
  if (ms <= 250) return "warning";
  return "error";
}

export function latencyToneTextClass(tone: LatencyTone): string {
  switch (tone) {
    case "done":
      return "text-status-done";
    case "warning":
      return "text-status-warning";
    case "error":
      return "text-status-error";
    case "idle":
    default:
      return "text-muted-foreground";
  }
}

export interface HostMenuEntry {
  key: string;
  label: string;
  address: string;
  phase: HostPhase;
  online: boolean;
  workspaces: number;
  canManage: boolean;
  canPair: boolean;
  reconnectActive: boolean;
  error: string | null;
}

export interface PairingSession {
  sessionId: string;
  code: string;
  pairUri: string;
  port: number;
  endpoints: string[];
  pin: string;
  hostName: string;
  expiresInSecs: number;
}

export interface PendingPair {
  requestId: string;
  deviceName: string;
  verificationCode: string;
}

export interface PairedDevice {
  deviceId: string;
  deviceName: string;
  fingerprint: string;
  pairedAtUnix: number;
  connected: boolean;
}

export type TransportMode = "direct" | "relay";
export type RelayProviderKind = "cloudflare_worker" | "tailscale";

export type RelayStatus =
  | { state: "disabled" }
  | { state: "connecting" }
  | { state: "needs_auth"; authUrl: string }
  | { state: "connected"; endpointSummary: string }
  | { state: "reconnecting"; attempt: number; lastError: string | null }
  | { state: "error"; message: string };

export interface RelayProviderAvailability {
  kind: RelayProviderKind;
  available: boolean;
  reason: string | null;
}

export interface TransportSnapshot {
  mode: TransportMode;
  direct: {
    listeningPort: number | null;
    endpoints: string[];
    advertiseHosts: string[];
    managedByEnv: boolean;
  };
  relay: {
    provider: RelayProviderKind | null;
    url: string | null;
    secretConfigured: boolean;
    managedByEnv: boolean;
    status: RelayStatus;
  };
  availableProviders: RelayProviderAvailability[];
}

export interface TransportEnvelope {
  ok: boolean;
  error: string | null;
  transport: TransportSnapshot | null;
  synced: boolean;
  syncError: string | null;
}

export interface PairingStatus {
  active: PairingSession | null;
  pending: PendingPair | null;
  devices: PairedDevice[];
  transport: TransportSnapshot | null;
}

export interface PairingEnvelope {
  ok: boolean;
  error: string | null;
  session: PairingSession | null;
  status: PairingStatus | null;
}

const PHASES = new Set<HostPhase>([
  "connected", "syncing", "connecting", "reconnecting", "disconnected", "unsupported",
]);

export function normalizePhase(raw: string | null | undefined, connected = false, connecting = false): HostPhase {
  if (raw && PHASES.has(raw as HostPhase)) return raw as HostPhase;
  if (connected) return "connected";
  if (connecting) return "connecting";
  return "disconnected";
}

export function hostPhaseTone(phase: string): HostTone {
  switch (phase) {
    case "connected": return "done";
    case "syncing":
    case "connecting":
    case "reconnecting": return "running";
    case "unsupported":
    case "disconnected": return "error";
    default: return "idle";
  }
}

export function hostPhaseLabelKey(phase: string): string {
  switch (phase) {
    case "connected": return "terminal-agent-connected";
    case "syncing": return "shell-syncing";
    case "reconnecting": return "shell-reconnecting";
    case "connecting": return "workspace-loading";
    case "unsupported":
    case "disconnected": return "shell-not-connected";
    default: return "shell-not-connected";
  }
}

/** Rust `hosts/details.rs::phase_message` keys for Host Selector Menu & Host Manager. */
export function hostMenuPhaseLabelKey(phase: string): string {
  switch (phase) {
    case "connected": return "navigator-host-online";
    case "syncing": return "navigator-host-observation-unavailable";
    case "connecting": return "navigator-host-connecting";
    case "reconnecting": return "navigator-host-reconnecting";
    case "unsupported": return "navigator-host-unsupported";
    case "disconnected":
    default: return "navigator-host-offline";
  }
}

export function hostMenuEntries(snapshot: WorkspaceBridgeSnapshot): HostMenuEntry[] {
  const hosts = snapshot.hosts ?? [];
  return hosts.map((host: HostSummary) => {
    const phase = normalizePhase(host.phase, host.connected, host.connecting);
    const workspaces = (snapshot.workspaces ?? []).filter((ws) => ws.hostKey === host.key && !(ws as typeof ws & { archived?: boolean }).archived).length;
    return {
      key: host.key,
      label: host.hostname || host.label,
      address: host.endpointAddress || host.key,
      phase,
      online: phase === "connected" || phase === "syncing",
      workspaces,
      canManage: host.canManageHost,
      canPair: host.canManagePairing,
      reconnectActive: host.reconnectActive,
      error: host.error ?? null,
    };
  });
}

export function selectedHostPhase(snapshot: WorkspaceBridgeSnapshot): HostPhase {
  const selected = snapshot.selectedWorkspaceKey;
  if (!selected) {
    return normalizePhase(snapshot.linkPhase, snapshot.connected, snapshot.linkPhase === "connecting");
  }
  const ws = (snapshot.workspaces ?? []).find((entry) => entry.key === selected);
  const host = ws
    ? (snapshot.hosts ?? []).find((entry) => entry.key === ws.hostKey)
    : (snapshot.hosts ?? []).find((entry) => entry.connected) ?? (snapshot.hosts ?? [])[0];
  if (host) return normalizePhase(host.phase, host.connected, host.connecting);
  return normalizePhase(snapshot.linkPhase, snapshot.connected, snapshot.linkPhase === "connecting");
}

export function activeConnectionBanner(snapshot: WorkspaceBridgeSnapshot): {
  visible: boolean;
  phase: HostPhase;
  labelKey: string;
  message: string | null;
  canReconnect: boolean;
} {
  const phase = selectedHostPhase(snapshot);
  const host = (snapshot.hosts ?? []).find((entry) => entry.connected || entry.connecting) ?? (snapshot.hosts ?? [])[0];
  const visible = phase !== "connected";
  return {
    visible,
    phase,
    labelKey: hostPhaseLabelKey(phase),
    message: snapshot.error ?? host?.error ?? (phase === "unsupported" ? "unsupported" : null),
    canReconnect: visible && phase !== "connecting" && phase !== "reconnecting" && phase !== "syncing",
  };
}

function asString(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

function parseSession(raw: unknown): PairingSession | null {
  if (typeof raw !== "object" || raw === null) return null;
  const data = raw as Record<string, unknown>;
  const sessionId = asString(data.session_id ?? data.sessionId);
  const code = asString(data.code);
  if (!sessionId || !code) return null;
  return {
    sessionId,
    code,
    pairUri: asString(data.pair_uri ?? data.pairUri) ?? "",
    port: typeof data.port === "number" ? data.port : 0,
    endpoints: Array.isArray(data.endpoints) ? data.endpoints.filter((item): item is string => typeof item === "string") : [],
    pin: asString(data.pin) ?? "",
    hostName: asString(data.host_name ?? data.hostName) ?? "",
    expiresInSecs: typeof data.expires_in_secs === "number" ? data.expires_in_secs : (typeof data.expiresInSecs === "number" ? data.expiresInSecs : 0),
  };
}

function parsePending(raw: unknown): PendingPair | null {
  if (typeof raw !== "object" || raw === null) return null;
  const data = raw as Record<string, unknown>;
  const requestId = asString(data.request_id ?? data.requestId);
  if (!requestId) return null;
  return {
    requestId,
    deviceName: asString(data.device_name ?? data.deviceName) ?? "",
    verificationCode: asString(data.verification_code ?? data.verificationCode) ?? "",
  };
}

function parseRelayStatus(raw: unknown): RelayStatus {
  if (typeof raw !== "object" || raw === null) return { state: "disabled" };
  const data = raw as Record<string, unknown>;
  switch (data.state) {
    case "connecting":
      return { state: "connecting" };
    case "needs_auth":
      return { state: "needs_auth", authUrl: asString(data.auth_url ?? data.authUrl) ?? "" };
    case "connected":
      return {
        state: "connected",
        endpointSummary: asString(data.endpoint_summary ?? data.endpointSummary) ?? "",
      };
    case "reconnecting":
      return {
        state: "reconnecting",
        attempt: typeof data.attempt === "number" ? data.attempt : 1,
        lastError: asString(data.last_error ?? data.lastError),
      };
    case "error":
      return { state: "error", message: asString(data.message) ?? "" };
    default:
      return { state: "disabled" };
  }
}

export function parseTransportSnapshot(raw: unknown): TransportSnapshot | null {
  if (typeof raw !== "object" || raw === null) return null;
  const data = raw as Record<string, unknown>;
  const mode: TransportMode = data.mode === "relay" ? "relay" : "direct";
  const directRaw = (typeof data.direct === "object" && data.direct !== null
    ? data.direct
    : {}) as Record<string, unknown>;
  const relayRaw = (typeof data.relay === "object" && data.relay !== null
    ? data.relay
    : {}) as Record<string, unknown>;
  const providerRaw = relayRaw.provider;
  const provider: RelayProviderKind | null =
    providerRaw === "cloudflare_worker" || providerRaw === "tailscale"
      ? providerRaw
      : null;
  const providers: RelayProviderAvailability[] = Array.isArray(data.available_providers)
    ? data.available_providers.flatMap((entry) => {
        if (typeof entry !== "object" || entry === null) return [];
        const item = entry as Record<string, unknown>;
        const kind = item.kind;
        if (kind !== "cloudflare_worker" && kind !== "tailscale") return [];
        return [{
          kind,
          available: item.available === true,
          reason: asString(item.reason),
        }];
      })
    : [];
  return {
    mode,
    direct: {
      listeningPort: typeof directRaw.listening_port === "number" ? directRaw.listening_port : null,
      endpoints: Array.isArray(directRaw.endpoints)
        ? directRaw.endpoints.filter((item): item is string => typeof item === "string")
        : [],
      advertiseHosts: Array.isArray(directRaw.advertise_hosts)
        ? directRaw.advertise_hosts.filter((item): item is string => typeof item === "string")
        : [],
      managedByEnv: directRaw.managed_by_env === true,
    },
    relay: {
      provider,
      url: asString(relayRaw.url),
      secretConfigured: relayRaw.secret_configured === true,
      managedByEnv: relayRaw.managed_by_env === true,
      status: parseRelayStatus(relayRaw.status),
    },
    availableProviders: providers,
  };
}

export function parseTransportEnvelope(raw: string): TransportEnvelope {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") {
      return { ok: false, error: "invalid transport response", transport: null, synced: false, syncError: null };
    }
    return {
      ok: parsed.ok === true,
      error: typeof parsed.error === "string" ? parsed.error : null,
      transport: parseTransportSnapshot(parsed.transport),
      synced: parsed.synced === true,
      syncError: asString(parsed.syncError),
    };
  } catch {
    return { ok: false, error: "invalid transport response", transport: null, synced: false, syncError: null };
  }
}

export function transportProviderName(kind: RelayProviderKind | null): string {
  if (kind === "tailscale") return "Tailscale";
  return "Morino";
}

export function transportStatusTone(snapshot: TransportSnapshot | null): "done" | "running" | "warning" | "error" | "muted" {
  if (!snapshot) return "muted";
  if (snapshot.mode === "direct") {
    return snapshot.direct.listeningPort !== null ? "done" : "muted";
  }
  switch (snapshot.relay.status.state) {
    case "connected":
      return "done";
    case "connecting":
    case "reconnecting":
      return "running";
    case "needs_auth":
      return "warning";
    case "error":
      return "error";
    default:
      return "muted";
  }
}

export function transportSummaryMeta(
  snapshot: TransportSnapshot | null,
  translate: (key: string, params?: Record<string, string>) => string,
): string {
  if (!snapshot) return "—";
  if (snapshot.mode === "direct") {
    const port = snapshot.direct.listeningPort;
    return port !== null
      ? `${translate("navigator-transport-mode-direct")} · :${port}`
      : translate("navigator-transport-mode-direct");
  }
  const relay = translate("navigator-transport-mode-relay");
  switch (snapshot.relay.status.state) {
    case "connected":
      return snapshot.relay.provider === "tailscale"
        ? `${relay} · Tailscale`
        : `${relay} · ${translate("navigator-transport-status-connected")}`;
    case "connecting":
      return `${relay} · ${translate("navigator-transport-status-connecting")}`;
    case "reconnecting":
      return `${relay} · ${translate("navigator-transport-status-reconnecting")}`;
    case "needs_auth":
      return `${relay} · ${translate("navigator-transport-status-needs-auth")}`;
    case "error":
      return `${relay} · ${translate("navigator-transport-status-error")}`;
    default:
      return snapshot.relay.provider === "tailscale"
        ? `${relay} · Tailscale`
        : relay;
  }
}

export function parsePairingStatus(raw: unknown): PairingStatus | null {
  if (typeof raw !== "object" || raw === null) return null;
  const data = raw as Record<string, unknown>;
  const devices = Array.isArray(data.devices)
    ? data.devices.flatMap((item) => {
        if (typeof item !== "object" || item === null) return [];
        const entry = item as Record<string, unknown>;
        const deviceId = asString(entry.device_id ?? entry.deviceId);
        if (!deviceId) return [];
        return [{
          deviceId,
          deviceName: asString(entry.device_name ?? entry.deviceName) ?? "",
          fingerprint: asString(entry.fingerprint) ?? "",
          pairedAtUnix: typeof entry.paired_at_unix === "number" ? entry.paired_at_unix : 0,
          connected: entry.connected === true,
        }];
      })
    : [];
  return {
    active: parseSession(data.active),
    pending: parsePending(data.pending),
    devices,
    transport: parseTransportSnapshot(data.transport),
  };
}

export function parsePairingEnvelope(raw: string): PairingEnvelope {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") {
      return { ok: false, error: "invalid pairing response", session: null, status: null };
    }
    return {
      ok: parsed.ok === true,
      error: typeof parsed.error === "string" ? parsed.error : null,
      session: parseSession(parsed.session),
      status: parsePairingStatus(parsed.status),
    };
  } catch {
    return { ok: false, error: "invalid pairing response", session: null, status: null };
  }
}

export function normalizePairingPin(input: string): string {
  return input.trim().toLowerCase().replace(/[\s:]/g, "");
}

export function verifyPairingPin(input: string, expected: string): "match" | "mismatch" | "invalid" {
  const actual = normalizePairingPin(input);
  const target = normalizePairingPin(expected);
  if (!target || !/^[0-9a-f]+$/.test(actual)) return "invalid";
  return actual === target ? "match" : "mismatch";
}

export function normalizePairingCode(input: string): string {
  const digits = input.replace(/[^0-9A-Za-z]/g, "").toUpperCase();
  return digits.length === 6 ? `${digits.slice(0, 3)}-${digits.slice(3)}` : input.trim().toUpperCase();
}

export function pairingCodeMatches(input: string, expected: string): boolean {
  const a = input.replace(/[^0-9A-Za-z]/g, "").toUpperCase();
  const b = expected.replace(/[^0-9A-Za-z]/g, "").toUpperCase();
  return a.length > 0 && a === b;
}

const HOST_DOT_CLASSES = [
  "bg-status-done",
  "bg-status-running",
  "bg-status-warning",
  "bg-primary",
  "bg-status-error",
] as const;

const HOST_DOT_TOKENS = [
  "status-done",
  "status-running",
  "status-warning",
  "primary",
  "status-error",
] as const;

export function hostDotClass(index: number): string {
  const normalized = Number.isFinite(index) && index >= 0 ? Math.floor(index) : 0;
  return HOST_DOT_CLASSES[normalized % HOST_DOT_CLASSES.length]!;
}

export function hostDotToken(index: number): (typeof HOST_DOT_TOKENS)[number] {
  const normalized = Number.isFinite(index) && index >= 0 ? Math.floor(index) : 0;
  return HOST_DOT_TOKENS[normalized % HOST_DOT_TOKENS.length]!;
}

export type HostTarget =
  | { kind: "local" }
  | { kind: "attached" }
  | { kind: "remote"; profileId: string };

export type PairReturn = "list" | "details" | "devices";

export interface ProfileEntry {
  id: string;
  label: string;
  endpointText: string;
  endpointHint: string | null;
  addressLocked: boolean;
  isPaired: boolean;
  isRelay?: boolean;
}

export function isRelayHost(
  host: HostSummary | null | undefined,
  profile?: ProfileEntry | null,
  transport?: TransportSnapshot | null,
): boolean {
  if (transport) return transport.mode === "relay";
  if (host?.isRelay === true) return true;
  if (profile?.isRelay === true) return true;
  return false;
}

export interface ProfileCatalogEnvelope {
  ok: boolean;
  revision: number;
  profiles: ProfileEntry[];
  error: string | null;
}

export interface DiscoveredHost {
  hostName: string;
  pin: string;
  port: number;
  endpoints: string[];
}

export interface ClientPairingSnapshot {
  discovering: boolean;
  hosts: DiscoveredHost[];
  waitingHost: string | null;
  completedHost: string | null;
  error: string | null;
}

export type HostPage =
  | { kind: "list" }
  | { kind: "details"; target: HostTarget }
  | { kind: "transport"; target: HostTarget }
  | { kind: "devices"; target: HostTarget }
  | { kind: "projects"; target: HostTarget }
  | { kind: "pairHost"; target: HostTarget; returnTo: PairReturn }
  | { kind: "pairClient" }
  | { kind: "edit"; profile: ProfileEntry }
  | { kind: "remove"; profile: ProfileEntry }
  | { kind: "name"; target: HostTarget; projectId: string | null; currentName: string };

export function isSubdialogPage(page: HostPage): boolean {
  return (
    page.kind === "pairHost" ||
    page.kind === "pairClient" ||
    page.kind === "edit" ||
    page.kind === "remove" ||
    page.kind === "name"
  );
}

export function targetsEqual(a: HostTarget, b: HostTarget): boolean {
  if (a.kind !== b.kind) return false;
  if (a.kind === "remote" && b.kind === "remote") return a.profileId === b.profileId;
  return true;
}

export function findHostForTarget(snapshot: WorkspaceBridgeSnapshot, target: HostTarget): HostSummary | null {
  const hosts = snapshot.hosts ?? [];
  if (target.kind === "local") {
    return (
      hosts.find((h) => h.key === ":local" || (h as HostSummary & { isLocal?: boolean }).isLocal === true) ??
      hosts.find((h) => h.primary) ??
      hosts[0] ??
      null
    );
  }
  if (target.kind === "attached") {
    return hosts.find((h) => h.key === ":attached" || (h as HostSummary & { isAttached?: boolean }).isAttached === true) ?? null;
  }
  return (
    hosts.find((h) => {
      const pid = (h as HostSummary & { profileId?: string | null }).profileId;
      return pid === target.profileId || h.key === target.profileId;
    }) ?? null
  );
}

export function parseProfileCatalog(raw: string): ProfileCatalogEnvelope {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") {
      return { ok: false, revision: 0, profiles: [], error: "Invalid profile catalog" };
    }
    const profiles = Array.isArray(parsed.profiles)
      ? parsed.profiles.flatMap((item) => {
          if (typeof item !== "object" || item === null) return [];
          const entry = item as Record<string, unknown>;
          const id = asString(entry.id);
          if (!id) return [];
          return [{
            id,
            label: asString(entry.label) ?? id,
            endpointText: asString(entry.endpointText) ?? "",
            endpointHint: asString(entry.endpointHint),
            addressLocked: entry.addressLocked === true,
            isPaired: entry.isPaired === true,
            isRelay: entry.isRelay === true,
          }];
        })
      : [];
    return {
      ok: parsed.ok === true,
      revision: typeof parsed.revision === "number" ? parsed.revision : 0,
      profiles,
      error: asString(parsed.error),
    };
  } catch {
    return { ok: false, revision: 0, profiles: [], error: "Invalid profile catalog" };
  }
}

export function parseClientPairingSnapshot(raw: string): ClientPairingSnapshot {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") {
      return { discovering: false, hosts: [], waitingHost: null, completedHost: null, error: null };
    }
    const hosts = Array.isArray(parsed.hosts)
      ? parsed.hosts.flatMap((item) => {
          if (typeof item !== "object" || item === null) return [];
          const entry = item as Record<string, unknown>;
          const pin = asString(entry.pin);
          if (!pin) return [];
          return [{
            hostName: asString(entry.hostName) ?? "",
            pin,
            port: typeof entry.port === "number" ? entry.port : 0,
            endpoints: Array.isArray(entry.endpoints) ? entry.endpoints.filter((ep): ep is string => typeof ep === "string") : [],
          }];
        })
      : [];
    return {
      discovering: parsed.discovering === true,
      hosts,
      waitingHost: asString(parsed.waitingHost),
      completedHost: asString(parsed.completedHost),
      error: asString(parsed.error),
    };
  } catch {
    return { discovering: false, hosts: [], waitingHost: null, completedHost: null, error: null };
  }
}
