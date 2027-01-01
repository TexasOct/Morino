import { open, test } from "nsh/test";
import type { HostSummary, WorkspaceBridgeSnapshot } from "morino-client/native";
import {
  activeConnectionBanner,
  agentPresetToWire,
  compactProbeVersion,
  computePreviewDedupKey,
  eligibleNamingAgents,
  eligibleNamingPresets,
  formatArgsLine,
  formatArgsText,
  formatLatencyMs,
  hasLatency,
  hostMenuEntries,
  hostMenuPhaseLabelKey,
  hostPhaseLabelKey,
  hostPhaseTone,
  hostStatusPill,
  installModeLabel,
  isAgentReferencedByNaming,
  isLocalDesktopAppDaemon,
  isPresetReferencedByNaming,
  latencyTone,
  latencyToneTextClass,
  namingUpdateToWire,
  newAgentPresetDraft,
  newSessionAgentDraft,
  newTerminalAgentDraft,
  normalizePairingCode,
  normalizeVersionLabel,
  parseArgsLine,
  parseArgsText,
  parseHostAgentsEnvelope,
  parseHostAgentsSnapshot,
  parseHostUpdateEnvelope,
  parseNamingConfig,
  parsePairingEnvelope,
  parsePairingLinkPreview,
  parseTransportsEnvelope,
  pairingCodeMatches,
  resolveHostDotColor,
  selectedHostPhase,
  sessionAgentToWire,
  shortenUpdateVersion,
  terminalAgentToWire,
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
  check(update.update?.channel === "stable", "update channel parsed");
  check(update.update?.state.state === "available" && update.update.state.latestVersion === "0.2.4", "available version parsed");
  check(installModeLabel("standalone_supervised") === "Hot reload", "install mode badge");
  check(installModeLabel("container") === "Container", "container mode badge");
});

test("host version labels and compact nightly upgrade pills stay readable", () => {
  check(normalizeVersionLabel(null) === "—", "missing version dash");
  check(normalizeVersionLabel("0.2.3") === "v0.2.3", "bare version prefixed");
  check(normalizeVersionLabel("v0.2.3") === "v0.2.3", "prefixed version preserved");
  check(
    shortenUpdateVersion("0.1.0-nightly.202612181200", true) === "0.1.0-nightly",
    "compact nightly collapsed",
  );
  check(
    shortenUpdateVersion("0.1.0-nightly.202612181200", false) === "0.1.0-nightly.202612181200",
    "wide nightly preserved",
  );
  check(shortenUpdateVersion("0.2.4", true) === "0.2.4", "stable version preserved");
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

test("host agents snapshot parser accepts wire payloads and serializers emit snake_case", () => {
  const raw = {
    schema: 1,
    session_agents: [
      {
        id: "claude",
        label: "Claude Code",
        kind: "builtin",
        protocol: "custom",
        enabled: true,
        executable: "/usr/local/bin/claude",
        args: ["--flag"],
        env: [{ key: "KEY", value: "VALUE" }],
        supports_system_prompt: true,
        default_bin: "claude",
        env_var: "MORINO_CLAUDE_PATH",
        probe: {
          status: "ready",
          version: "1.2.3",
          resolved_path: "/usr/local/bin/claude",
        },
      },
    ],
    presets: [
      {
        id: "ap_1",
        name: "Default",
        agent: "claude",
        model: "sonnet",
        thinking: "high",
        mode: "auto",
        system_prompt: "Be concise",
        when_to_use: "Coding",
        is_default: true,
      },
    ],
    terminal_agents: [
      {
        id: "Claude Code",
        label: "Claude Code",
        kind: "builtin",
        enabled: true,
        executable: "",
        args: [],
        env: [],
        default_bin: "claude",
        env_var: "MORINO_CLAUDE_BIN",
        exact_resume: true,
        order: 0,
        probe: { status: "unknown" },
      },
    ],
  };
  const envelope = parseHostAgentsEnvelope(JSON.stringify({ ok: true, agents: raw }));
  check(envelope.ok && envelope.agents !== null, "envelope parses agents");
  const snap = envelope.agents!;
  check(snap.sessionAgents.length === 1, "session agents count");
  check(
    snap.sessionAgents[0]!.supportsSystemPrompt &&
      snap.sessionAgents[0]!.defaultBin === "claude" &&
      snap.sessionAgents[0]!.probe.status === "ready" &&
      snap.sessionAgents[0]!.probe.resolvedPath === "/usr/local/bin/claude",
    "session agent snake_case fields",
  );
  check(snap.presets.length === 1 && snap.presets[0]!.isDefault, "preset fields");
  check(
    snap.terminalAgents.length === 1 &&
      snap.terminalAgents[0]!.exactResume &&
      snap.terminalAgents[0]!.order === 0,
    "terminal agent fields",
  );
  check(snap.presets[0]!.systemPrompt === "Be concise" && snap.presets[0]!.whenToUse === "Coding", "preset copy");

  const invalid = parseHostAgentsEnvelope("not json");
  check(!invalid.ok && invalid.agents === null, "invalid envelope rejected");
  check(parseHostAgentsSnapshot(null) === null, "null snapshot rejected");

  const session = {
    ...newSessionAgentDraft(),
    id: " my-agent ",
    label: " My Agent ",
    executable: " /bin/agent ",
    args: ["--a"],
    env: [{ key: "A", value: "1" }, { key: " ", value: "ignored" }],
  };
  const sessionWire = sessionAgentToWire(session);
  check(sessionWire.id === "my-agent" && sessionWire.kind === "custom_acp", "session wire id/kind");
  check(sessionWire.supports_system_prompt === false && sessionWire.default_bin === "", "session wire prompt flag");
  check((sessionWire.env as Array<{ key: string }>).length === 1, "empty env key filtered");

  const preset = { ...newAgentPresetDraft("claude"), id: "ap_1", name: "Default", isDefault: true };
  const presetWire = agentPresetToWire(preset);
  check(presetWire.system_prompt === "" && presetWire.when_to_use === "" && presetWire.is_default === true, "preset wire snake_case");

  const terminal = { ...newTerminalAgentDraft(), id: "my-cli", label: "My CLI", executable: "/bin/cli", exactResume: true, order: 3 };
  const terminalWire = terminalAgentToWire(terminal);
  check(terminalWire.kind === "custom" && terminalWire.exact_resume === true && terminalWire.order === 3, "terminal wire snake_case");

  check(formatArgsText(["--a", "--b"]) === "--a\n--b", "args format");
  check(parseArgsText("--a\n  --b  \n").join(",") === "--a,--b", "args parse");
  check(formatArgsLine(["--flag", "two words", "simple"]) === '--flag "two words" simple', "inline args format");
  check(
    parseArgsLine(`--flag "two words" 'three more'\n--last`).join("|") === "--flag|two words|three more|--last",
    "inline args parse",
  );
  check(parseArgsLine("   ").length === 0, "inline args empty");
  check(compactProbeVersion("  2.1.358 (Claude Code)  ") === "2.1.358 (Claude Code)", "compact version");
  check(compactProbeVersion("") === null, "compact empty version");
  check(snap.naming === null, "missing naming stays null for legacy daemons");
});

test("host naming config parser, serializer, and eligibility helpers enforce Phase 1 rules", () => {
  check(parseNamingConfig(null) === null, "null naming rejected");
  check(parseNamingConfig({ enabled: true, source: { kind: "session_agent" } }) === null, "naming without status treated as legacy");

  const withAgent = parseHostAgentsSnapshot({
    schema: 1,
    session_agents: [
      { id: "claude", label: "Claude", kind: "builtin", protocol: "custom", enabled: true, probe: { status: "ready" } },
      { id: "custom-a", label: "Custom ACP", kind: "custom_acp", protocol: "acp", enabled: true, probe: { status: "ready" } },
    ],
    presets: [
      { id: "ap_builtin", name: "Fast", agent: "claude" },
      { id: "ap_custom", name: "ACP Preset", agent: "custom-a" },
    ],
    terminal_agents: [],
    naming: {
      enabled: true,
      source: { kind: "agent", agent: "claude", model: "sonnet", thinking: "low" },
      status: { available: false, reason: "agent unavailable" },
    },
  });
  check(withAgent !== null && withAgent.naming !== null, "naming snapshot parsed");
  check(
    withAgent.naming.enabled === true &&
      withAgent.naming.source.kind === "agent" &&
      withAgent.naming.source.agent === "claude" &&
      withAgent.naming.source.model === "sonnet" &&
      withAgent.naming.source.thinking === "low" &&
      withAgent.naming.status.available === false &&
      withAgent.naming.status.reason === "agent unavailable",
    "agent naming fields parsed",
  );
  check(isAgentReferencedByNaming(withAgent, "claude"), "agent referenced");
  check(!isAgentReferencedByNaming(withAgent, "custom-a"), "other agent not referenced");
  check(!isPresetReferencedByNaming(withAgent, "ap_builtin"), "preset not referenced");
  check(eligibleNamingAgents(withAgent).map((a) => a.id).join(",") === "claude", "only builtin agents eligible");
  check(eligibleNamingPresets(withAgent).map((p) => p.id).join(",") === "ap_builtin", "only presets on builtin agents eligible");

  const withPreset = parseNamingConfig({
    enabled: true,
    source: { kind: "preset", preset: "ap_builtin" },
    status: { available: true },
  });
  check(withPreset !== null && withPreset.source.kind === "preset" && withPreset.source.preset === "ap_builtin", "preset naming parsed");
  check(isPresetReferencedByNaming({ ...withAgent, naming: withPreset }, "ap_builtin"), "preset referenced");

  const withSession = parseNamingConfig({
    enabled: false,
    source: { kind: "session_agent" },
    status: { available: false, reason: "naming is disabled" },
  });
  check(withSession !== null && !withSession.enabled && withSession.source.kind === "session_agent", "session_agent naming parsed");

  const wireSession = namingUpdateToWire(true, { kind: "session_agent" });
  check(JSON.stringify(wireSession) === JSON.stringify({ enabled: true, source: { kind: "session_agent" } }), "session_agent wire");
  const wireAgentTrimmed = namingUpdateToWire(true, { kind: "agent", agent: " claude ", model: " ", thinking: " high " });
  check(
    JSON.stringify(wireAgentTrimmed) === JSON.stringify({ enabled: true, source: { kind: "agent", agent: "claude", thinking: "high" } }),
    "agent wire omits empty model",
  );
  const wirePreset = namingUpdateToWire(false, { kind: "preset", preset: " ap_builtin " });
  check(JSON.stringify(wirePreset) === JSON.stringify({ enabled: false, source: { kind: "preset", preset: "ap_builtin" } }), "preset wire");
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
  const emptyPairingState = JSON.stringify({
    discovering: false,
    permission_state: "granted",
    hosts: [],
    waiting_host: null,
    completed_host: null,
    error: null,
  });
  const app = await open("./fixtures/HostManagerHarness.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoHosts.loadProfiles": () =>
          JSON.stringify({ ok: true, revision: 1, local_color: "preset:green", profiles: [] }),
        "MorinoHosts.transportsGet": () => JSON.stringify({ ok: false }),
        "MorinoHosts.pairingStatus": () =>
          JSON.stringify({ ok: true, status: { devices: [], pending: null, active: null } }),
        "MorinoHosts.pairingBegin": () => JSON.stringify({ ok: false, error: "offline" }),
        "MorinoHosts.pairingCancel": () => true,
        "MorinoHosts.hostAgentsGet": () => JSON.stringify({ ok: false }),
        "MorinoHosts.hostUpdateStatus": () => JSON.stringify({ ok: false }),
        "MorinoHosts.defaultDeviceName": "Test Mac",
        "MorinoHosts.clientPairingReset": true,
        "MorinoHosts.clientPairingDiscover": emptyPairingState,
        "MorinoHosts.clientPairingPoll": emptyPairingState,
      },
    },
  });
  await app.waitFor("id:host-manager-dialog");
  await app.waitFor("id:host-manager-local");
  await app.waitFor("id:host-detail-latency");
  await app.waitFor("id:host-detail-version");
  await app.waitFor("id:host-detail-version-value");
  await app.waitFor("id:host-detail-update-channel");
  await app.waitFor("id:host-update-channel-stable");
  await app.waitFor("id:host-update-channel-nightly");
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

test("mobile host rail uses glass touch menu button without overlapping latency and opens action sheet", async () => {
  const emptyPairingState = JSON.stringify({
    discovering: false,
    permission_state: "granted",
    hosts: [],
    waiting_host: null,
    completed_host: null,
    error: null,
  });
  const app = await open("./fixtures/MobileHostManagerHarness.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
    modules: {
      "morino-client/native": {
        "MorinoHosts.loadProfiles": () =>
          JSON.stringify({
            ok: true,
            revision: 1,
            local_color: "preset:green",
            profiles: [
              {
                id: "prof-fedora",
                label: "fedora-texas",
                endpoint_kind: "paired_tls",
                host: "100.64.0.2",
                port: 7777,
                device_id: "dev-fedora",
                color: "preset:blue",
              },
            ],
          }),
        "MorinoHosts.transportsGet": () => JSON.stringify({ ok: false }),
        "MorinoHosts.pairingStatus": () =>
          JSON.stringify({ ok: true, status: { devices: [], pending: null, active: null } }),
        "MorinoHosts.pairingBegin": () => JSON.stringify({ ok: false, error: "offline" }),
        "MorinoHosts.pairingCancel": () => true,
        "MorinoHosts.hostAgentsGet": () => JSON.stringify({ ok: false }),
        "MorinoHosts.hostUpdateStatus": () => JSON.stringify({ ok: false }),
        "MorinoHosts.defaultDeviceName": "Test iPhone",
        "MorinoHosts.clientPairingReset": true,
        "MorinoHosts.clientPairingDiscover": emptyPairingState,
        "MorinoHosts.clientPairingPoll": emptyPairingState,
      },
    },
  });
  await app.waitFor("id:host-manager-dialog");
  await app.waitFor("id:host-row-menu-prof-fedora");
  await app.waitFor("id:host-rail-latency-prof-fedora");
  const menuRect = app.layout("id:host-row-menu-prof-fedora");
  const latencyRect = app.layout("id:host-rail-latency-prof-fedora");
  check(
    !!menuRect && menuRect.width >= 44 && menuRect.height >= 44,
    `mobile host menu button should meet 44pt touch target, got ${JSON.stringify(menuRect)}`,
  );
  check(
    !!latencyRect && !!menuRect && latencyRect.x + latencyRect.width <= menuRect.x,
    `latency pill must not overlap menu button (latency=${JSON.stringify(latencyRect)}, menu=${JSON.stringify(menuRect)})`,
  );

  await app.press("id:host-row-menu-prof-fedora");
  await app.waitFor("id:host-row-action-pair-prof-fedora");
  await app.waitFor("id:host-row-action-edit-prof-fedora");
  await app.waitFor("id:host-row-action-remove-prof-fedora");
  await app.press("id:host-row-action-edit-prof-fedora");
  await app.waitFor("id:host-edit-dialog");
});

test("isLocalDesktopAppDaemon hides update section only for local desktop app daemons", () => {
  const localHost = (installMode?: string) => host({ isLocal: true, installMode });
  const remoteHost = (installMode?: string) => host({ key: "prof-1", isLocal: false, primary: false, installMode });
  const upd = (installMode: string) => ({
    currentVersion: "0.1.0",
    channel: "stable",
    target: "aarch64-apple-darwin",
    installMode,
    canUpgrade: false,
    state: { state: "idle" as const },
    lastCheckedAtUnix: null,
  });

  check(isLocalDesktopAppDaemon({ kind: "local" }, localHost("bundled_desktop"), null, true), "bundled desktop local");
  check(isLocalDesktopAppDaemon({ kind: "local" }, localHost("standalone_unsupervised"), null, true), "unmanaged local");
  check(isLocalDesktopAppDaemon({ kind: "local" }, localHost("external"), null, true), "external local");
  check(isLocalDesktopAppDaemon({ kind: "local" }, localHost(""), null, true), "empty mode local");
  check(isLocalDesktopAppDaemon({ kind: "local" }, localHost("standalone_supervised"), upd("bundled_desktop"), true), "update snapshot overrides mode");

  check(!isLocalDesktopAppDaemon({ kind: "local" }, localHost("standalone_supervised"), null, true), "supervised local visible");
  check(!isLocalDesktopAppDaemon({ kind: "local" }, localHost("container"), null, true), "container local visible");
  check(!isLocalDesktopAppDaemon({ kind: "remote", profileId: "prof-1" }, remoteHost("bundled_desktop"), null, true), "remote desktop visible");
  check(!isLocalDesktopAppDaemon({ kind: "local" }, localHost("bundled_desktop"), null, false), "mobile visible");
});

test("host details hides version, update channel, and update error banner for bundled local desktop daemon", async () => {
  const emptyPairingState = JSON.stringify({
    discovering: false,
    permission_state: "granted",
    hosts: [],
    waiting_host: null,
    completed_host: null,
    error: null,
  });
  const app = await open("./fixtures/HostManagerHarness.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoHosts.loadProfiles": () =>
          JSON.stringify({ ok: true, revision: 1, local_color: "preset:green", profiles: [] }),
        "MorinoHosts.transportsGet": () => JSON.stringify({ ok: false }),
        "MorinoHosts.pairingStatus": () =>
          JSON.stringify({ ok: true, status: { devices: [], pending: null, active: null } }),
        "MorinoHosts.pairingBegin": () => JSON.stringify({ ok: false, error: "offline" }),
        "MorinoHosts.pairingCancel": () => true,
        "MorinoHosts.hostAgentsGet": () => JSON.stringify({ ok: false }),
        "MorinoHosts.hostUpdateStatus": () =>
          JSON.stringify({
            ok: true,
            update: {
              current_version: "0.1.0",
              channel: "stable",
              target: "aarch64-apple-darwin",
              install_mode: "bundled_desktop",
              can_upgrade: false,
              state: { state: "failed", message: "update public key is not configured on this daemon" },
              last_checked_at_unix: null,
            },
          }),
        "MorinoHosts.defaultDeviceName": "Test Mac",
        "MorinoHosts.clientPairingReset": true,
        "MorinoHosts.clientPairingDiscover": emptyPairingState,
        "MorinoHosts.clientPairingPoll": emptyPairingState,
      },
    },
  });
  await app.waitFor("id:host-manager-dialog");
  await app.waitFor("id:host-detail-agents");
  await app.waitFor("id:host-detail-version", { state: "gone" });
  check(app.count("id:host-detail-version") === 0, "version row hidden for bundled desktop local daemon");
  check(app.count("id:host-detail-update-channel") === 0, "update channel hidden for bundled desktop local daemon");
  check(app.count("id:host-update-error") === 0, "update error banner hidden for bundled desktop local daemon");
});

test("desktop remote host rail aligns latency with local host and overlays menu on hover", async () => {
  const emptyPairingState = JSON.stringify({
    discovering: false,
    permission_state: "granted",
    hosts: [],
    waiting_host: null,
    completed_host: null,
    error: null,
  });
  const app = await open("./fixtures/MobileHostManagerHarness.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoHosts.loadProfiles": () =>
          JSON.stringify({
            ok: true,
            revision: 1,
            local_color: "preset:green",
            profiles: [
              {
                id: "prof-fedora",
                label: "fedora-texas",
                endpoint_kind: "paired_tls",
                host: "100.64.0.2",
                port: 7777,
                device_id: "dev-fedora",
                color: "preset:blue",
              },
            ],
          }),
        "MorinoHosts.transportsGet": () => JSON.stringify({ ok: false }),
        "MorinoHosts.pairingStatus": () =>
          JSON.stringify({ ok: true, status: { devices: [], pending: null, active: null } }),
        "MorinoHosts.pairingBegin": () => JSON.stringify({ ok: false, error: "offline" }),
        "MorinoHosts.pairingCancel": () => true,
        "MorinoHosts.hostAgentsGet": () => JSON.stringify({ ok: false }),
        "MorinoHosts.hostUpdateStatus": () => JSON.stringify({ ok: false }),
        "MorinoHosts.defaultDeviceName": "Test Mac",
        "MorinoHosts.clientPairingReset": true,
        "MorinoHosts.clientPairingDiscover": emptyPairingState,
        "MorinoHosts.clientPairingPoll": emptyPairingState,
      },
    },
  });
  await app.waitFor("id:host-manager-dialog");
  await app.waitFor("id:host-rail-latency-local");
  await app.waitFor("id:host-rail-latency-prof-fedora");
  await app.waitFor("id:host-row-menu-overlay-prof-fedora");
  await app.waitFor("id:host-row-menu-scrim-prof-fedora");

  const localLat = app.layout("id:host-rail-latency-local");
  const remoteLat = app.layout("id:host-rail-latency-prof-fedora");
  const overlayRect = app.layout("id:host-row-menu-overlay-prof-fedora");
  check(
    !!localLat &&
      !!remoteLat &&
      Math.abs(localLat.x + localLat.width - (remoteLat.x + remoteLat.width)) <= 2,
    `remote latency right edge should align with local host (local=${JSON.stringify(localLat)}, remote=${JSON.stringify(remoteLat)})`,
  );
  check(
    !!overlayRect && !!remoteLat && overlayRect.x < remoteLat.x + remoteLat.width,
    `hover overlay should overlap trailing edge instead of reserving space (overlay=${JSON.stringify(overlayRect)}, remote=${JSON.stringify(remoteLat)})`,
  );

  await app.hover("id:host-profile-details");
  await app.press("id:host-row-menu-prof-fedora");
});

test("host agents subpage shows naming card, saves updates, and locks referenced preset", async () => {
  const emptyPairingState = JSON.stringify({
    discovering: false,
    permission_state: "granted",
    hosts: [],
    waiting_host: null,
    completed_host: null,
    error: null,
  });
  const savedPayloads: string[] = [];
  let presetRemoved = false;
  let currentAgentsPayload = {
    schema: 1,
    session_agents: [
      {
        id: "claude",
        label: "Claude Code",
        kind: "builtin",
        protocol: "custom",
        enabled: true,
        executable: "/usr/local/bin/claude",
        args: [],
        env: [],
        supports_system_prompt: true,
        default_bin: "claude",
        probe: { status: "ready", version: "1.0.0" },
      },
      {
        id: "custom-acp",
        label: "Custom ACP",
        kind: "custom_acp",
        protocol: "acp",
        enabled: true,
        executable: "/usr/local/bin/custom-acp",
        args: [],
        env: [],
        supports_system_prompt: false,
        default_bin: "",
        probe: { status: "ready" },
      },
    ],
    presets: [
      {
        id: "ap_1",
        name: "Naming Preset",
        agent: "claude",
        model: "sonnet",
        thinking: "low",
        mode: "",
        system_prompt: "",
        when_to_use: "",
        is_default: false,
      },
    ],
    terminal_agents: [],
    naming: {
      enabled: true,
      source: { kind: "preset", preset: "ap_1" },
      status: { available: true },
    },
  };
  const app = await open("./fixtures/MobileHostManagerHarness.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoHosts.loadProfiles": () =>
          JSON.stringify({ ok: true, revision: 1, local_color: "preset:green", profiles: [] }),
        "MorinoHosts.transportsGet": () => JSON.stringify({ ok: false }),
        "MorinoHosts.pairingStatus": () =>
          JSON.stringify({ ok: true, status: { devices: [], pending: null, active: null } }),
        "MorinoHosts.pairingBegin": () => JSON.stringify({ ok: false, error: "offline" }),
        "MorinoHosts.pairingCancel": () => true,
        "MorinoHosts.hostAgentsGet": () =>
          JSON.stringify({ ok: true, agents: currentAgentsPayload }),
        "MorinoHosts.hostNamingUpdate": (_hostKey: string, namingJson: string) => {
          savedPayloads.push(namingJson);
          const parsed = JSON.parse(namingJson) as { enabled: boolean; source: Record<string, unknown> };
          currentAgentsPayload = {
            ...currentAgentsPayload,
            naming: {
              enabled: parsed.enabled,
              source: parsed.source as typeof currentAgentsPayload.naming.source,
              status: parsed.enabled
                ? { available: true }
                : ({ available: false, reason: "naming is disabled" } as unknown as { available: boolean }),
            },
          };
          return JSON.stringify({ ok: true, agents: currentAgentsPayload });
        },
        "MorinoHosts.hostAgentPresetRemove": () => {
          presetRemoved = true;
          return JSON.stringify({ ok: true, agents: currentAgentsPayload });
        },
        "MorinoHosts.hostUpdateStatus": () => JSON.stringify({ ok: false }),
        "MorinoHosts.defaultDeviceName": "Test Mac",
        "MorinoHosts.clientPairingReset": true,
        "MorinoHosts.clientPairingDiscover": emptyPairingState,
        "MorinoHosts.clientPairingPoll": emptyPairingState,
      },
    },
  });
  await app.waitFor("id:host-detail-agents");
  await app.press("id:host-detail-agents");
  await app.waitFor("id:host-naming-card");

  await app.press("id:host-agents-tab-presets");
  await app.waitFor("id:host-agent-preset-naming-badge-ap_1");
  await app.press("id:host-agent-preset-row-ap_1");
  await app.waitFor("id:host-preset-naming-lock-hint");
  let deleteRejectedAsDisabled = false;
  try {
    await app.press("id:host-agent-delete");
  } catch (err) {
    deleteRejectedAsDisabled = String(err).includes("disabled");
  }
  check(deleteRejectedAsDisabled && !presetRemoved, "referenced preset delete button must remain disabled");

  await app.press("id:host-subpage-back");
  await app.waitFor("id:host-agents-tab-session");
  await app.press("id:host-agents-tab-session");
  await app.waitFor("id:host-naming-card");
  await app.press("id:host-naming-enabled");
  await app.press("id:host-naming-save");
  await app.waitFor("id:host-naming-save");
  check(savedPayloads.length === 1, `expected one naming save, got ${savedPayloads.length}`);
  const sent = JSON.parse(savedPayloads[0]!) as { enabled: boolean; source: { kind: string; preset?: string } };
  check(!sent.enabled && sent.source.kind === "preset" && sent.source.preset === "ap_1", `unexpected payload: ${savedPayloads[0]}`);
});

test("host agents subpage hides naming card for legacy daemons without naming status", async () => {
  const emptyPairingState = JSON.stringify({
    discovering: false,
    permission_state: "granted",
    hosts: [],
    waiting_host: null,
    completed_host: null,
    error: null,
  });
  const app = await open("./fixtures/MobileHostManagerHarness.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
    modules: {
      "morino-client/native": {
        "MorinoHosts.loadProfiles": () =>
          JSON.stringify({ ok: true, revision: 1, local_color: "preset:green", profiles: [] }),
        "MorinoHosts.transportsGet": () => JSON.stringify({ ok: false }),
        "MorinoHosts.pairingStatus": () =>
          JSON.stringify({ ok: true, status: { devices: [], pending: null, active: null } }),
        "MorinoHosts.pairingBegin": () => JSON.stringify({ ok: false, error: "offline" }),
        "MorinoHosts.pairingCancel": () => true,
        "MorinoHosts.hostAgentsGet": () =>
          JSON.stringify({
            ok: true,
            agents: {
              schema: 1,
              session_agents: [],
              presets: [],
              terminal_agents: [],
            },
          }),
        "MorinoHosts.hostUpdateStatus": () => JSON.stringify({ ok: false }),
        "MorinoHosts.defaultDeviceName": "Test Mac",
        "MorinoHosts.clientPairingReset": true,
        "MorinoHosts.clientPairingDiscover": emptyPairingState,
        "MorinoHosts.clientPairingPoll": emptyPairingState,
      },
    },
  });
  await app.waitFor("id:host-detail-agents");
  await app.press("id:host-detail-agents");
  await app.waitFor("id:host-agents-subpage");
  await app.waitFor("id:host-naming-card", { state: "gone" });
});
