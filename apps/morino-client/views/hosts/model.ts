import type { HostSummary, WorkspaceBridgeSnapshot } from "morino-client/native";

export type HostPhase = "connected" | "syncing" | "connecting" | "reconnecting" | "disconnected" | "unsupported";
export type HostTone = "done" | "running" | "error" | "idle";
export type LatencyTone = "done" | "warning" | "error" | "idle";

export interface HostColorPreset {
  key: "green" | "blue" | "amber" | "cyan" | "violet" | "rose";
  labelKey: string;
  lightHex: string;
  darkHex: string;
}

/** Semantic host identification palette sourced from `apps/morino-client/theme.json`. */
export const HOST_COLOR_PRESETS: readonly HostColorPreset[] = [
  { key: "green", labelKey: "navigator-host-color-green", lightHex: "#1a7f49", darkHex: "#45c985" },
  { key: "blue", labelKey: "navigator-host-color-blue", lightHex: "#32649c", darkHex: "#8db6e2" },
  { key: "amber", labelKey: "navigator-host-color-amber", lightHex: "#975a26", darkHex: "#e1ad78" },
  { key: "cyan", labelKey: "navigator-host-color-cyan", lightHex: "#287482", darkHex: "#7cc6ce" },
  { key: "violet", labelKey: "navigator-host-color-violet", lightHex: "#704b9e", darkHex: "#bb9ce3" },
  { key: "rose", labelKey: "navigator-host-color-rose", lightHex: "#974b70", darkHex: "#d9a0bc" },
] as const;

export function normalizeHex(raw: string | null | undefined): string | null {
  const cleaned = String(raw ?? "").trim().replace(/^#/, "");
  if (/^[0-9a-fA-F]{3}$/.test(cleaned)) {
    return `#${cleaned.split("").map((c) => c + c).join("").toLowerCase()}`;
  }
  if (/^[0-9a-fA-F]{6}$/.test(cleaned)) {
    return `#${cleaned.toLowerCase()}`;
  }
  return null;
}

export function contrastCheckColor(hex: string): string {
  const norm = normalizeHex(hex) ?? "#32649c";
  const value = Number.parseInt(norm.slice(1), 16);
  const r = (value >> 16) & 255;
  const g = (value >> 8) & 255;
  const b = value & 255;
  const lin = (c: number) => {
    const s = c / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  const lum = 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
  return lum > 0.45 ? "#1c1c1e" : "#ffffff";
}

export function hostColorPresetHex(key: HostColorPreset["key"], isDark: boolean): string {
  const preset = HOST_COLOR_PRESETS.find((item) => item.key === key) ?? HOST_COLOR_PRESETS[1]!;
  return isDark ? preset.darkHex : preset.lightHex;
}

/**
 * Resolves a stored host color (`"preset:<key>"`, `"<key>"`, or `"#RRGGBB"`)
 * to a concrete CSS hex string adapted for light/dark appearance.
 */
export function resolveHostDotColor(
  color: string | null | undefined,
  hostIndex = 0,
  isDark = false,
): string {
  const raw = String(color ?? "").trim().toLowerCase();
  if (raw.startsWith("preset:")) {
    const key = raw.slice("preset:".length);
    const match = HOST_COLOR_PRESETS.find((item) => item.key === key);
    if (match) return isDark ? match.darkHex : match.lightHex;
  }
  const directPreset = HOST_COLOR_PRESETS.find((item) => item.key === raw);
  if (directPreset) return isDark ? directPreset.darkHex : directPreset.lightHex;
  const hex = normalizeHex(raw);
  if (hex) return hex;
  const normalizedIdx = Number.isFinite(hostIndex) && hostIndex >= 0 ? Math.floor(hostIndex) : 0;
  const fallback = HOST_COLOR_PRESETS[normalizedIdx % HOST_COLOR_PRESETS.length]!;
  return isDark ? fallback.darkHex : fallback.lightHex;
}

export function presetKeyFromStoredColor(color: string | null | undefined): HostColorPreset["key"] | null {
  const raw = String(color ?? "").trim().toLowerCase();
  const candidate = raw.startsWith("preset:") ? raw.slice("preset:".length) : raw;
  const match = HOST_COLOR_PRESETS.find((item) => item.key === candidate);
  return match ? match.key : null;
}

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

export function latencyToneToken(tone: LatencyTone): "status-done" | "status-warning" | "status-error" | "icon" {
  switch (tone) {
    case "done":
      return "status-done";
    case "warning":
      return "status-warning";
    case "error":
      return "status-error";
    case "idle":
    default:
      return "icon";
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
  bootstrapRelays: string[];
}

export interface PendingPair {
  requestId: string;
  deviceName: string;
  verificationCode: string;
}

export interface PairedDevice {
  deviceId: string;
  deviceName: string;
  pairedAtUnix: number;
  connected: boolean;
}

export type RelayProviderKind = "morino_relay" | "tailscale";

export type RelayStatus =
  | { state: "disabled" }
  | { state: "connecting" }
  | { state: "needs_auth"; authUrl: string }
  | { state: "connected"; endpointSummary: string }
  | { state: "reconnecting"; attempt: number; lastError: string | null }
  | { state: "error"; message: string };

export type StandbyPolicy =
  | { mode: "auto" }
  | { mode: "disabled" }
  | { mode: "custom"; cap: number };

export interface DirectTransportSnapshot {
  enabled: boolean;
  listeningPort: number | null;
  endpoints: string[];
  advertiseHosts: string[];
  managedByEnv: boolean;
  discoveryActive: boolean;
  discoveryMdns: boolean;
  discoveryUdpPort: number;
}

export interface HostTransportEntryStatus {
  id: string;
  canonicalKeyShort: string;
  label: string;
  provider: RelayProviderKind;
  enabled: boolean;
  allowP2p: boolean;
  priority: number;
  standbyPolicy: StandbyPolicy;
  standbyCap: number;
  managedByEnv: boolean;
  secretConfigured: boolean;
  url: string | null;
  publicUrl: string | null;
  hostname: string | null;
  tailnetId: string | null;
  needsHostAuth: boolean;
  hostAuthUrl: string | null;
  enrollmentKind: "implicit" | "upstream_auth";
  enrollmentLabel: string | null;
  enrollmentUrl: string | null;
  status: RelayStatus;
}

export interface HostTransportsSnapshot {
  routeRevision: number;
  direct: DirectTransportSnapshot;
  transports: HostTransportEntryStatus[];
  pairedDeviceCount: number;
}

export interface TransportsEnvelope {
  ok: boolean;
  error: string | null;
  transports: HostTransportsSnapshot | null;
}

export interface TransportUpsertEnvelope {
  ok: boolean;
  error: string | null;
  endpointId: string | null;
  reused: boolean;
  transports: HostTransportsSnapshot | null;
}

export type HostUpdateState =
  | { state: "idle" }
  | { state: "checking" }
  | { state: "up_to_date" }
  | { state: "available"; latestVersion: string; releaseNotes: string | null }
  | { state: "downloading"; latestVersion: string; downloadedBytes: number; totalBytes: number | null }
  | { state: "installing"; latestVersion: string }
  | { state: "restarting"; latestVersion: string }
  | { state: "failed"; message: string };

export interface HostUpdateSnapshot {
  currentVersion: string;
  channel: string;
  target: string;
  installMode: string;
  canUpgrade: boolean;
  state: HostUpdateState;
  lastCheckedAtUnix: number | null;
}

export interface HostUpdateEnvelope {
  ok: boolean;
  error: string | null;
  update: HostUpdateSnapshot | null;
}

export type AgentProbeStatus = "unknown" | "ready" | "unavailable";

export interface AgentProbe {
  status: AgentProbeStatus;
  version: string | null;
  resolvedPath: string | null;
  error: string | null;
}

export interface AgentEnvEntry {
  key: string;
  value: string;
}

export type SessionAgentKind = "builtin" | "custom_acp";

export interface SessionAgentConfig {
  id: string;
  label: string;
  kind: SessionAgentKind;
  protocol: string;
  enabled: boolean;
  executable: string;
  args: string[];
  env: AgentEnvEntry[];
  supportsSystemPrompt: boolean;
  defaultBin: string;
  envVar: string | null;
  probe: AgentProbe;
}

export interface AgentPreset {
  id: string;
  name: string;
  agent: string;
  model: string;
  thinking: string;
  mode: string;
  systemPrompt: string;
  whenToUse: string;
  isDefault: boolean;
}

export type TerminalAgentKind = "builtin" | "custom";

export interface TerminalAgentConfig {
  id: string;
  label: string;
  kind: TerminalAgentKind;
  enabled: boolean;
  executable: string;
  args: string[];
  env: AgentEnvEntry[];
  defaultBin: string;
  envVar: string | null;
  exactResume: boolean;
  order: number;
  probe: AgentProbe;
}

export type NamingSource =
  | { kind: "session_agent" }
  | { kind: "agent"; agent: string; model: string; thinking: string }
  | { kind: "preset"; preset: string };

export interface NamingStatus {
  available: boolean;
  reason: string | null;
}

export interface NamingConfig {
  enabled: boolean;
  source: NamingSource;
  status: NamingStatus;
}

export interface HostAgentsSnapshot {
  schema: number;
  sessionAgents: SessionAgentConfig[];
  presets: AgentPreset[];
  terminalAgents: TerminalAgentConfig[];
  naming: NamingConfig | null;
}

export interface HostAgentsEnvelope {
  ok: boolean;
  error: string | null;
  agents: HostAgentsSnapshot | null;
}

export type AgentsTab = "session" | "presets" | "terminal";

export interface PairingStatus {
  active: PairingSession | null;
  pending: PendingPair | null;
  devices: PairedDevice[];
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
    case "connected": return "shell-status-live";
    case "syncing": return "shell-syncing";
    case "reconnecting": return "shell-reconnecting";
    case "connecting": return "workspace-loading";
    case "unsupported":
    case "disconnected": return "shell-not-connected";
    default: return "shell-not-connected";
  }
}

/** Rust `hosts/details.rs::phase_message` keys for Host Selector Menu & tooltips. */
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

export function hostStatusPill(host: HostSummary | null | undefined): {
  kind: "online" | "auth" | "connecting" | "offline";
  label: string;
  tone: "done" | "warning" | "running" | "error" | "muted";
  dot: boolean;
} {
  if (!host) {
    return { kind: "offline", label: "Offline", tone: "error", dot: true };
  }
  if (host.connected) {
    return { kind: "online", label: "Online", tone: "done", dot: true };
  }
  if (host.upstreamAuthEndpointId) {
    return { kind: "auth", label: "Auth", tone: "warning", dot: false };
  }
  if (host.phase === "connecting" || host.phase === "reconnecting" || host.phase === "syncing" || host.connecting) {
    return {
      kind: "connecting",
      label: host.phase === "reconnecting" ? "Reconnecting" : "Connecting",
      tone: "running",
      dot: true,
    };
  }
  return { kind: "offline", label: "Offline", tone: "error", dot: true };
}

export function installModeLabel(mode: string | null | undefined): string {
  switch (mode) {
    case "standalone_supervised":
      return "Hot reload";
    case "bundled_desktop":
      return "App restart";
    case "container":
      return "Container";
    default:
      return "External";
  }
}

/**
 * Returns true when viewing the desktop app's own local daemon (bundled desktop
 * build or unmanaged local dev daemon), whose version and update channel are
 * managed by the desktop app's Settings → About & Updates rather than Host Details.
 * Independently supervised (`standalone_supervised`) and containerized (`container`)
 * local daemons remain manageable here, as do all remote hosts and mobile views.
 */
export function isLocalDesktopAppDaemon(
  target: HostTarget,
  host: HostSummary | null,
  update: HostUpdateSnapshot | null,
  isDesktop: boolean,
): boolean {
  if (!isDesktop) return false;
  const isLocal = target.kind === "local" || host?.isLocal === true;
  if (!isLocal) return false;
  const mode = (update?.installMode || host?.installMode || "").trim().toLowerCase();
  return mode !== "standalone_supervised" && mode !== "container";
}

export function normalizeVersionLabel(raw: string | null | undefined): string {
  if (!raw) return "—";
  return raw.startsWith("v") ? raw : `v${raw}`;
}

/** Keeps compact upgrade pills readable by collapsing `-nightly.<digits>` to `-nightly`. */
export function shortenUpdateVersion(version: string, compact: boolean): string {
  const raw = version.trim().replace(/^v/, "");
  if (!compact) return raw;
  return raw.replace(/-nightly\.\d+(?:\.\d+)*$/, "-nightly");
}

export function hostMenuEntries(snapshot: WorkspaceBridgeSnapshot): HostMenuEntry[] {
  const hosts = snapshot.hosts ?? [];
  return hosts.map((host: HostSummary) => {
    const phase = normalizePhase(host.phase, host.connected, host.connecting);
    const workspaces = (snapshot.workspaces ?? []).filter(
      (ws) => ws.hostKey === host.key && !(ws as typeof ws & { archived?: boolean }).archived,
    ).length;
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
    expiresInSecs: typeof data.expires_in_secs === "number"
      ? data.expires_in_secs
      : typeof data.expiresInSecs === "number"
        ? data.expiresInSecs
        : 0,
    bootstrapRelays: Array.isArray(data.bootstrap_relays ?? data.bootstrapRelays)
      ? ((data.bootstrap_relays ?? data.bootstrapRelays) as unknown[]).filter((item): item is string => typeof item === "string")
      : [],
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

function parseStandbyPolicy(raw: unknown): StandbyPolicy {
  if (typeof raw !== "object" || raw === null) return { mode: "auto" };
  const data = raw as Record<string, unknown>;
  if (data.mode === "disabled") return { mode: "disabled" };
  if (data.mode === "custom" && typeof data.cap === "number") {
    return { mode: "custom", cap: data.cap };
  }
  return { mode: "auto" };
}

export function parseHostTransportsSnapshot(raw: unknown): HostTransportsSnapshot | null {
  if (typeof raw !== "object" || raw === null) return null;
  const data = raw as Record<string, unknown>;
  const directRaw = (typeof data.direct === "object" && data.direct !== null
    ? data.direct
    : {}) as Record<string, unknown>;
  const transports: HostTransportEntryStatus[] = Array.isArray(data.transports)
    ? data.transports.flatMap((item) => {
        if (typeof item !== "object" || item === null) return [];
        const entry = item as Record<string, unknown>;
        const id = asString(entry.id);
        if (!id) return [];
        const providerRaw = asString(entry.provider);
        const provider: RelayProviderKind = providerRaw === "tailscale" ? "tailscale" : "morino_relay";
        const enrollmentRaw = (typeof entry.enrollment === "object" && entry.enrollment !== null
          ? entry.enrollment
          : {}) as Record<string, unknown>;
        const isUpstream = enrollmentRaw.kind === "upstream_auth";
        return [{
          id,
          canonicalKeyShort: asString(entry.canonical_key_short ?? entry.canonicalKeyShort) ?? "",
          label: asString(entry.label) ?? id,
          provider,
          enabled: entry.enabled !== false,
          allowP2p: entry.allow_p2p !== false,
          priority: typeof entry.priority === "number" ? entry.priority : 0,
          standbyPolicy: parseStandbyPolicy(entry.standby_policy ?? entry.standbyPolicy),
          standbyCap: typeof entry.standby_cap === "number" ? entry.standby_cap : 0,
          managedByEnv: entry.managed_by_env === true,
          secretConfigured: entry.secret_configured === true,
          url: asString(entry.url),
          publicUrl: asString(entry.public_url ?? entry.publicUrl),
          hostname: asString(entry.hostname),
          tailnetId: asString(entry.tailnet_id ?? entry.tailnetId),
          needsHostAuth: entry.needs_host_auth === true,
          hostAuthUrl: asString(entry.host_auth_url ?? entry.hostAuthUrl),
          enrollmentKind: isUpstream ? "upstream_auth" : "implicit",
          enrollmentLabel: isUpstream ? asString(enrollmentRaw.network_label ?? enrollmentRaw.networkLabel) : null,
          enrollmentUrl: isUpstream ? asString(enrollmentRaw.upstream_url ?? enrollmentRaw.upstreamUrl) : null,
          status: parseRelayStatus(entry.status),
        }];
      })
    : [];
  return {
    routeRevision: typeof data.route_revision === "number" ? data.route_revision : 0,
    direct: {
      enabled: directRaw.enabled !== false,
      listeningPort: typeof directRaw.listening_port === "number" ? directRaw.listening_port : null,
      endpoints: Array.isArray(directRaw.endpoints)
        ? directRaw.endpoints.filter((ep): ep is string => typeof ep === "string")
        : [],
      advertiseHosts: Array.isArray(directRaw.advertise_hosts)
        ? directRaw.advertise_hosts.filter((ep): ep is string => typeof ep === "string")
        : [],
      managedByEnv: directRaw.managed_by_env === true,
      discoveryActive: directRaw.discovery_active === true,
      discoveryMdns: directRaw.discovery_mdns === true,
      discoveryUdpPort: typeof directRaw.discovery_udp_port === "number" ? directRaw.discovery_udp_port : 47878,
    },
    transports,
    pairedDeviceCount: typeof data.paired_device_count === "number" ? data.paired_device_count : 0,
  };
}

export function parseTransportsEnvelope(raw: string): TransportsEnvelope {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") {
      return { ok: false, error: "Invalid transport response", transports: null };
    }
    return {
      ok: parsed.ok === true,
      error: asString(parsed.error),
      transports: parseHostTransportsSnapshot(parsed.transports),
    };
  } catch {
    return { ok: false, error: "Invalid transport response", transports: null };
  }
}

export function parseTransportUpsertEnvelope(raw: string): TransportUpsertEnvelope {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") {
      return { ok: false, error: "Invalid transport response", endpointId: null, reused: false, transports: null };
    }
    return {
      ok: parsed.ok === true,
      error: asString(parsed.error),
      endpointId: asString(parsed.endpointId),
      reused: parsed.reused === true,
      transports: parseHostTransportsSnapshot(parsed.transports),
    };
  } catch {
    return { ok: false, error: "Invalid transport response", endpointId: null, reused: false, transports: null };
  }
}

export function parseHostUpdateSnapshot(raw: unknown): HostUpdateSnapshot | null {
  if (typeof raw !== "object" || raw === null) return null;
  const data = raw as Record<string, unknown>;
  const stateRaw = (typeof data.state === "object" && data.state !== null
    ? data.state
    : {}) as Record<string, unknown>;
  let state: HostUpdateState = { state: "idle" };
  switch (stateRaw.state) {
    case "checking":
      state = { state: "checking" };
      break;
    case "up_to_date":
      state = { state: "up_to_date" };
      break;
    case "available":
      state = {
        state: "available",
        latestVersion: asString(stateRaw.latest_version) ?? "",
        releaseNotes: asString(stateRaw.release_notes),
      };
      break;
    case "downloading":
      state = {
        state: "downloading",
        latestVersion: asString(stateRaw.latest_version) ?? "",
        downloadedBytes: typeof stateRaw.downloaded_bytes === "number" ? stateRaw.downloaded_bytes : 0,
        totalBytes: typeof stateRaw.total_bytes === "number" ? stateRaw.total_bytes : null,
      };
      break;
    case "installing":
      state = { state: "installing", latestVersion: asString(stateRaw.latest_version) ?? "" };
      break;
    case "restarting":
      state = { state: "restarting", latestVersion: asString(stateRaw.latest_version) ?? "" };
      break;
    case "failed":
      state = { state: "failed", message: asString(stateRaw.message) ?? "" };
      break;
    default:
      state = { state: "idle" };
      break;
  }
  return {
    currentVersion: asString(data.current_version) ?? "",
    channel: asString(data.channel) ?? "stable",
    target: asString(data.target) ?? "",
    installMode: asString(data.install_mode) ?? "external",
    canUpgrade: data.can_upgrade === true,
    state,
    lastCheckedAtUnix: typeof data.last_checked_at_unix === "number" ? data.last_checked_at_unix : null,
  };
}

export function parseHostUpdateEnvelope(raw: string): HostUpdateEnvelope {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") {
      return { ok: false, error: "Invalid update response", update: null };
    }
    return {
      ok: parsed.ok === true,
      error: asString(parsed.error),
      update: parseHostUpdateSnapshot(parsed.update),
    };
  } catch {
    return { ok: false, error: "Invalid update response", update: null };
  }
}

function emptyProbe(): AgentProbe {
  return { status: "unknown", version: null, resolvedPath: null, error: null };
}

function parseAgentProbe(raw: unknown): AgentProbe {
  if (typeof raw !== "object" || raw === null) return emptyProbe();
  const data = raw as Record<string, unknown>;
  const statusRaw = asString(data.status);
  const status: AgentProbeStatus =
    statusRaw === "ready" || statusRaw === "unavailable" ? statusRaw : "unknown";
  return {
    status,
    version: asString(data.version),
    resolvedPath: asString(data.resolved_path ?? data.resolvedPath),
    error: asString(data.error),
  };
}

function parseEnvEntries(raw: unknown): AgentEnvEntry[] {
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((item) => {
    if (typeof item !== "object" || item === null) return [];
    const entry = item as Record<string, unknown>;
    const key = asString(entry.key);
    if (key === null) return [];
    return [{ key, value: asString(entry.value) ?? "" }];
  });
}

function parseStringList(raw: unknown): string[] {
  return Array.isArray(raw)
    ? raw.filter((item): item is string => typeof item === "string")
    : [];
}

function parseSessionAgentConfig(raw: unknown): SessionAgentConfig | null {
  if (typeof raw !== "object" || raw === null) return null;
  const data = raw as Record<string, unknown>;
  const id = asString(data.id);
  if (!id) return null;
  const kindRaw = asString(data.kind);
  const kind: SessionAgentKind = kindRaw === "custom_acp" ? "custom_acp" : "builtin";
  return {
    id,
    label: asString(data.label) ?? id,
    kind,
    protocol: asString(data.protocol) ?? (kind === "custom_acp" ? "acp" : "custom"),
    enabled: data.enabled !== false,
    executable: asString(data.executable) ?? "",
    args: parseStringList(data.args),
    env: parseEnvEntries(data.env),
    supportsSystemPrompt: data.supports_system_prompt === true || data.supportsSystemPrompt === true,
    defaultBin: asString(data.default_bin ?? data.defaultBin) ?? "",
    envVar: asString(data.env_var ?? data.envVar),
    probe: parseAgentProbe(data.probe),
  };
}

function parseAgentPreset(raw: unknown): AgentPreset | null {
  if (typeof raw !== "object" || raw === null) return null;
  const data = raw as Record<string, unknown>;
  const id = asString(data.id);
  if (!id) return null;
  return {
    id,
    name: asString(data.name) ?? id,
    agent: asString(data.agent) ?? "",
    model: asString(data.model) ?? "",
    thinking: asString(data.thinking) ?? "",
    mode: asString(data.mode) ?? "",
    systemPrompt: asString(data.system_prompt ?? data.systemPrompt) ?? "",
    whenToUse: asString(data.when_to_use ?? data.whenToUse) ?? "",
    isDefault: data.is_default === true || data.isDefault === true,
  };
}

function parseTerminalAgentConfig(raw: unknown): TerminalAgentConfig | null {
  if (typeof raw !== "object" || raw === null) return null;
  const data = raw as Record<string, unknown>;
  const id = asString(data.id);
  if (!id) return null;
  const kind: TerminalAgentKind = asString(data.kind) === "custom" ? "custom" : "builtin";
  return {
    id,
    label: asString(data.label) ?? id,
    kind,
    enabled: data.enabled !== false,
    executable: asString(data.executable) ?? "",
    args: parseStringList(data.args),
    env: parseEnvEntries(data.env),
    defaultBin: asString(data.default_bin ?? data.defaultBin) ?? "",
    envVar: asString(data.env_var ?? data.envVar),
    exactResume: data.exact_resume === true || data.exactResume === true,
    order: typeof data.order === "number" ? data.order : 0,
    probe: parseAgentProbe(data.probe),
  };
}

export function parseNamingConfig(raw: unknown): NamingConfig | null {
  if (typeof raw !== "object" || raw === null) return null;
  const data = raw as Record<string, unknown>;
  if (typeof data.status !== "object" || data.status === null) return null;
  const statusData = data.status as Record<string, unknown>;
  if (typeof statusData.available !== "boolean") return null;

  const rawSource =
    typeof data.source === "object" && data.source !== null
      ? (data.source as Record<string, unknown>)
      : {};
  let source: NamingSource;
  if (rawSource.kind === "agent") {
    source = {
      kind: "agent",
      agent: asString(rawSource.agent) ?? "",
      model: asString(rawSource.model) ?? "",
      thinking: asString(rawSource.thinking) ?? "",
    };
  } else if (rawSource.kind === "preset") {
    source = {
      kind: "preset",
      preset: asString(rawSource.preset) ?? "",
    };
  } else {
    source = { kind: "session_agent" };
  }

  return {
    enabled: data.enabled === true,
    source,
    status: {
      available: statusData.available,
      reason: asString(statusData.reason),
    },
  };
}

export function parseHostAgentsSnapshot(raw: unknown): HostAgentsSnapshot | null {
  if (typeof raw !== "object" || raw === null) return null;
  const data = raw as Record<string, unknown>;
  const sessionAgents = Array.isArray(data.session_agents ?? data.sessionAgents)
    ? ((data.session_agents ?? data.sessionAgents) as unknown[]).flatMap((item) => {
        const parsed = parseSessionAgentConfig(item);
        return parsed ? [parsed] : [];
      })
    : [];
  const presets = Array.isArray(data.presets)
    ? data.presets.flatMap((item) => {
        const parsed = parseAgentPreset(item);
        return parsed ? [parsed] : [];
      })
    : [];
  const terminalAgents = Array.isArray(data.terminal_agents ?? data.terminalAgents)
    ? ((data.terminal_agents ?? data.terminalAgents) as unknown[]).flatMap((item) => {
        const parsed = parseTerminalAgentConfig(item);
        return parsed ? [parsed] : [];
      })
    : [];
  return {
    schema: typeof data.schema === "number" ? data.schema : 0,
    sessionAgents,
    presets,
    terminalAgents,
    naming: parseNamingConfig(data.naming),
  };
}

export function parseHostAgentsEnvelope(raw: string): HostAgentsEnvelope {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") {
      return { ok: false, error: "Invalid agents response", agents: null };
    }
    return {
      ok: parsed.ok === true,
      error: asString(parsed.error),
      agents: parseHostAgentsSnapshot(parsed.agents),
    };
  } catch {
    return { ok: false, error: "Invalid agents response", agents: null };
  }
}

function envToWire(entries: AgentEnvEntry[]): Array<{ key: string; value: string }> {
  return entries
    .filter((entry) => entry.key.trim().length > 0)
    .map((entry) => ({ key: entry.key.trim(), value: entry.value }));
}

export function sessionAgentToWire(agent: SessionAgentConfig): Record<string, unknown> {
  return {
    id: agent.id.trim(),
    label: agent.label.trim(),
    kind: agent.kind,
    protocol: agent.protocol,
    enabled: agent.enabled,
    executable: agent.executable.trim(),
    args: agent.args,
    env: envToWire(agent.env),
    supports_system_prompt: agent.supportsSystemPrompt,
    default_bin: agent.defaultBin,
    env_var: agent.envVar && agent.envVar.trim().length > 0 ? agent.envVar.trim() : null,
    probe: { status: agent.probe.status },
  };
}

export function agentPresetToWire(preset: AgentPreset): Record<string, unknown> {
  return {
    id: preset.id.trim(),
    name: preset.name.trim(),
    agent: preset.agent.trim(),
    model: preset.model.trim(),
    thinking: preset.thinking.trim(),
    mode: preset.mode.trim(),
    system_prompt: preset.systemPrompt,
    when_to_use: preset.whenToUse.trim(),
    is_default: preset.isDefault,
  };
}

export function terminalAgentToWire(agent: TerminalAgentConfig): Record<string, unknown> {
  return {
    id: agent.id.trim(),
    label: agent.label.trim(),
    kind: agent.kind,
    enabled: agent.enabled,
    executable: agent.executable.trim(),
    args: agent.args,
    env: envToWire(agent.env),
    default_bin: agent.defaultBin,
    env_var: agent.envVar && agent.envVar.trim().length > 0 ? agent.envVar.trim() : null,
    exact_resume: agent.exactResume,
    order: agent.order,
    probe: { status: agent.probe.status },
  };
}

export function namingUpdateToWire(
  enabled: boolean,
  source: NamingSource,
): Record<string, unknown> {
  if (source.kind === "agent") {
    const payload: Record<string, unknown> = {
      kind: "agent",
      agent: source.agent.trim(),
    };
    const model = source.model.trim();
    const thinking = source.thinking.trim();
    if (model.length > 0) payload.model = model;
    if (thinking.length > 0) payload.thinking = thinking;
    return { enabled, source: payload };
  }
  if (source.kind === "preset") {
    return {
      enabled,
      source: {
        kind: "preset",
        preset: source.preset.trim(),
      },
    };
  }
  return {
    enabled,
    source: { kind: "session_agent" },
  };
}

export function isPresetReferencedByNaming(
  snapshot: HostAgentsSnapshot | null | undefined,
  presetId: string | null | undefined,
): boolean {
  return Boolean(
    presetId &&
      snapshot?.naming?.source.kind === "preset" &&
      snapshot.naming.source.preset === presetId,
  );
}

export function isAgentReferencedByNaming(
  snapshot: HostAgentsSnapshot | null | undefined,
  agentId: string | null | undefined,
): boolean {
  return Boolean(
    agentId &&
      snapshot?.naming?.source.kind === "agent" &&
      snapshot.naming.source.agent === agentId,
  );
}

export function eligibleNamingAgents(
  snapshot: HostAgentsSnapshot | null | undefined,
): SessionAgentConfig[] {
  return (snapshot?.sessionAgents ?? []).filter((agent) => agent.kind === "builtin");
}

export function eligibleNamingPresets(
  snapshot: HostAgentsSnapshot | null | undefined,
): AgentPreset[] {
  const builtinIds = new Set(eligibleNamingAgents(snapshot).map((agent) => agent.id));
  return (snapshot?.presets ?? []).filter((preset) => builtinIds.has(preset.agent));
}

export function newSessionAgentDraft(): SessionAgentConfig {
  return {
    id: "",
    label: "",
    kind: "custom_acp",
    protocol: "acp",
    enabled: true,
    executable: "",
    args: [],
    env: [],
    supportsSystemPrompt: false,
    defaultBin: "",
    envVar: null,
    probe: emptyProbe(),
  };
}

export function newAgentPresetDraft(agent = ""): AgentPreset {
  return {
    id: "",
    name: "",
    agent,
    model: "",
    thinking: "",
    mode: "",
    systemPrompt: "",
    whenToUse: "",
    isDefault: false,
  };
}

export function newTerminalAgentDraft(): TerminalAgentConfig {
  return {
    id: "",
    label: "",
    kind: "custom",
    enabled: true,
    executable: "",
    args: [],
    env: [],
    defaultBin: "",
    envVar: null,
    exactResume: false,
    order: 0,
    probe: emptyProbe(),
  };
}

export function formatArgsText(args: string[]): string {
  return args.join("\n");
}

export function parseArgsText(text: string): string[] {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
}

export function formatArgsLine(args: string[]): string {
  return args
    .map((arg) =>
      /[\s"'\\]/.test(arg) || arg.length === 0
        ? `"${arg.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`
        : arg,
    )
    .join(" ");
}

export function parseArgsLine(text: string): string[] {
  const args: string[] = [];
  let current = "";
  let inToken = false;
  let quote: '"' | "'" | null = null;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i]!;
    if (quote) {
      if (ch === quote) {
        quote = null;
      } else if (quote === '"' && ch === "\\" && i + 1 < text.length) {
        i += 1;
        current += text[i]!;
      } else {
        current += ch;
      }
      inToken = true;
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      inToken = true;
      continue;
    }
    if (ch === "\\" && i + 1 < text.length) {
      i += 1;
      current += text[i]!;
      inToken = true;
      continue;
    }
    if (/\s/.test(ch)) {
      if (inToken) {
        args.push(current);
        current = "";
        inToken = false;
      }
      continue;
    }
    current += ch;
    inToken = true;
  }
  if (inToken) {
    args.push(current);
  }
  return args;
}

export function compactProbeVersion(version: string | null | undefined): string | null {
  const trimmed = version?.trim();
  if (!trimmed) return null;
  return trimmed.length > 36 ? `${trimmed.slice(0, 35)}…` : trimmed;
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
          pairedAtUnix: typeof entry.paired_at_unix === "number" ? entry.paired_at_unix : 0,
          connected: entry.connected === true,
        }];
      })
    : [];
  return {
    active: parseSession(data.active),
    pending: parsePending(data.pending),
    devices,
  };
}

export function parsePairingEnvelope(raw: string): PairingEnvelope {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") {
      return { ok: false, error: "Invalid pairing response", session: null, status: null };
    }
    return {
      ok: parsed.ok === true,
      error: asString(parsed.error),
      session: parseSession(parsed.session),
      status: parsePairingStatus(parsed.status),
    };
  } catch {
    return { ok: false, error: "Invalid pairing response", session: null, status: null };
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

export function parsePairingLinkPreview(
  uri: string,
): { valid: true; hostName: string | null } | { valid: false } | null {
  const trimmed = String(uri ?? "").trim();
  if (!trimmed) return null;
  if (!trimmed.toLowerCase().startsWith("morino-pair://v1?")) {
    return { valid: false };
  }
  const query = trimmed.slice(trimmed.indexOf("?") + 1);
  const match = query.match(/(?:^|&)name=([^&]+)/);
  if (!match) return { valid: true, hostName: null };
  try {
    const decoded = decodeURIComponent(match[1]!.replace(/\+/g, " ")).trim();
    return { valid: true, hostName: decoded || null };
  } catch {
    return { valid: true, hostName: match[1]!.trim() || null };
  }
}

function normalizeUrlForKey(raw: string): string {
  return raw.trim().toLowerCase().replace(/\/+$/, "");
}

/** Lightweight client-side preview key matching existing channel URL/hostname hints. */
export function computePreviewDedupKey(input: {
  provider: RelayProviderKind;
  url?: string;
  publicUrl?: string;
  hostname?: string;
  tailnet?: string;
}): string | null {
  if (input.provider === "tailscale") {
    const host = (input.hostname ?? "").trim().toLowerCase();
    if (!host) return null;
    const net = (input.tailnet ?? "").trim().toLowerCase();
    return net ? `ts:${host}.${net}` : `ts:${host}`;
  }
  const base = normalizeUrlForKey(input.publicUrl || input.url || "");
  if (!base) return null;
  try {
    const withoutScheme = base.replace(/^https?:\/\//, "").replace(/^wss?:\/\//, "");
    return `relay:${withoutScheme}`;
  } catch {
    return `relay:${base}`;
  }
}

export type HostTarget =
  | { kind: "local" }
  | { kind: "attached" }
  | { kind: "remote"; profileId: string };

export type PairReturn = "list" | "details" | "devices";

export interface ProfileEntry {
  id: string;
  label: string;
  color: string | null;
  endpointText: string;
  addressLocked: boolean;
  isPaired: boolean;
}

export interface ProfileCatalogEnvelope {
  ok: boolean;
  revision: number;
  localColor: string | null;
  profiles: ProfileEntry[];
  error: string | null;
}

export type DiscoveryPermissionState = "waiting" | "granted" | "denied";

export interface DiscoveredHost {
  hostName: string;
  pin: string;
  port: number;
  endpoints: string[];
  pairingActive: boolean;
  backendIdShort: string | null;
}

export interface ClientPairingSnapshot {
  discovering: boolean;
  permissionState: DiscoveryPermissionState;
  hosts: DiscoveredHost[];
  waitingHost: string | null;
  completedHost: string | null;
  error: string | null;
}

export type HostPage =
  | { kind: "list" }
  | { kind: "details"; target: HostTarget }
  | { kind: "agents"; target: HostTarget }
  | { kind: "sessionAgentDetail"; target: HostTarget; agentId: string | null }
  | { kind: "presetDetail"; target: HostTarget; presetId: string | null }
  | { kind: "terminalAgentDetail"; target: HostTarget; agentId: string | null }
  | { kind: "host_transports"; target: HostTarget }
  | { kind: "direct_config"; target: HostTarget }
  | { kind: "transport_entry"; target: HostTarget; endpointId: string }
  | { kind: "devices"; target: HostTarget }
  | { kind: "projects"; target: HostTarget }
  | { kind: "pairHost"; target: HostTarget; returnTo: PairReturn }
  | { kind: "pairClient" }
  | { kind: "addTransport"; target: HostTarget; returnToPair?: boolean }
  | { kind: "tailscaleAuth"; target: HostTarget; scope: "host" | "client"; authUrl: string }
  | { kind: "edit"; target: HostTarget; profile: ProfileEntry | null }
  | { kind: "remove"; profile: ProfileEntry }
  | { kind: "upgradeHost"; target: HostTarget; targetVersion: string }
  | { kind: "name"; target: HostTarget; projectId: string | null; currentName: string };

export function isSubdialogPage(page: HostPage): boolean {
  return (
    page.kind === "pairHost" ||
    page.kind === "pairClient" ||
    page.kind === "addTransport" ||
    page.kind === "tailscaleAuth" ||
    page.kind === "edit" ||
    page.kind === "remove" ||
    page.kind === "upgradeHost" ||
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
      hosts.find((h) => h.key === ":local" || h.isLocal === true) ??
      hosts.find((h) => h.primary) ??
      hosts[0] ??
      null
    );
  }
  if (target.kind === "attached") {
    return hosts.find((h) => h.key === ":attached" || h.isAttached === true) ?? null;
  }
  return (
    hosts.find((h) => h.profileId === target.profileId || h.key === target.profileId) ?? null
  );
}

export function parseProfileCatalog(raw: string): ProfileCatalogEnvelope {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") {
      return { ok: false, revision: 0, localColor: null, profiles: [], error: "Invalid profile catalog" };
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
            color: asString(entry.color),
            endpointText: asString(entry.endpointText) ?? "",
            addressLocked: entry.addressLocked === true,
            isPaired: entry.isPaired === true,
          }];
        })
      : [];
    return {
      ok: parsed.ok === true,
      revision: typeof parsed.revision === "number" ? parsed.revision : 0,
      localColor: asString(parsed.localColor),
      profiles,
      error: asString(parsed.error),
    };
  } catch {
    return { ok: false, revision: 0, localColor: null, profiles: [], error: "Invalid profile catalog" };
  }
}

export function parseClientPairingSnapshot(raw: string): ClientPairingSnapshot {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") {
      return {
        discovering: false,
        permissionState: "waiting",
        hosts: [],
        waitingHost: null,
        completedHost: null,
        error: null,
      };
    }
    const permRaw = asString(parsed.permissionState);
    const permissionState: DiscoveryPermissionState =
      permRaw === "granted" || permRaw === "denied" ? permRaw : "waiting";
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
            endpoints: Array.isArray(entry.endpoints)
              ? entry.endpoints.filter((ep): ep is string => typeof ep === "string")
              : [],
            pairingActive: entry.pairingActive === true,
            backendIdShort: asString(entry.backendIdShort),
          }];
        })
      : [];
    return {
      discovering: parsed.discovering === true,
      permissionState,
      hosts,
      waitingHost: asString(parsed.waitingHost),
      completedHost: asString(parsed.completedHost),
      error: asString(parsed.error),
    };
  } catch {
    return {
      discovering: false,
      permissionState: "waiting",
      hosts: [],
      waitingHost: null,
      completedHost: null,
      error: null,
    };
  }
}
