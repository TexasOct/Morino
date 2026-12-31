import {
  ActionSheet,
  createSheetTransition,
  GLASS_CLASS,
  glassOverlayStyle,
  glassPopupMacos,
  glassShadow,
  Icon,
  MenuGlassPrimer,
  menuPopupClass,
  MOTION_CLASS,
  StatusDot,
  TYPE,
} from "@morino/kit";
import { colorScheme, computed, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { dispatch } from "@/host/actions";
import { hostMenuPhaseLabelKey, resolveHostDotColor } from "@/hosts/model";
import { getHostFilter, isCompactLayout, t, uiTypeStyle, workspace } from "@/state";
import { createGuardedMenuOpen, isSurfaceBlocked } from "@/surface/guards/gates";

export function HostPill() {
  const hosts = () => workspace().hosts ?? [];
  const blocked = () => isSurfaceBlocked();
  const hostSheetOpen = signal(false);
  const hostSheet = createSheetTransition(hostSheetOpen);
  const hostMenu = createGuardedMenuOpen(blocked);
  const currentLabel = computed(() => {
    const filter = getHostFilter();
    const list = hosts();
    if (filter) {
      const found = list.find((h) => h.key === filter);
      if (found) return found.hostname || found.label;
    }
    if (list.length > 1) return t("navigator-host-all");
    if (list.length === 1) return list[0]!.hostname || list[0]!.label;
    return workspace().serverHostname || t("navigator-host-remote");
  });
  const anyConnected = () => workspace().connected || hosts().some((h) => h.connected);
  const allSelected = () => getHostFilter() === null;
  const selectedHost = computed(() => {
    const filter = getHostFilter();
    if (!filter) return null;
    const list = hosts();
    const index = list.findIndex((h) => h.key === filter);
    if (index < 0) return null;
    const host = list[index]!;
    const extra = host as typeof host & { hostIndex?: number };
    return {
      host,
      idx: typeof extra.hostIndex === "number" ? extra.hostIndex : index,
    };
  });
  const pillContent = (
    <>
      <If
        when={selectedHost() !== null}
        else={<StatusDot tone={anyConnected() ? "done" : "error"} size={6} />}
      >
        <View
          class="flex-none rounded-full"
          style={{
            width: 6,
            height: 6,
            backgroundColor: resolveHostDotColor(
              selectedHost()?.host.color,
              selectedHost()?.idx ?? 0,
              colorScheme() === "dark",
            ),
            opacity: selectedHost()?.host.connected ? 1 : 0.45,
          }}
        />
      </If>
      <View class="flex-none">
        <Icon
          name="server"
          size={13}
          tintColor={token("icon")}
        />
      </View>
      <Text
        class={`min-w-0 shrink truncate ${TYPE.small} text-foreground`}
        style={uiTypeStyle("small", { fontWeight: 500, numberOfLines: 1, textOverflow: "ellipsis" })}
      >
        {currentLabel()}
      </Text>
      <View class="flex-none" style={{ transform: [{ rotate: "180deg" }] }}>
        <Icon name="chevron-down" size={12} tintColor={token("icon")} />
      </View>
    </>
  );
  if (isCompactLayout()) {
    return (
      <>
        <BaseButton
          testID="host-pill"
          accessibilityLabel={t("navigator-host-menu-title")}
          onPress={() => {
            if (!blocked()) hostSheetOpen.set(true);
          }}
          class={`max-w-full min-w-0 overflow-hidden flex-row items-center gap-[5px] h-[40px] px-[12px] ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
          style={{ opacity: 1, boxShadow: glassShadow() }}
        >
          {pillContent}
        </BaseButton>
        <ActionSheet
          testID="host-menu-sheet"
          open={hostSheetOpen()}
          onClose={hostSheet.close}
          onDismissed={hostSheet.onDismissed}
          title={t("navigator-host-menu-title")}
          closeLabel={t("workspace-close-tab")}
          footer={
            <BaseButton
              testID="host-manage-open"
              disabled={blocked()}
              onPress={() => {
                if (isSurfaceBlocked()) return;
                hostSheet.closeThen(() => {
                  void dispatch({ type: "RequestManageHosts" });
                });
              }}
              class={`min-h-[50px] w-full flex-row items-center gap-3 rounded-[12px] px-3.5 hover:bg-foreground/6 active:bg-foreground/10 ${MOTION_CLASS.row}`}
            >
              <View class="w-[20px] h-[20px] items-center justify-center flex-none">
                <Icon name="settings-2" size={17} tintColor={token("icon")} />
              </View>
              <Text class={`flex-1 min-w-0 ${TYPE.ui} font-medium text-popover-foreground`}>
                {t("navigator-host-manage")}
              </Text>
              <Icon name="chevron-right" size={16} tintColor={token("icon")} />
            </BaseButton>
          }
        >
          <BaseButton
            testID="host-menu-all"
            selected={allSelected()}
            onPress={() => {
              if (isSurfaceBlocked()) return;
              hostSheet.close();
              void dispatch({ type: "SetHostFilter", hostKey: null });
            }}
            class={`min-h-[54px] w-full flex-row items-center gap-3 rounded-[12px] px-3.5 py-2.5 ${MOTION_CLASS.row} ${
              allSelected()
                ? "bg-selected-row border-[0.5px] border-glass-edge"
                : "hover:bg-foreground/6 active:bg-foreground/10"
            }`}
            style={{ boxShadow: allSelected() ? glassShadow() : undefined }}
          >
            <View class="w-[20px] h-[20px] items-center justify-center flex-none">
              <Icon
                name="server"
                size={17}
                tintColor={token(allSelected() ? "icon-active" : "icon")}
              />
            </View>
            <View class="flex-1 min-w-0 flex-col gap-0.5">
              <Text
                class={`${TYPE.ui} ${allSelected() ? "font-semibold text-foreground" : "text-popover-foreground"}`}
                style={{ numberOfLines: 1 }}
              >
                {t("navigator-host-all")}
              </Text>
              <Text class={`${TYPE.secondary} text-muted-foreground`} style={{ numberOfLines: 1 }}>
                {t("navigator-host-all-summary", { count: hosts().length })}
              </Text>
            </View>
            <If when={allSelected()}>
              <Icon name="check" size={16} tintColor={token("icon-active")} />
            </If>
          </BaseButton>
          <Each of={hosts()} key={(host) => host.key}>
            {(host) => {
              const isSelected = () => getHostFilter() === host().key;
              const idx = () => {
                const extra = host() as typeof host extends () => infer T ? T & { hostIndex?: number } : never;
                if (typeof extra.hostIndex === "number") return extra.hostIndex;
                const found = hosts().findIndex((h) => h.key === host().key);
                return found >= 0 ? found : 0;
              };
              const isLocal = () => {
                const extra = host() as typeof host extends () => infer T ? T & { isLocal?: boolean } : never;
                return extra.isLocal === true || host().endpointKind === "local";
              };
              const subtitle = () => {
                const roleText = t(isLocal() ? "navigator-host-local" : "navigator-host-remote");
                const statusText = t(hostMenuPhaseLabelKey(host().phase));
                const extra = host() as typeof host extends () => infer T ? T & { activityStale?: boolean | null } : never;
                if (host().phase === "connected" && extra.activityStale === true) {
                  return `${roleText} · ${statusText} · ${t("navigator-host-activity-stale")}`;
                }
                return `${roleText} · ${statusText}`;
              };
              return (
                <BaseButton
                  testID={`host-menu-item-${host().key}`}
                  selected={isSelected()}
                  onPress={() => {
                    if (isSurfaceBlocked()) return;
                    hostSheet.close();
                    void dispatch({ type: "SetHostFilter", hostKey: host().key });
                  }}
                  class={`min-h-[54px] w-full flex-row items-center gap-3 rounded-[12px] px-3.5 py-2.5 ${MOTION_CLASS.row} ${
                    isSelected()
                      ? "bg-selected-row border-[0.5px] border-glass-edge"
                      : "hover:bg-foreground/6 active:bg-foreground/10"
                  }`}
                  style={{ boxShadow: isSelected() ? glassShadow() : undefined }}
                >
                  <View class="w-[20px] h-[20px] items-center justify-center flex-none">
                    <View
                      class="rounded-full"
                      style={{
                        width: 8,
                        height: 8,
                        backgroundColor: resolveHostDotColor(host().color, idx(), colorScheme() === "dark"),
                        opacity: host().connected ? 1 : 0.45,
                      }}
                    />
                  </View>
                  <View class="flex-1 min-w-0 flex-col gap-0.5">
                    <Text
                      class={`${TYPE.ui} ${isSelected() ? "font-semibold text-foreground" : "text-popover-foreground"}`}
                      style={{ numberOfLines: 1 }}
                    >
                      {host().hostname || host().label}
                    </Text>
                    <Text class={`${TYPE.secondary} text-muted-foreground`} style={{ numberOfLines: 1 }}>
                      {subtitle()}
                    </Text>
                  </View>
                  <If when={isSelected()}>
                    <Icon name="check" size={16} tintColor={token("icon-active")} />
                  </If>
                </BaseButton>
              );
            }}
          </Each>
        </ActionSheet>
      </>
    );
  }
  return (
    <Menu
      open={hostMenu.open()}
      onOpenChange={hostMenu.onOpenChange}
      placement="top"
      align="end"
      offset={6}
      class="max-w-full min-w-0"
      trigger={
        <View
          testID="host-pill"
          desktop={{ windowDrag: false }}
          accessibilityLabel={t("navigator-host-menu-title")}
          class={`max-w-full min-w-0 overflow-hidden flex-row items-center gap-[5px] h-[30px] px-[9px] ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
          style={{ opacity: 1, boxShadow: glassShadow() }}
        >
          {pillContent}
        </View>
      }
      popupClass={menuPopupClass("min-w-[236px] max-w-[300px]")}
      popupStyle={glassOverlayStyle("menu")}
      popupMacos={glassPopupMacos()}
      popupStartingClass={MOTION_CLASS.menuStartingUp}
      popupEndingClass={MOTION_CLASS.menuEndingUp}
    >
      <MenuGlassPrimer />
      <View class="px-[10px] pt-[5px] pb-[6px]">
        <Text
          class={`${TYPE.secondary} font-medium text-muted-foreground`}
          style={uiTypeStyle("secondary", { fontWeight: 500 })}
        >
          {t("navigator-host-menu-title")}
        </Text>
      </View>
      <View class="flex-col gap-[2px]">
        <MenuItem
          testID="host-menu-all"
          checked={allSelected()}
          onSelect={() => {
            if (isSurfaceBlocked()) return;
            void dispatch({ type: "SetHostFilter", hostKey: null });
          }}
          class={`flex-row items-center gap-2.5 rounded-[8px] px-2.5 py-[6px] ${MOTION_CLASS.row} ${
            allSelected()
              ? "bg-foreground/12 hover:bg-foreground/14 focus:bg-foreground/14"
              : "hover:bg-foreground/8 focus:bg-foreground/8"
          }`}
        >
          <View class="w-[16px] h-[16px] items-center justify-center flex-none">
            <Icon
              name="server"
              size={14}
              tintColor={token(allSelected() ? "icon-active" : "icon")}
            />
          </View>
          <View class="flex-1 min-w-0 flex-col gap-[1.5px]">
            <Text
              class={`min-w-0 truncate ${TYPE.menu} ${allSelected() ? "text-foreground" : "text-popover-foreground/90"}`}
              style={uiTypeStyle("menu", {
                fontWeight: allSelected() ? 550 : undefined,
                numberOfLines: 1,
                textOverflow: "ellipsis",
              })}
            >
              {t("navigator-host-all")}
            </Text>
            <Text
              class={`min-w-0 truncate ${TYPE.workspaceMetadata} font-normal text-muted-foreground`}
              style={uiTypeStyle("workspaceMetadata", { numberOfLines: 1, textOverflow: "ellipsis" })}
            >
              {t("navigator-host-all-summary", { count: hosts().length })}
            </Text>
          </View>
          <If when={allSelected()}>
            <View class="flex-none">
              <Icon name="check" size={13} tintColor={token("icon-active")} />
            </View>
          </If>
        </MenuItem>
        <Each of={hosts()} key={(host) => host.key}>
          {(host) => {
            const isSelected = () => getHostFilter() === host().key;
            const idx = () => {
              const extra = host() as typeof host extends () => infer T ? T & { hostIndex?: number } : never;
              if (typeof extra.hostIndex === "number") return extra.hostIndex;
              const found = hosts().findIndex((h) => h.key === host().key);
              return found >= 0 ? found : 0;
            };
            const isLocal = () => {
              const extra = host() as typeof host extends () => infer T ? T & { isLocal?: boolean } : never;
              return extra.isLocal === true || host().endpointKind === "local";
            };
            const subtitle = () => {
              const roleText = t(isLocal() ? "navigator-host-local" : "navigator-host-remote");
              const statusText = t(hostMenuPhaseLabelKey(host().phase));
              const extra = host() as typeof host extends () => infer T ? T & { activityStale?: boolean | null } : never;
              if (host().phase === "connected" && extra.activityStale === true) {
                return `${roleText} · ${statusText} · ${t("navigator-host-activity-stale")}`;
              }
              return `${roleText} · ${statusText}`;
            };
            return (
              <MenuItem
                testID={`host-menu-item-${host().key}`}
                checked={isSelected()}
                onSelect={() => {
                  if (isSurfaceBlocked()) return;
                  void dispatch({ type: "SetHostFilter", hostKey: host().key });
                }}
                class={`flex-row items-center gap-2.5 rounded-[8px] px-2.5 py-[6px] ${MOTION_CLASS.row} ${
                  isSelected()
                    ? "bg-foreground/12 hover:bg-foreground/14 focus:bg-foreground/14"
                    : "hover:bg-foreground/8 focus:bg-foreground/8"
                }`}
              >
                <View class="w-[16px] h-[16px] items-center justify-center flex-none">
                  <View
                    class="rounded-full"
                    style={{
                      width: 7,
                      height: 7,
                      backgroundColor: resolveHostDotColor(host().color, idx(), colorScheme() === "dark"),
                      opacity: host().connected ? 1 : 0.45,
                    }}
                  />
                </View>
                <View class="flex-1 min-w-0 flex-col gap-[1.5px]">
                  <Text
                    class={`min-w-0 truncate ${TYPE.menu} ${isSelected() ? "text-foreground" : "text-popover-foreground/90"}`}
                    style={uiTypeStyle("menu", {
                      fontWeight: isSelected() ? 550 : undefined,
                      numberOfLines: 1,
                      textOverflow: "ellipsis",
                    })}
                  >
                    {host().hostname || host().label}
                  </Text>
                  <Text
                    class={`min-w-0 truncate ${TYPE.workspaceMetadata} font-normal text-muted-foreground`}
                    style={uiTypeStyle("workspaceMetadata", { numberOfLines: 1, textOverflow: "ellipsis" })}
                  >
                    {subtitle()}
                  </Text>
                </View>
                <If when={isSelected()}>
                  <View class="flex-none">
                    <Icon name="check" size={13} tintColor={token("icon-active")} />
                  </View>
                </If>
              </MenuItem>
            );
          }}
        </Each>
      </View>
      <MenuSeparator class="my-[5px] mx-[6px] h-px bg-border/55" />
      <MenuItem
        testID="host-manage-open"
        disabled={blocked()}
        onSelect={() => {
          if (!isSurfaceBlocked()) void dispatch({ type: "RequestManageHosts" });
        }}
        class={`flex-row items-center gap-2.5 rounded-[8px] px-2.5 py-[6px] ${MOTION_CLASS.row} hover:bg-foreground/8 focus:bg-foreground/8`}
      >
        <View class="w-[16px] h-[16px] items-center justify-center flex-none">
          <Icon name="settings-2" size={14} tintColor={token("icon")} />
        </View>
        <Text
          class={`${TYPE.menu} text-popover-foreground`}
          style={uiTypeStyle("menu")}
        >
          {t("navigator-host-manage")}
        </Text>
      </MenuItem>
    </Menu>
  );
}
