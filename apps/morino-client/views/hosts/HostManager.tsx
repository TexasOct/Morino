import { GLASS_CLASS, glassOverlayStyle, glassShadow, Icon, MOTION_CLASS, Spinner, TYPE } from "@morino/kit";
import { effect, keyboardFrame, platform, safeArea, Scroll, Text, token, View, windowSize } from "nsh";
import { Button as BaseButton, Dialog as ModalDialog } from "nsh/base";
import { MorinoHosts } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { HostRail } from "@/hosts/HostRail";
import { isSubdialogPage, parseClientPairingSnapshot } from "@/hosts/model";
import { isCompactLayout, t, workspace } from "@/state";
import { hostManagerOpen } from "@/state/dialogs";
import { useOcclusion } from "@/surface/guards/occlusion";
import {
  backLabel,
  beginHostPairing,
  cancelActivePairing,
  closeAll,
  dismissSubdialog,
  ensureHostAgentsSubscription,
  handleBackNavigation,
  handleConnect,
  hydrateCachedAgents,
  loadProfiles,
  probeLatency,
  refreshAgents,
  refreshPairingStatus,
  refreshTransports,
  refreshUpdateStatus,
  selectTarget,
  startClientPairing,
} from "./manager/actions";
import {
  agentsError,
  busy,
  clientPairing,
  error,
  getLastHostAgentsSyncRev,
  getLastRouteSyncSeq,
  hostDisplayName,
  hostKeyFor,
  isDetailSubpage,
  isPairPollInFlight,
  isUpdatePollInFlight,
  liveHostAgentsSync,
  localColor,
  page,
  pairingRemaining,
  pairingSession,
  probingLatency,
  profiles,
  selectedTarget,
  setClientPollTimer,
  setCountdownTimer,
  setLastHostAgentsSyncRev,
  setLastRouteSyncSeq,
  setPairPollInFlight,
  setPairPollTimer,
  setUpdatePollInFlight,
  setUpdatePollTimer,
  showArchived,
  stopTimers,
  subdialogTitle,
  subpageTarget,
  transportError,
  updateByHost,
} from "./manager/state";
import { renderMainContent, renderSubdialogContent } from "./manager/views";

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
      setLastRouteSyncSeq(workspace().routeSyncSeq ?? 0);
      setLastHostAgentsSyncRev(liveHostAgentsSync()?.()?.revision ?? -1);
      page.set(compact ? { kind: "list" } : { kind: "details", target: { kind: "local" } });
      ensureHostAgentsSubscription();
      hydrateCachedAgents({ kind: "local" });
      void loadProfiles();
      probeLatency();
      void refreshUpdateStatus({ kind: "local" });
      void refreshAgents({ kind: "local" });
    });

    stopTimers();
    // Only poll pairing status when an active pairHost session is open (with in-flight guard).
    setPairPollTimer(
      setInterval(() => {
        if (!open() || isPairPollInFlight()) return;
        const current = page();
        if (current.kind !== "pairHost") return;
        setPairPollInFlight(true);
        void refreshPairingStatus(current.target).finally(() => {
          setPairPollInFlight(false);
        });
      }, 1500),
    );
    setCountdownTimer(
      setInterval(() => {
        if (!open() || pairingSession() === null) return;
        const rem = pairingRemaining();
        if (rem > 0) pairingRemaining.set(rem - 1);
      }, 1000),
    );
    setClientPollTimer(
      setInterval(() => {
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
      }, 200),
    );
    // Poll update status only while an active async check/download/install/restart is in flight.
    setUpdatePollTimer(
      setInterval(() => {
        if (!open() || isUpdatePollInFlight()) return;
        const tgt = selectedTarget();
        const key = hostKeyFor(tgt);
        if (!key) return;
        const cur = updateByHost()[key];
        const st = cur?.state.state;
        if (st !== "checking" && st !== "downloading" && st !== "installing" && st !== "restarting") {
          return;
        }
        setUpdatePollInFlight(true);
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
            setUpdatePollInFlight(false);
          });
      }, 500),
    );
    return () => {
      cancelled = true;
      stopTimers();
    };
  });

  // Event-driven route sync refresh (replaces unconditional 1500ms background polling).
  effect(() => {
    const seq = workspace().routeSyncSeq ?? 0;
    if (!open() || seq === getLastRouteSyncSeq()) return;
    setLastRouteSyncSeq(seq);
    const tgt = selectedTarget();
    void refreshTransports(tgt);
    void refreshPairingStatus(tgt);
    void refreshAgents(tgt);
  });

  // Live multi-client agent sync pushed from the daemon's `host.agents_observe` stream.
  effect(() => {
    const rev = liveHostAgentsSync()?.()?.revision ?? 0;
    if (!open() || rev === getLastHostAgentsSyncRev()) return;
    setLastHostAgentsSyncRev(rev);
    const tgt = selectedTarget();
    queueMicrotask(() => {
      hydrateCachedAgents(tgt);
    });
  });

  const handleDialogDismiss = () => {
    if (busy()) return;
    if (isSubdialogPage(page())) {
      dismissSubdialog();
    } else {
      closeAll();
    }
  };

  const mobileSheetHeight = () => Math.max(320, Math.round(windowSize().height * 0.84));
  const mobileSheetMaxHeight = () => Math.max(320, Math.round(windowSize().height * 0.92));

  return (
    <ModalDialog
      testID="host-manager-dialog"
      open={open()}
      closeOnEscape={false}
      closeOnBackdropPress={false}
      closeOnSwipe={false}
      accessibilityLabel={t("navigator-host-manage")}
      onCancel={handleDialogDismiss}
      onOpenChange={(event) => {
        if (!event.open) {
          closeAll();
        }
      }}
      animation="fade"
      backdropClass={platform.desktop ? "bg-black/25" : "bg-black/45"}
      style={glassOverlayStyle(
        isCompactLayout() ? "sheet" : "dialog",
        isCompactLayout()
          ? { height: mobileSheetHeight(), maxHeight: mobileSheetMaxHeight() }
          : undefined,
      )}
      class={
        isCompactLayout()
          ? "mt-auto mx-0 flex-col w-full max-w-full overflow-hidden rounded-t-[24px] rounded-b-none"
          : "m-auto flex-col w-[760px] max-w-full h-[560px] max-h-full overflow-hidden rounded-[18px]"
      }
    >
      <View class="relative flex-1 w-full h-full min-h-0">
        <If
          when={!isCompactLayout()}
          else={
            /* Compact / mobile push-pop NavStack bottom sheet */
            <View
              class="flex-col w-full flex-1 min-h-0"
              style={{ paddingBottom: platform.desktop ? 0 : Math.max(safeArea().bottom, keyboardFrame().height) }}
            >
              <View class="items-center justify-center pt-2.5 pb-1 flex-none">
                <View class="w-9 h-1 rounded-full bg-foreground/15" />
              </View>
              <View class="flex-row flex-none items-center gap-2.5 px-4 pb-3 pt-1 border-b border-border/35">
                <If when={page().kind !== "list"}>
                  <BaseButton
                    testID="host-subpage-back"
                    disabled={busy()}
                    accessibilityLabel={t("navigator-host-back")}
                    onPress={handleBackNavigation}
                    class={`h-10 w-10 items-center justify-center ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
                    style={{ boxShadow: glassShadow() }}
                  >
                    <Icon name="chevron-left" size={18} tintColor={token("icon-active")} />
                  </BaseButton>
                </If>
                <Text class={`${TYPE.mobileBarTitle} font-semibold text-foreground flex-1`} style={{ numberOfLines: 1 }}>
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
                    class={`h-10 w-10 items-center justify-center ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
                    style={{ boxShadow: glassShadow() }}
                  >
                    <Icon name="plus" size={18} tintColor={token("icon-active")} />
                  </BaseButton>
                </If>
                <BaseButton
                  testID="host-manager-close"
                  disabled={busy()}
                  accessibilityLabel={t("navigator-host-manager-close")}
                  onPress={closeAll}
                  class={`h-10 w-10 items-center justify-center ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
                  style={{ boxShadow: glassShadow() }}
                >
                  <Icon name="close" size={18} tintColor={token("icon")} />
                </BaseButton>
              </View>
              <Scroll class="flex-1 min-h-0" contentClass="flex-col px-4 pt-3.5 pb-5 gap-4">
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
              <View class="flex-col flex-none w-[224px] h-full min-h-0 bg-inset/80 border-r border-border/65">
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
              <View class="flex-col flex-1 min-w-0 min-h-0 h-full bg-popover/90">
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
                <View
                  class="relative w-[436px] max-w-[92%] max-h-[92%] flex-col rounded-[18px] p-[20px] gap-4"
                  style={glassOverlayStyle("dialog")}
                >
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
                  <Scroll class="min-h-0" contentClass="flex-col gap-4">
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
