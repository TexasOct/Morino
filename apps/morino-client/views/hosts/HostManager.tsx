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
  findHostForTarget,
  isSubdialogPage,
  parseClientPairingSnapshot,
  parsePairingEnvelope,
  parseProfileCatalog,
  parseTransportEnvelope,
  type ClientPairingSnapshot,
  type HostPage,
  type HostTarget,
  type PairedDevice,
  type PairingSession,
  type PairReturn,
  type PendingPair,
  type ProfileEntry,
  type TransportSnapshot,
} from "@/hosts/model";
import { HostRail } from "@/hosts/HostRail";
import { HostDetails } from "@/hosts/HostDetails";
import {
  DevicesSubpage,
  ProjectsSubpage,
  TransportSubpage,
  type TransportSavePayload,
} from "@/hosts/HostSubpages";
import {
  EditProfileDialogBody,
  PairClientDialogBody,
  PairHostDialogBody,
  RemoveProfileDialogBody,
  RenameDialogBody,
} from "@/hosts/HostSubdialogs";

const page = signal<HostPage>({ kind: "details", target: { kind: "local" } });
const selectedTarget = signal<HostTarget>({ kind: "local" });
const showArchived = signal(false);
const profiles = signal<ProfileEntry[] | null>(null);
const profileRevision = signal(0);
const busy = signal(false);
const error = signal<string | null>(null);

const pairingSession = signal<PairingSession | null>(null);
const pairingPending = signal<PendingPair | null>(null);
const pairingDevices = signal<PairedDevice[]>([]);
const pairingRemaining = signal(0);
const pairingTotal = signal(180);
const pairingTarget = signal<HostTarget | null>(null);
const transportSnapshot = signal<TransportSnapshot | null>(null);
const transportSaving = signal(false);
const transportError = signal<string | null>(null);
const probingLatency = signal(false);

const clientPairing = signal<ClientPairingSnapshot>({
  discovering: false,
  hosts: [],
  waitingHost: null,
  completedHost: null,
  error: null,
});
const clientDeviceName = signal("");

let pollTimer: ReturnType<typeof setInterval> | null = null;
let countdownTimer: ReturnType<typeof setInterval> | null = null;
let clientPollTimer: ReturnType<typeof setInterval> | null = null;
let latencyTimer: ReturnType<typeof setInterval> | null = null;
let latencySpinTimer: ReturnType<typeof setTimeout> | null = null;

function stopTimers() {
  if (pollTimer !== null) {
    clearInterval(pollTimer);
    pollTimer = null;
  }
  if (countdownTimer !== null) {
    clearInterval(countdownTimer);
    countdownTimer = null;
  }
  if (clientPollTimer !== null) {
    clearInterval(clientPollTimer);
    clientPollTimer = null;
  }
  if (latencyTimer !== null) {
    clearInterval(latencyTimer);
    latencyTimer = null;
  }
  if (latencySpinTimer !== null) {
    clearTimeout(latencySpinTimer);
    latencySpinTimer = null;
  }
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

function loadProfiles() {
  try {
    const parsed = parseProfileCatalog(MorinoHosts.loadProfiles());
    if (parsed.ok) {
      profileRevision.set(parsed.revision);
      profiles.set(parsed.profiles);
      error.set(null);
    } else {
      profiles.set(null);
    }
  } catch {
    profiles.set(null);
  }
}

function refreshPairingStatus(target: HostTarget) {
  const key = hostKeyFor(target);
  if (!key) return;
  const host = findHostForTarget(workspace(), target);
  if (!host?.connected || !host.canManagePairing) return;
  try {
    const parsed = parsePairingEnvelope(MorinoHosts.pairingStatus(key));
    if (parsed.ok && parsed.status) {
      pairingDevices.set(parsed.status.devices);
      pairingPending.set(parsed.status.pending);
      if (parsed.status.transport) {
        transportSnapshot.set(parsed.status.transport);
      }
      if (parsed.status.active) {
        pairingSession.set(parsed.status.active);
        pairingRemaining.set(parsed.status.active.expiresInSecs);
        if (pairingTotal() < parsed.status.active.expiresInSecs) {
          pairingTotal.set(Math.max(1, parsed.status.active.expiresInSecs));
        }
      }
    }
  } catch {
    // Keep last status in offline/test harnesses.
  }
}

function refreshTransport(target: HostTarget) {
  const key = hostKeyFor(target);
  if (!key) return;
  const host = findHostForTarget(workspace(), target);
  if (!host?.connected || !host.canManagePairing) {
    transportSnapshot.set(null);
    return;
  }
  try {
    const parsed = parseTransportEnvelope(MorinoHosts.pairingTransportGet(key));
    if (parsed.ok && parsed.transport) {
      transportSnapshot.set(parsed.transport);
      transportError.set(null);
    } else if (parsed.error) {
      transportError.set(parsed.error);
    }
  } catch {
    // Keep last snapshot in offline/test harnesses.
  }
}

function handleSaveTransport(target: HostTarget, payload: TransportSavePayload) {
  const key = hostKeyFor(target);
  if (!key) return;
  transportSaving.set(true);
  transportError.set(null);
  try {
    const parsed = parseTransportEnvelope(
      MorinoHosts.pairingTransportSet(key, JSON.stringify(payload)),
    );
    if (parsed.ok && parsed.transport) {
      transportSnapshot.set(parsed.transport);
      loadProfiles();
      refreshPairingStatus(target);
      if (parsed.syncError) {
        transportError.set(parsed.syncError);
      } else {
        void dispatch({
          type: "ShowToast",
          message: t("navigator-transport-updated"),
          level: "info",
        });
      }
    } else {
      transportError.set(parsed.error ?? t("navigator-transport-unavailable"));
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
      try {
        MorinoHosts.pairingCancel(key);
      } catch {
        // Safe cleanup.
      }
    }
  }
}

function beginHostPairing(target: HostTarget, returnTo: PairReturn) {
  const key = hostKeyFor(target);
  if (!key) return;
  error.set(null);
  pairingTarget.set(target);
  pairingPending.set(null);
  busy.set(true);
  page.set({ kind: "pairHost", target, returnTo });
  try {
    const parsed = parsePairingEnvelope(MorinoHosts.pairingBegin(key));
    if (parsed.ok && parsed.session) {
      pairingSession.set(parsed.session);
      pairingRemaining.set(parsed.session.expiresInSecs);
      pairingTotal.set(Math.max(1, parsed.session.expiresInSecs));
      refreshPairingStatus(target);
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
    if (isCompactLayout()) {
      page.set({ kind: "list" });
    } else {
      page.set({ kind: "details", target: selectedTarget() });
    }
    return;
  }
  if (current.kind === "name") {
    if (current.projectId !== null) {
      page.set({ kind: "projects", target: current.target });
    } else {
      page.set({ kind: "details", target: current.target });
    }
    return;
  }
  if (current.kind === "edit" || current.kind === "remove") {
    if (isCompactLayout()) {
      page.set({ kind: "list" });
    } else {
      page.set({ kind: "details", target: selectedTarget() });
    }
  }
}

function subdialogTitle(p: HostPage): string {
  switch (p.kind) {
    case "pairHost": return t("navigator-pair-new-device");
    case "pairClient": return t("navigator-pair-with-host");
    case "transport": return t("navigator-transport-title");
    case "edit": return t("navigator-host-edit");
    case "remove": return t("navigator-host-delete");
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
    queueMicrotask(() => {
      if (cancelled) return;
      selectedTarget.set({ kind: "local" });
      showArchived.set(false);
      error.set(null);
      page.set(compact ? { kind: "list" } : { kind: "details", target: { kind: "local" } });
      loadProfiles();
      probeLatency();
      refreshPairingStatus({ kind: "local" });
      refreshTransport({ kind: "local" });
    });

    stopTimers();
    latencyTimer = setInterval(() => {
      if (!open()) return;
      probeLatency();
    }, 3000);
    pollTimer = setInterval(() => {
      if (!open()) return;
      const current = page();
      if (
        current.kind === "pairHost" ||
        current.kind === "devices" ||
        current.kind === "details" ||
        current.kind === "transport"
      ) {
        refreshPairingStatus(current.target);
      }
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
    return () => {
      cancelled = true;
      stopTimers();
    };
  });

  const selectTarget = (target: HostTarget) => {
    selectedTarget.set(target);
    showArchived.set(false);
    error.set(null);
    transportError.set(null);
    page.set({ kind: "details", target });
    probeLatency();
    refreshPairingStatus(target);
    refreshTransport(target);
  };

  const handleConnect = (hostKeyOrProfileId: string) => {
    try {
      MorinoHosts.connectHost(hostKeyOrProfileId);
    } catch {
      MorinoHosts.reconnectHost(hostKeyOrProfileId);
    }
  };

  const handleDisconnect = (profileId: string) => {
    try {
      MorinoHosts.disconnectHost(profileId);
    } catch {
      // Ignore in offline test harnesses.
    }
  };

  const handleSaveProfile = (profile: ProfileEntry, label: string, address: string) => {
    busy.set(true);
    error.set(null);
    try {
      const parsed = parseProfileCatalog(
        MorinoHosts.editProfile(profileRevision(), profile.id, label, address),
      );
      if (parsed.ok) {
        profileRevision.set(parsed.revision);
        profiles.set(parsed.profiles);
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

  const handleDeleteProfile = (profile: ProfileEntry) => {
    busy.set(true);
    error.set(null);
    try {
      const parsed = parseProfileCatalog(MorinoHosts.deleteProfile(profileRevision(), profile.id));
      if (parsed.ok) {
        profileRevision.set(parsed.revision);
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

  const handleRenameSubmit = (target: HostTarget, projectId: string | null, nextName: string) => {
    const key = hostKeyFor(target);
    if (!key) return;
    busy.set(true);
    error.set(null);
    try {
      const raw = projectId
        ? MorinoHosts.renameHostProject(key, projectId, nextName)
        : MorinoHosts.renameHost(key, nextName);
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

  const handleArchiveProject = (target: HostTarget, project: ProjectSummary, archived: boolean) => {
    const key = hostKeyFor(target);
    if (!key) return;
    busy.set(true);
    try {
      const parsed = JSON.parse(
        MorinoHosts.archiveHostProject(key, project.id, archived),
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

  const isDetailSubpage = () => {
    const p = page();
    return p.kind === "devices" || p.kind === "projects" || p.kind === "transport";
  };

  const subpageTarget = (): HostTarget => {
    const p = page();
    if (
      p.kind === "devices" ||
      p.kind === "projects" ||
      p.kind === "details" ||
      p.kind === "transport"
    ) {
      return p.target;
    }
    return selectedTarget();
  };

  const roleHeaderLabel = () => {
    const tgt = selectedTarget();
    if (tgt.kind === "local") return t("navigator-host-local");
    if (tgt.kind === "attached") return t("navigator-host-attached");
    return t("navigator-host-remote");
  };

  const renderSubdialogContent = (p: HostPage) => {
    if (p.kind === "pairHost") {
      return (
        <PairHostDialogBody
          session={pairingSession}
          pending={pairingPending}
          transport={transportSnapshot}
          remainingSecs={pairingRemaining}
          totalSecs={pairingTotal}
          error={error}
          busy={busy}
          onOpenTransport={() => {
            cancelActivePairing();
            transportError.set(null);
            refreshTransport(p.target);
            page.set({ kind: "transport", target: p.target });
          }}
          onRegenerate={() => beginHostPairing(p.target, p.returnTo)}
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
            try {
              MorinoHosts.pairingDecide(key, reqId, approve);
              refreshPairingStatus(p.target);
            } finally {
              busy.set(false);
            }
          }}
          onCancel={dismissSubdialog}
        />
      );
    }
    if (p.kind === "pairClient") {
      return (
        <PairClientDialogBody
          state={clientPairing}
          deviceName={clientDeviceName}
          setDeviceName={(v) => clientDeviceName.set(v)}
          onDiscover={() => {
            try {
              clientPairing.set(parseClientPairingSnapshot(MorinoHosts.clientPairingDiscover()));
            } catch {
              // Ignore in offline test harnesses.
            }
          }}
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
    if (p.kind === "edit") {
      return (
        <EditProfileDialogBody
          profile={p.profile}
          busy={busy}
          error={error}
          onSave={(label, address) => handleSaveProfile(p.profile, label, address)}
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
          onConfirm={() => handleDeleteProfile(p.profile)}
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
          onSave={(nextName) => handleRenameSubmit(p.target, p.projectId, nextName)}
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
          ? "mt-auto mx-0 flex-col w-full max-w-full h-[80%] max-h-[92%] overflow-hidden rounded-t-[24px] rounded-b-none border-t border-border/60 bg-popover shadow-xl"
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
                    onPress={() => {
                      const p = page();
                      if (isSubdialogPage(p)) {
                        dismissSubdialog();
                      } else if (p.kind === "devices" || p.kind === "projects" || p.kind === "transport") {
                        page.set({ kind: "details", target: p.target });
                      } else {
                        page.set({ kind: "list" });
                      }
                    }}
                    class={`h-11 w-11 items-center justify-center rounded-full bg-inset/80 hover:bg-hover ${MOTION_CLASS.iconButton}`}
                  >
                    <Icon name="chevron-left" size={18} tintColor={token("foreground")} />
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
                    class={`h-11 w-11 items-center justify-center rounded-full bg-inset/80 hover:bg-hover ${MOTION_CLASS.iconButton}`}
                  >
                    <Icon name="plus" size={18} tintColor={token("foreground")} />
                  </BaseButton>
                </If>
                <BaseButton
                  testID="host-manager-close"
                  disabled={busy()}
                  accessibilityLabel={t("navigator-host-manager-close")}
                  onPress={closeAll}
                  class={`h-11 w-11 items-center justify-center rounded-full bg-inset/80 hover:bg-hover ${MOTION_CLASS.iconButton}`}
                >
                  <Icon name="close" size={18} tintColor={token("muted-foreground")} />
                </BaseButton>
              </View>
              <Scroll class="flex-1 min-h-0" contentClass="flex-col p-4 gap-3">
                <If when={page().kind === "list"}>
                  <HostRail
                    snapshot={workspace}
                    selected={selectedTarget}
                    profiles={profiles}
                    blocked={busy}
                    onSelect={selectTarget}
                    onAddHost={startClientPairing}
                    onReloadProfiles={loadProfiles}
                    onPair={beginHostPairing}
                    onConnect={handleConnect}
                    onDisconnect={handleDisconnect}
                    onEdit={(prof) => { error.set(null); page.set({ kind: "edit", profile: prof }); }}
                    onRemove={(prof) => { error.set(null); page.set({ kind: "remove", profile: prof }); }}
                  />
                </If>
                <If when={page().kind === "details"}>
                  <HostDetails
                    snapshot={workspace}
                    target={subpageTarget}
                    profiles={profiles}
                    deviceCount={() => pairingDevices().length}
                    transport={transportSnapshot}
                    probingLatency={probingLatency}
                    onProbeLatency={handleProbeLatency}
                    blocked={busy}
                    onPair={beginHostPairing}
                    onOpenTransport={(tgt) => {
                      transportError.set(null);
                      refreshTransport(tgt);
                      page.set({ kind: "transport", target: tgt });
                    }}
                    onOpenDevices={(tgt) => { refreshPairingStatus(tgt); page.set({ kind: "devices", target: tgt }); }}
                    onOpenProjects={(tgt) => { showArchived.set(false); page.set({ kind: "projects", target: tgt }); }}
                    onConnect={handleConnect}
                    onDisconnect={handleDisconnect}
                    onEditProfile={(prof) => { error.set(null); page.set({ kind: "edit", profile: prof }); }}
                    onRemoveProfile={(prof) => { error.set(null); page.set({ kind: "remove", profile: prof }); }}
                    onRenameHost={(tgt, currentName) => {
                      error.set(null);
                      page.set({ kind: "name", target: tgt, projectId: null, currentName });
                    }}
                  />
                </If>
                <If when={page().kind === "transport"}>
                  <TransportSubpage
                    target={subpageTarget}
                    snapshot={transportSnapshot}
                    deviceCount={() => pairingDevices().length}
                    saving={transportSaving}
                    error={transportError}
                    onSave={(payload) => handleSaveTransport(subpageTarget(), payload)}
                  />
                </If>
                <If when={page().kind === "projects"}>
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
                    onArchiveProject={handleArchiveProject}
                  />
                </If>
                <If when={page().kind === "devices"}>
                  <DevicesSubpage
                    snapshot={workspace}
                    target={subpageTarget}
                    devices={pairingDevices}
                    blocked={busy}
                    onPair={beginHostPairing}
                    onRevoke={(deviceId) => {
                      const key = hostKeyFor(subpageTarget());
                      if (!key) return;
                      MorinoHosts.pairingRevoke(key, deviceId);
                      void dispatch({ type: "ShowToast", message: t("navigator-pair-device-revoked"), level: "info" });
                      refreshPairingStatus(subpageTarget());
                    }}
                  />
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
                <Icon name="server" size={13.5} tintColor={token("muted-foreground")} />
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
                  <Icon name="plus" size={13} tintColor={token("foreground")} />
                </BaseButton>
              </View>
              <Scroll class="flex-1 min-h-0" contentClass="flex-col pb-3">
                <HostRail
                  snapshot={workspace}
                  selected={selectedTarget}
                  profiles={profiles}
                  blocked={busy}
                  onSelect={selectTarget}
                  onAddHost={startClientPairing}
                  onReloadProfiles={loadProfiles}
                  onPair={beginHostPairing}
                  onConnect={handleConnect}
                  onDisconnect={handleDisconnect}
                  onEdit={(prof) => { error.set(null); page.set({ kind: "edit", profile: prof }); }}
                  onRemove={(prof) => { error.set(null); page.set({ kind: "remove", profile: prof }); }}
                />
              </Scroll>
            </View>

            {/* Right detail pane */}
            <View class="flex-col flex-1 min-w-0 min-h-0 h-full">
              <View class="flex-row flex-none items-center justify-between gap-2 h-[46px] pl-[18px] pr-[14px] border-b border-border/35">
                <If
                  when={isDetailSubpage()}
                  else={
                    <Text class={`${TYPE.secondary} font-medium text-muted-foreground flex-1`} style={{ numberOfLines: 1 }}>
                      {`${roleHeaderLabel()} · ${hostDisplayName(subpageTarget())}`}
                    </Text>
                  }
                >
                  <BaseButton
                    testID="host-subpage-back"
                    disabled={busy()}
                    accessibilityLabel={t("navigator-host-back")}
                    onPress={() => page.set({ kind: "details", target: subpageTarget() })}
                    class={`h-7 -ml-1.5 px-2.5 flex-row items-center gap-1 rounded-full hover:bg-foreground/6 ${MOTION_CLASS.button}`}
                  >
                    <Icon name="chevron-left" size={13} tintColor={token("muted-foreground")} />
                    <Text class={`${TYPE.secondary} font-medium text-muted-foreground`} style={{ numberOfLines: 1 }}>
                      {hostDisplayName(subpageTarget())}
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
                  <Icon name="close" size={13} tintColor={token("muted-foreground")} />
                </BaseButton>
              </View>

              <Scroll class="flex-1 min-h-0" contentClass="flex-col px-5 py-4 gap-4">
                <If when={busy()}>
                  <View class="flex-row items-center gap-2 rounded-[10px] bg-inset/60 px-3 py-2">
                    <Spinner size={13} tintColor={token("muted-foreground")} />
                    <Text class={`${TYPE.secondary} text-muted-foreground`}>
                      {t("navigator-host-profiles-pending")}
                    </Text>
                  </View>
                </If>
                <If when={page().kind === "devices"}>
                  <DevicesSubpage
                    snapshot={workspace}
                    target={subpageTarget}
                    devices={pairingDevices}
                    blocked={busy}
                    onPair={beginHostPairing}
                    onRevoke={(deviceId) => {
                      const key = hostKeyFor(subpageTarget());
                      if (!key) return;
                      MorinoHosts.pairingRevoke(key, deviceId);
                      void dispatch({ type: "ShowToast", message: t("navigator-pair-device-revoked"), level: "info" });
                      refreshPairingStatus(subpageTarget());
                    }}
                  />
                </If>
                <If when={page().kind === "projects"}>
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
                    onArchiveProject={handleArchiveProject}
                  />
                </If>
                <If when={page().kind === "transport"}>
                  <TransportSubpage
                    target={subpageTarget}
                    snapshot={transportSnapshot}
                    deviceCount={() => pairingDevices().length}
                    saving={transportSaving}
                    error={transportError}
                    onSave={(payload) => handleSaveTransport(subpageTarget(), payload)}
                  />
                </If>
                <If when={page().kind !== "devices" && page().kind !== "projects" && page().kind !== "transport"}>
                  <HostDetails
                    snapshot={workspace}
                    target={subpageTarget}
                    profiles={profiles}
                    deviceCount={() => pairingDevices().length}
                    transport={transportSnapshot}
                    probingLatency={probingLatency}
                    onProbeLatency={handleProbeLatency}
                    blocked={busy}
                    onPair={beginHostPairing}
                    onOpenTransport={(tgt) => {
                      transportError.set(null);
                      refreshTransport(tgt);
                      page.set({ kind: "transport", target: tgt });
                    }}
                    onOpenDevices={(tgt) => { refreshPairingStatus(tgt); page.set({ kind: "devices", target: tgt }); }}
                    onOpenProjects={(tgt) => { showArchived.set(false); page.set({ kind: "projects", target: tgt }); }}
                    onConnect={handleConnect}
                    onDisconnect={handleDisconnect}
                    onEditProfile={(prof) => { error.set(null); page.set({ kind: "edit", profile: prof }); }}
                    onRemoveProfile={(prof) => { error.set(null); page.set({ kind: "remove", profile: prof }); }}
                    onRenameHost={(tgt, currentName) => {
                      error.set(null);
                      page.set({ kind: "name", target: tgt, projectId: null, currentName });
                    }}
                  />
                </If>
              </Scroll>
            </View>
          </View>

          {/* Layered sub-dialog overlay over the desktop workbench */}
          <If when={isSubdialogPage(page())}>
            <View class="absolute inset-0 items-center justify-center rounded-[18px]">
              <BaseButton
                accessibilityLabel={t("navigator-cancel")}
                onPress={() => { if (!busy()) dismissSubdialog(); }}
                class={`absolute inset-0 rounded-[18px] ${platform.desktop ? "bg-black/25" : "bg-black/45"}`}
              />
              <View class="relative w-[420px] max-w-[92%] rounded-[16px] border border-border/60 bg-popover p-[18px] shadow-xl gap-3">
                <View class="flex-row items-center justify-between gap-2">
                  <Text class={`${TYPE.heading} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
                    {subdialogTitle(page())}
                  </Text>
                  <BaseButton
                    testID={page().kind === "pairHost" ? "host-pairing-cancel" : "host-subdialog-close"}
                    disabled={busy()}
                    accessibilityLabel={t("navigator-cancel")}
                    onPress={dismissSubdialog}
                    class={`h-7 w-7 items-center justify-center rounded-full hover:bg-foreground/10 ${MOTION_CLASS.iconButton}`}
                  >
                    <Icon name="close" size={13} tintColor={token("muted-foreground")} />
                  </BaseButton>
                </View>
                {renderSubdialogContent(page())}
              </View>
            </View>
          </If>
          </View>
        </If>
      </View>
    </ModalDialog>
  );
}
