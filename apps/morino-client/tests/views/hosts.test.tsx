import { open, test } from "nsh/test";
import type { HostSummary, WorkspaceBridgeSnapshot } from "morino-client/native";
import {
  activeConnectionBanner,
  formatLatencyMs,
  hasLatency,
  hostMenuEntries,
  hostMenuPhaseLabelKey,
  hostPhaseLabelKey,
  hostPhaseTone,
  isRelayHost,
  latencyTone,
  latencyToneTextClass,
  normalizePairingCode,
  parsePairingEnvelope,
  parseTransportEnvelope,
  pairingCodeMatches,
  selectedHostPhase,
  transportSummaryMeta,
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
  };
}

test("host selector entries and phases follow Rust connection state precedence", () => {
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
  check(entries.length === 3, "host entries count");
  check(entries[0]!.phase === "connected" && entries[0]!.online, "primary phase");
  check(entries[1]!.phase === "reconnecting" && entries[1]!.reconnectActive, "reconnecting phase");
  check(entries[2]!.phase === "unsupported" && !entries[2]!.canManage, "unsupported phase");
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

test("pairing envelopes, code formatting and pin verification stay pure on the TSX side", () => {
  const parsed = parsePairingEnvelope(JSON.stringify({
    ok: true,
    session: {
      schema: 1,
      session_id: "s1",
      code: "123-456",
      pair_uri: "morino-pair://v1?x",
      port: 47879,
      endpoints: ["10.0.0.2"],
      pin: "AA:BB:CC",
      host_name: "Remote",
      expires_in_secs: 120,
    },
  }));
  check(parsed.ok && parsed.session?.sessionId === "s1" && parsed.session.pin === "AA:BB:CC", "session parse failed");
  const status = parsePairingEnvelope(JSON.stringify({
    ok: true,
    status: {
      schema: 1,
      active: null,
      pending: { request_id: "r1", device_name: "Phone", verification_code: "123456" },
      devices: [{ device_id: "d1", device_name: "Laptop", fingerprint: "ff", paired_at_unix: 1, connected: true }],
    },
  }));
  check(
    status.ok && status.status?.pending?.requestId === "r1" && status.status.devices.length === 1,
    "status parse failed",
  );
  check(parsePairingEnvelope("{").ok === false, "invalid JSON accepted");
  check(normalizePairingCode("123456") === "123-456", "code formatting");
  check(pairingCodeMatches("123-456", "123456"), "formatted code mismatch");
  check(verifyPairingPin("aa:bb cc", "AA:BB:CC") === "match", "pin normalization match");
  check(verifyPairingPin("aa:bb:dd", "AA:BB:CC") === "mismatch", "pin mismatch not detected");
  check(verifyPairingPin("not-hex", "AA:BB:CC") === "invalid", "invalid pin accepted");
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

test("host manager workbench navigates host details, projects and layered pairing", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("id:session-mounts-1");
  await app.press("id:host-pill");
  await app.waitFor("id:host-manage-open");
  await app.press("id:host-manage-open");
  await app.waitFor("id:host-manager-dialog");
  await app.waitFor("id:host-manager-local");
  await app.waitFor("id:host-detail-latency");
  await app.waitFor("id:host-pair-device-button");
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

test("transport envelope parsing and summary meta cover direct and relay states", () => {
  const translate = (key: string) => key;
  const direct = parseTransportEnvelope(JSON.stringify({
    ok: true,
    transport: {
      mode: "direct",
      direct: { listening_port: 47879, endpoints: ["192.168.1.42"], advertise_hosts: [], managed_by_env: false },
      relay: { provider: null, url: null, secret_configured: false, managed_by_env: false, status: { state: "disabled" } },
      available_providers: [],
    },
  }));
  check(direct.ok && direct.transport?.mode === "direct", "direct mode parsed");
  check(
    transportSummaryMeta(direct.transport, translate) === "navigator-transport-mode-direct · :47879",
    "direct summary meta",
  );

  const relay = parseTransportEnvelope(JSON.stringify({
    ok: true,
    synced: true,
    transport: {
      mode: "relay",
      direct: { listening_port: null, endpoints: [], advertise_hosts: [], managed_by_env: false },
      relay: {
        provider: "cloudflare_worker",
        url: "https://relay.example.com",
        secret_configured: true,
        managed_by_env: false,
        status: { state: "connected", endpoint_summary: "relay.example.com" },
      },
      available_providers: [
        { kind: "cloudflare_worker", available: true, reason: null },
        { kind: "tailscale", available: false, reason: "coming soon" },
      ],
    },
  }));
  check(relay.ok && relay.synced && relay.transport?.relay.secretConfigured === true, "relay mode parsed");
  check(
    transportSummaryMeta(relay.transport, translate)
      === "navigator-transport-mode-relay · navigator-transport-status-connected",
    "relay summary meta",
  );
  const embedded = parsePairingEnvelope(JSON.stringify({
    ok: true,
    status: {
      active: null,
      pending: null,
      devices: [],
      transport: {
        mode: "relay",
        direct: { listening_port: null, endpoints: [], advertise_hosts: [], managed_by_env: false },
        relay: {
          provider: "cloudflare_worker",
          url: "https://relay.example.com",
          secret_configured: true,
          managed_by_env: true,
          status: { state: "error", message: "401" },
        },
        available_providers: [],
      },
    },
  }));
  check(embedded.status?.transport?.relay.managedByEnv === true, "embedded transport preserved");
  check(
    transportSummaryMeta(embedded.status?.transport ?? null, translate)
      === "navigator-transport-mode-relay · navigator-transport-status-error",
    "relay error summary meta",
  );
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

test("isRelayHost prioritizes live transport mode then host and profile flags", () => {
  const directTransport = {
    mode: "direct" as const,
    direct: { listeningPort: 47879, endpoints: [], advertiseHosts: [], managedByEnv: false },
    relay: { provider: null, url: null, secretConfigured: false, managedByEnv: false, status: { state: "disabled" as const } },
    availableProviders: [],
  };
  const relayTransport = { ...directTransport, mode: "relay" as const };
  const relayHost = host({ key: "r1", primary: false, endpointKind: "pairedTls", isRelay: true });
  const directHost = host({ key: "d1", primary: false, endpointKind: "pairedTls", isRelay: null });
  const relayProfile = {
    id: "r1",
    label: "Relay",
    endpointText: "https://relay.example.com",
    endpointHint: "https://relay.example.com",
    addressLocked: true,
    isPaired: true,
    isRelay: true,
  };
  const directProfile = { ...relayProfile, id: "d1", isRelay: false };

  check(isRelayHost(directHost, directProfile, relayTransport), "live relay transport wins");
  check(!isRelayHost(relayHost, relayProfile, directTransport), "live direct transport wins");
  check(isRelayHost(relayHost, directProfile, null), "host.isRelay fallback");
  check(isRelayHost(directHost, relayProfile, null), "profile.isRelay fallback");
  check(!isRelayHost(directHost, directProfile, null), "direct host stays false");
  check(!isRelayHost(null, null, null), "null inputs stay false");
});
