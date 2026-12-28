import { open, test } from "nsh/test";
import type { HostSummary, WorkspaceBridgeSnapshot } from "morino-client/native";
import {
  activeConnectionBanner,
  computePreviewDedupKey,
  formatLatencyMs,
  hasLatency,
  hostMenuEntries,
  hostMenuPhaseLabelKey,
  hostPhaseLabelKey,
  hostPhaseTone,
  hostStatusPill,
  installModeLabel,
  latencyTone,
  latencyToneTextClass,
  normalizePairingCode,
  parseHostUpdateEnvelope,
  parsePairingEnvelope,
  parsePairingLinkPreview,
  parseTransportsEnvelope,
  pairingCodeMatches,
  resolveHostDotColor,
  selectedHostPhase,
  verifyPairingPin,
} from "@/hosts/model";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

function host(overrides: Partial<HostSummary> = {}): HostSummary {
  return {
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
    pairedDeviceCount: 0,
    hostIndex: 0,
    isLocal: true,
    isAttached: false,
    canEditHostName: true,
    color: "preset:green",
    appVersion: "0.2.3",
    installMode: "standalone_supervised",
    canUpgrade: true,
    updateChannel: "stable",
    upstreamAuthEndpointId: null,
    upstreamAuthLabel: null,
    upstreamAuthUrl: null,
    ...overrides,
  };
}

function snapshot(hosts: HostSummary[], linkPhase = "connected"): WorkspaceBridgeSnapshot {
  return {
    connected: linkPhase === "connected",
    linkPhase,
    status: linkPhase === "connected" ? "observing" : "connecting",
    serverHostname: "mini-texas",
    selectedWorkspaceKey: null,
    error: linkPhase === "connected" ? null : "connection refused",
    hosts,
    projects: [],
    workspaces: [],
    archivedProjects: [],
    archivedWorkspaces: [],
    archiveLoading: false,
    archiveError: null,
    archiveChips: [],
    archiveEntries: [],
    routeSyncSeq: 0,
  };
}

test("host selector entries, status pills and phases follow Rust connection state precedence", () => {
  const snap = snapshot([
    host(),
    host({
      key: "remote",
      label: "Remote",
      primary: false,
      hostname: "remote",
      connected: false,
      phase: "reconnecting",
      endpointKind: "pairedTls",
      endpointAddress: "10.0.0.2:47879",
      reconnectActive: true,
      error: "retrying",
    }),
    host({
      key: "auth",
      label: "Corp",
      primary: false,
      connected: false,
      phase: "disconnected",
      upstreamAuthEndpointId: "ep-ts",
      upstreamAuthLabel: "Tailscale",
    }),
    host({
      key: "old",
      label: "Old",
      primary: false,
      hostname: null,
      connected: false,
      phase: "unsupported",
      canManageHost: false,
    }),
  ], "reconnecting");
  const entries = hostMenuEntries(snap);
  check(entries.length === 4, "host entries count");
  check(entries[0]!.phase === "connected" && entries[0]!.online, "primary phase");
  check(entries[1]!.phase === "reconnecting" && entries[1]!.reconnectActive, "reconnecting phase");
  check(hostStatusPill(snap.hosts[0]).label === "Online", "online pill");
  check(hostStatusPill(snap.hosts[2]).kind === "auth" && hostStatusPill(snap.hosts[2]).label === "Auth", "auth pill");
  check(hostStatusPill(snap.hosts[3]).label === "Offline", "offline pill");
  check(hostPhaseTone("connected") === "done" && hostPhaseTone("reconnecting") === "running", "phase tones");
  check(hostPhaseLabelKey("unsupported") === "shell-not-connected", "unsupported label key");
  check(hostMenuPhaseLabelKey("connected") === "navigator-host-online", "menu online key");
  check(hostMenuPhaseLabelKey("syncing") === "navigator-host-observation-unavailable", "menu syncing key");
  check(hostMenuPhaseLabelKey("connecting") === "navigator-host-connecting", "menu connecting key");
  check(hostMenuPhaseLabelKey("reconnecting") === "navigator-host-reconnecting", "menu reconnecting key");
  check(hostMenuPhaseLabelKey("disconnected") === "navigator-host-offline", "menu offline key");
  check(hostMenuPhaseLabelKey("unsupported") === "navigator-host-unsupported", "menu unsupported key");
  check(selectedHostPhase(snap) === "reconnecting", "selected host phase fallback");
  const banner = activeConnectionBanner({ ...snap, connected: false, linkPhase: "disconnected", selectedWorkspaceKey: null });
  check(banner.visible && banner.message === "connection refused" && banner.canReconnect, "disconnected banner");
});

test("host color resolver handles presets, custom hex and fallbacks across themes", () => {
  check(resolveHostDotColor("preset:green", 0, false) === "#1a7f49", "light green preset");
  check(resolveHostDotColor("preset:green", 0, true) === "#45c985", "dark green preset");
  check(resolveHostDotColor("blue", 0, false) === "#32649c", "bare preset name");
  check(resolveHostDotColor("#ff5500", 0, false) === "#ff5500", "custom hex preserved");
  check(resolveHostDotColor("#abc", 0, true) === "#aabbcc", "short hex expanded");
  check(resolveHostDotColor(null, 1, false) === "#32649c", "fallback cycles presets");
});

test("pairing envelopes, link preview, code formatting and pin verification stay pure on TSX side", () => {
  const parsed = parsePairingEnvelope(JSON.stringify({
    ok: true,
    session: {
      schema: 30,
      session_id: "s1",
      code: "123-456",
      pair_uri: "morino-pair://v1?name=Mac+Studio",
      port: 47879,
      endpoints: ["10.0.0.2"],
      pin: "AA:BB:CC",
      host_name: "Remote",
      expires_in_secs: 120,
      bootstrap_relays: ["Tokyo VPS"],
    },
  }));
  check(parsed.ok && parsed.session?.bootstrapRelays[0] === "Tokyo VPS", "session bootstrap relays parsed");
  const status = parsePairingEnvelope(JSON.stringify({
    ok: true,
    status: {
      active: null,
      pending: { request_id: "r1", device_name: "Phone", verification_code: "123456" },
      devices: [{ device_id: "d1", device_name: "Laptop", paired_at_unix: 1, connected: true }],
    },
  }));
  check(status.ok && status.status?.pending?.requestId === "r1" && status.status.devices.length === 1, "status parsed");
  check(parsePairingEnvelope("{").ok === false, "invalid JSON accepted");
  check(normalizePairingCode("123456") === "123-456", "code formatting");
  check(pairingCodeMatches("123-456", "123456"), "formatted code mismatch");
  check(verifyPairingPin("aa:bb cc", "AA:BB:CC") === "match", "pin normalization match");
  check(verifyPairingPin("aa:bb:dd", "AA:BB:CC") === "mismatch", "pin mismatch not detected");
  check(verifyPairingPin("not-hex", "AA:BB:CC") === "invalid", "invalid pin accepted");
  const validLink = parsePairingLinkPreview("morino-pair://v1?name=Mac%20Studio&pin=abc");
  check(validLink?.valid === true && validLink.hostName === "Mac Studio", "valid pairing link preview");
  check(parsePairingLinkPreview("https://example.com")?.valid === false, "invalid link rejected");
});

test("multi-transport and host update envelopes parse cleanly", () => {
  const transports = parseTransportsEnvelope(JSON.stringify({
    ok: true,
    transports: {
      route_revision: 3,
      paired_device_count: 2,
      direct: {
        enabled: true,
        listening_port: 47879,
        endpoints: ["192.168.1.42"],
        advertise_hosts: [],
        managed_by_env: false,
        discovery_active: true,
        discovery_mdns: true,
        discovery_udp_port: 47878,
      },
      transports: [{
        id: "ep-1",
        canonical_key_short: "relay:abc123",
        label: "Tokyo VPS",
        provider: "morino_relay",
        enabled: true,
        allow_p2p: true,
        priority: 1,
        standby_policy: { mode: "auto" },
        standby_cap: 2,
        managed_by_env: false,
        secret_configured: true,
        url: "https://tyo.example.com",
        enrollment: { kind: "implicit" },
        status: { state: "connected", endpoint_summary: "tyo.example.com" },
      }],
    },
  }));
  check(transports.ok && transports.transports?.transports.length === 1, "transports parsed");
  check(transports.transports?.transports[0]?.canonicalKeyShort === "relay:abc123", "canonical key parsed");
  check(
    computePreviewDedupKey({ provider: "morino_relay", url: "https://tyo.example.com/" }) === "relay:tyo.example.com",
    "dedup preview key normalized",
  );
  const update = parseHostUpdateEnvelope(JSON.stringify({
    ok: true,
    update: {
      current_version: "0.2.3",
      channel: "stable",
      target: "macos-arm64",
      install_mode: "standalone_supervised",
      can_upgrade: true,
      state: { state: "available", latest_version: "0.2.4" },
    },
  }));
  check(update.ok && update.update?.canUpgrade === true, "update snapshot parsed");
  check(update.update?.state.state === "available" && update.update.state.latestVersion === "0.2.4", "available version parsed");
  check(installModeLabel("standalone_supervised") === "Hot reload", "install mode badge");
  check(installModeLabel("container") === "Container", "container mode badge");
});

test("latency formatting and tone helpers handle sub-ms, thresholds and missing values", () => {
  check(!hasLatency(null) && !hasLatency(undefined) && !hasLatency(Number.NaN) && !hasLatency(-1), "invalid latency rejected");
  check(hasLatency(0) && hasLatency(18), "valid latency accepted");
  check(formatLatencyMs(null) === "—" && formatLatencyMs(undefined) === "—", "missing latency dash");
  check(formatLatencyMs(0) === "<1 ms" && formatLatencyMs(0.4) === "<1 ms", "sub-ms formatting");
  check(formatLatencyMs(18) === "18 ms" && formatLatencyMs(123.6) === "124 ms", "integer ms formatting");
  check(latencyTone(null) === "idle" && latencyToneTextClass("idle") === "text-muted-foreground", "idle tone");
  check(latencyTone(0) === "done" && latencyTone(79) === "done" && latencyToneTextClass("done") === "text-status-done", "done tone");
  check(latencyTone(80) === "warning" && latencyTone(250) === "warning" && latencyToneTextClass("warning") === "text-status-warning", "warning tone");
  check(latencyTone(251) === "error" && latencyToneTextClass("error") === "text-status-error", "error tone");
});

test("host manager opens from the host selector menu and closes cleanly", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("id:session-mounts-1");
  await app.press("id:host-pill");
  await app.waitFor("id:host-manage-open");
  await app.press("id:host-manage-open");
  await app.waitFor("id:host-manager-dialog");
  await app.press("id:host-manager-close");
  await app.waitFor("id:host-manager-dialog", { state: "gone" });
});

test("host manager workbench navigates host details, channels, projects, edit color and layered pairing", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("id:session-mounts-1");
  await app.press("id:host-pill");
  await app.waitFor("id:host-manage-open");
  await app.press("id:host-manage-open");
  await app.waitFor("id:host-manager-dialog");
  await app.waitFor("id:host-manager-local");
  await app.waitFor("id:host-detail-latency");
  await app.waitFor("id:host-detail-version");
  await app.waitFor("id:host-pair-device-button");
  await app.press("id:host-edit-button");
  await app.waitFor("id:host-edit-dialog");
  await app.press("id:host-color-custom-trigger");
  await app.waitFor("id:host-color-picker");
  await app.keyboard.press("escape");
  await app.waitFor("id:host-edit-dialog", { state: "gone" });
  await app.press("id:host-detail-projects");
  await app.waitFor("id:host-subpage-back");
  await app.waitFor("id:host-projects-tab-active");
  await app.waitFor("id:host-projects-tab-archived");
  await app.press("id:host-projects-tab-archived");
  await app.press("id:host-projects-tab-active");
  await app.press("id:host-subpage-back");
  await app.waitFor("id:host-pair-device-button");
  await app.press("id:host-pair-device-button");
  await app.waitFor("id:host-pairing-dialog");
  await app.press("id:host-pairing-cancel");
  await app.waitFor("id:host-pairing-dialog", { state: "gone" });
  await app.press("id:host-manager-add");
  await app.waitFor("id:host-pair-client-dialog");
  await app.keyboard.press("escape");
  await app.waitFor("id:host-manager-dialog");
  await app.press("id:host-manager-close");
  await app.waitFor("id:host-manager-dialog", { state: "gone" });
});
