import {
  ActionSheet,
  Badge,
  createSheetTransition,
  GLASS_CLASS,
  glassLiftedShadow,
  glassOverlayStyle,
  glassPopupMacos,
  glassShadow,
  Icon,
  ICON_SIZE,
  ListRow,
  menuPopupClass,
  MOTION_CLASS,
  TYPE,
} from "@morino/kit";
import { colorScheme, platform, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Menu, MenuItem, MenuSeparator } from "nsh/base";
import type { HostSummary, WorkspaceBridgeSnapshot } from "morino-client/native";
import { isCompactLayout, t } from "@/state";
import {
  findHostForTarget,
  formatLatencyMs,
  hasLatency,
  hostStatusPill,
  latencyTone,
  latencyToneTextClass,
  latencyToneToken,
  resolveHostDotColor,
  targetsEqual,
  type HostTarget,
  type PairReturn,
  type ProfileEntry,
} from "@/hosts/model";

function HostDot(props: { color: string | null | undefined; idx: number; online: boolean }) {
  const fill = () => resolveHostDotColor(props.color, props.idx, colorScheme() === "dark");
  return (
    <View
      class="flex-none rounded-full"
      style={{
        width: 7,
        height: 7,
        backgroundColor: fill(),
        opacity: props.online ? 1 : 0.4,
      }}
    />
  );
}

function StatusPill(props: { host: HostSummary | null }) {
  const status = () => hostStatusPill(props.host);
  return (
    <If
      when={status().kind === "auth"}
      else={<Badge label={status().label} tone={status().tone} dot={status().dot} />}
    >
      <View class="flex-row flex-none items-center gap-1 rounded-full border border-status-warning/30 bg-status-warning/14 px-2 py-[2px]">
        <Icon name="key" size={9.5} tintColor={token("status-warning")} />
        <Text class={`${TYPE.caption} font-medium text-status-warning`}>{status().label}</Text>
      </View>
    </If>
  );
}

function RemoteRowMenu(props: {
  profile: ProfileEntry;
  host: HostSummary | null;
  blocked: boolean;
  onOpenChange?: (open: boolean) => void;
  onPair: (target: HostTarget, returnTo: PairReturn) => void;
  onConnect: (profileId: string) => void;
  onEdit: (target: HostTarget, profile: ProfileEntry) => void;
  onRemove: (profile: ProfileEntry) => void;
}) {
  const target = (): HostTarget => ({ kind: "remote", profileId: props.profile.id });
  const online = () => props.host?.connected === true;
  const canPair = () => online() && props.host?.canManagePairing === true;
  const sheetOpen = signal(false);
  const sheet = createSheetTransition(sheetOpen);
  if (isCompactLayout()) {
    return (
      <>
        <BaseButton
          testID={`host-row-menu-${props.profile.id}`}
          accessibilityLabel={props.profile.label}
          disabled={props.blocked}
          onPress={() => sheetOpen.set(true)}
          class={`h-[44px] w-[44px] items-center justify-center rounded-full ${MOTION_CLASS.iconButton}`}
        >
          <View
            class={`h-[34px] w-[34px] items-center justify-center ${GLASS_CLASS.pill}`}
            style={{ boxShadow: glassShadow() }}
          >
            <Icon name="ellipsis" size={ICON_SIZE.sm()} tintColor={token("icon-active")} />
          </View>
        </BaseButton>
        <ActionSheet
          testID={`host-row-sheet-${props.profile.id}`}
          open={sheetOpen()}
          onClose={sheet.close}
          onDismissed={sheet.onDismissed}
          title={props.host?.hostname || props.profile.label}
          closeLabel={t("common-close")}
        >
          <If when={canPair()}>
            <ListRow
              testID={`host-row-action-pair-${props.profile.id}`}
              title={t("navigator-pair-new-device")}
              leading={<Icon name="link" size={ICON_SIZE.md()} tintColor={token("icon")} />}
              disabled={props.blocked}
              onPress={() => sheet.closeThen(() => props.onPair(target(), "list"))}
            />
          </If>
          <If when={!online()}>
            <ListRow
              testID={`host-row-action-connect-${props.profile.id}`}
              title={t("navigator-host-connect", { host: props.profile.label })}
              leading={<Icon name="link" size={ICON_SIZE.md()} tintColor={token("icon")} />}
              disabled={props.blocked}
              onPress={() => sheet.closeThen(() => props.onConnect(props.profile.id))}
            />
          </If>
          <ListRow
            testID={`host-row-action-edit-${props.profile.id}`}
            title={t("navigator-host-edit")}
            leading={<Icon name="pencil" size={ICON_SIZE.md()} tintColor={token("icon")} />}
            disabled={props.blocked}
            onPress={() => sheet.closeThen(() => props.onEdit(target(), props.profile))}
          />
          <View class="my-1 mx-1 h-px bg-border/45" />
          <BaseButton
            testID={`host-row-action-remove-${props.profile.id}`}
            disabled={props.blocked}
            accessibilityLabel={t("navigator-host-delete")}
            onPress={() => sheet.closeThen(() => props.onRemove(props.profile))}
            class="min-h-[54px] w-full flex-row items-center gap-[12px] rounded-[12px] px-4 py-[10px] hover:bg-destructive/10 active:bg-destructive/14"
          >
            <Icon name="trash" size={ICON_SIZE.md()} tintColor={token("destructive")} />
            <Text class={`${TYPE.mobileBody} font-medium text-destructive`}>
              {t("navigator-host-delete")}
            </Text>
          </BaseButton>
        </ActionSheet>
      </>
    );
  }
  return (
    <Menu
      onOpenChange={(event) => props.onOpenChange?.(event.open)}
      trigger={
        <View
          testID={`host-row-menu-${props.profile.id}`}
          accessibilityLabel={props.profile.label}
          class="h-6 w-6 items-center justify-center rounded-full hover:bg-foreground/10"
        >
          <Icon name="ellipsis" size={13} tintColor={token("icon")} />
        </View>
      }
      popupClass={menuPopupClass("min-w-[168px]")}
      popupStyle={glassOverlayStyle("menu")}
      popupMacos={glassPopupMacos()}
      popupStartingClass={MOTION_CLASS.menuStartingDown}
      popupEndingClass={MOTION_CLASS.menuEndingDown}
    >
      <If when={canPair()}>
        <MenuItem
          onSelect={() => props.onPair(target(), "list")}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="link" size={13} tintColor={token("icon")} />
          <Text class={`${TYPE.menu} text-popover-foreground`}>{t("navigator-pair-new-device")}</Text>
        </MenuItem>
      </If>
      <If when={!online()}>
        <MenuItem
          disabled={props.blocked}
          onSelect={() => props.onConnect(props.profile.id)}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="link" size={13} tintColor={token("icon")} />
          <Text class={`${TYPE.menu} text-popover-foreground`}>
            {t("navigator-host-connect", { host: props.profile.label })}
          </Text>
        </MenuItem>
      </If>
      <MenuItem
        disabled={props.blocked}
        onSelect={() => props.onEdit(target(), props.profile)}
        class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
      >
        <Icon name="pencil" size={13} tintColor={token("icon")} />
        <Text class={`${TYPE.menu} text-popover-foreground`}>{t("navigator-host-edit")}</Text>
      </MenuItem>
      <MenuSeparator class="my-[5px] mx-[6px] h-px bg-border/55" />
      <MenuItem
        disabled={props.blocked}
        onSelect={() => props.onRemove(props.profile)}
        class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
      >
        <Icon name="trash" size={13} tintColor={token("destructive")} />
        <Text class={`${TYPE.menu} text-destructive`}>{t("navigator-host-delete")}</Text>
      </MenuItem>
    </Menu>
  );
}

function RailLatency(props: { testID: string; ms: number | null | undefined }) {
  const tone = () => latencyTone(props.ms);
  return (
    <View testID={props.testID} class="flex-row flex-none items-center gap-1">
      <Icon name="signal" size={11} tintColor={token(latencyToneToken(tone()))} />
      <Text
        class={`${TYPE.micro} font-mono flex-none ${latencyToneTextClass(tone())}`}
        style={{
          fontVariant: ["tabular-nums"],
          fontFamily: "var(--font-terminal, var(--font-mono, monospace))",
        }}
      >
        {formatLatencyMs(props.ms)}
      </Text>
    </View>
  );
}

export function HostRail(props: {
  snapshot: () => WorkspaceBridgeSnapshot;
  selected: () => HostTarget;
  localColor: () => string | null;
  profiles: () => ProfileEntry[] | null;
  blocked: () => boolean;
  onSelect: (target: HostTarget) => void;
  onAddHost: () => void;
  onReloadProfiles: () => void;
  onPair: (target: HostTarget, returnTo: PairReturn) => void;
  onConnect: (profileId: string) => void;
  onEdit: (target: HostTarget, profile: ProfileEntry) => void;
  onRemove: (profile: ProfileEntry) => void;
}) {
  const localRow = () => findHostForTarget(props.snapshot(), { kind: "local" });
  const attachedRow = () => findHostForTarget(props.snapshot(), { kind: "attached" });
  const localOnline = () => localRow()?.connected === true;
  const localName = () => localRow()?.hostname || localRow()?.label || t("navigator-host-local");
  const localColor = () => props.localColor() ?? localRow()?.color ?? "preset:green";
  const remoteProfiles = () => props.profiles();

  return (
    <View class="flex-col w-full gap-1 px-2 py-1">
      <If when={platform.desktop}>
        <View testID="host-manager-local" class="flex-row items-center w-full">
          <BaseButton
            testID="host-local-details"
            disabled={props.blocked()}
            accessibilityLabel={localName()}
            onPress={() => props.onSelect({ kind: "local" })}
            class={`flex-row flex-1 items-start gap-2.5 border-[0.5px] px-[11px] py-[9px] ${isCompactLayout() ? "rounded-[14px]" : "rounded-[10px]"} ${MOTION_CLASS.row} ${targetsEqual(props.selected(), { kind: "local" }) ? "border-glass-edge bg-selected-row" : "border-transparent hover:bg-glass-fill"}`}
            style={{ boxShadow: targetsEqual(props.selected(), { kind: "local" }) ? glassLiftedShadow() : undefined }}
          >
            <View class="pt-[5px] flex-none">
              <HostDot color={localColor()} idx={0} online={localOnline()} />
            </View>
            <View class="flex-col flex-1 min-w-0 gap-[4px]">
              <Text class={`${TYPE.workspace} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
                {localName()}
              </Text>
              <View class="flex-row items-center justify-between gap-2 min-h-[18px]">
                <StatusPill host={localRow()} />
                <If when={localOnline() && hasLatency(localRow()?.latencyMs)}>
                  <RailLatency testID="host-rail-latency-local" ms={localRow()?.latencyMs} />
                </If>
              </View>
            </View>
          </BaseButton>
        </View>
      </If>

      <If when={attachedRow() !== null}>
        <BaseButton
          disabled={props.blocked()}
          accessibilityLabel={attachedRow()?.hostname || t("navigator-host-attached")}
          onPress={() => props.onSelect({ kind: "attached" })}
          class={`flex-row w-full items-start gap-2.5 border-[0.5px] px-[11px] py-[9px] ${isCompactLayout() ? "rounded-[14px]" : "rounded-[10px]"} ${MOTION_CLASS.row} ${targetsEqual(props.selected(), { kind: "attached" }) ? "border-glass-edge bg-selected-row" : "border-transparent hover:bg-glass-fill"}`}
          style={{ boxShadow: targetsEqual(props.selected(), { kind: "attached" }) ? glassLiftedShadow() : undefined }}
        >
          <View class="pt-[5px] flex-none">
            <HostDot color={attachedRow()?.color} idx={1} online={attachedRow()?.connected === true} />
          </View>
          <View class="flex-col flex-1 min-w-0 gap-[4px]">
            <Text class={`${TYPE.workspace} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
              {attachedRow()?.hostname || t("navigator-host-attached")}
            </Text>
            <View class="flex-row items-center justify-between gap-2 min-h-[18px]">
              <StatusPill host={attachedRow()} />
              <If when={attachedRow()?.connected === true && hasLatency(attachedRow()?.latencyMs)}>
                <RailLatency testID="host-rail-latency-attached" ms={attachedRow()?.latencyMs} />
              </If>
            </View>
          </View>
        </BaseButton>
      </If>

      <If
        when={remoteProfiles() !== null}
        else={
          <View class="px-2 py-1.5">
            <BaseButton
              disabled={props.blocked()}
              onPress={props.onReloadProfiles}
              class={`flex-row items-center justify-center gap-1.5 rounded-full border border-border/50 bg-secondary hover:bg-hover ${isCompactLayout() ? "h-10 px-4" : "h-7 px-3"}`}
            >
              <Icon name="refresh-cw" size={12} tintColor={token("icon-active")} />
              <Text class={`${TYPE.secondary} text-foreground`}>{t("navigator-host-profiles-reload")}</Text>
            </BaseButton>
          </View>
        }
      >
        <If
          when={(remoteProfiles() ?? []).length > 0}
          else={
            <View class="px-2 pt-2 pb-1">
              <BaseButton
                disabled={props.blocked()}
                onPress={props.onAddHost}
                class={`w-full flex-row items-center justify-center gap-1.5 ${isCompactLayout() ? "h-11 px-4" : "h-8 px-3"} ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
                style={{ boxShadow: glassShadow() }}
              >
                <Icon name="plus" size={12} tintColor={token("icon-active")} />
                <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                  {t("navigator-pair-with-host")}
                </Text>
              </BaseButton>
            </View>
          }
        >
          <Each of={remoteProfiles() ?? []} key={(entry) => entry.id}>
            {(entry) => {
              const hovered = signal(false);
              const menuOpen = signal(false);
              const host = () => findHostForTarget(props.snapshot(), { kind: "remote", profileId: entry().id });
              const target = (): HostTarget => ({ kind: "remote", profileId: entry().id });
              const selected = () => targetsEqual(props.selected(), target());
              const showDesktopOverlay = () => hovered() || menuOpen();
              const idx = () => (remoteProfiles() ?? []).findIndex((p) => p.id === entry().id) + 1;
              const rowColor = () => entry().color ?? host()?.color;
              const rowOnline = () => host()?.connected === true;
              return (
                <View
                  class="relative flex-row items-center w-full"
                  onMouseEnter={() => hovered.set(true)}
                  onMouseLeave={() => hovered.set(false)}
                >
                  <BaseButton
                    testID="host-profile-details"
                    disabled={props.blocked()}
                    accessibilityLabel={entry().label}
                    onPress={() => props.onSelect(target())}
                    class={`flex-row flex-1 items-start gap-2.5 border-[0.5px] py-[9px] ${isCompactLayout() ? "min-h-[60px] rounded-[14px] pl-[11px] pr-[58px]" : "rounded-[10px] px-[11px]"} ${MOTION_CLASS.row} ${selected() ? "border-glass-edge bg-selected-row" : showDesktopOverlay() ? "border-transparent bg-glass-fill" : "border-transparent"}`}
                    style={{ boxShadow: selected() ? glassLiftedShadow() : undefined }}
                  >
                    <View class="pt-[5px] flex-none">
                      <HostDot color={rowColor()} idx={idx()} online={rowOnline()} />
                    </View>
                    <View class="flex-col flex-1 min-w-0 gap-[4px]">
                      <Text class={`${TYPE.workspace} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
                        {host()?.hostname || entry().label}
                      </Text>
                      <View class="flex-row items-center justify-between gap-2 min-h-[18px]">
                        <StatusPill host={host()} />
                        <If when={rowOnline() && hasLatency(host()?.latencyMs)}>
                          <RailLatency testID={`host-rail-latency-${entry().id}`} ms={host()?.latencyMs} />
                        </If>
                      </View>
                    </View>
                  </BaseButton>
                  <If
                    when={isCompactLayout()}
                    else={
                      <View
                        testID={`host-row-menu-overlay-${entry().id}`}
                        class={`absolute right-[0.5px] top-[0.5px] bottom-[0.5px] flex-row items-center justify-end pr-1.5 rounded-r-[9.5px] overflow-hidden ${MOTION_CLASS.hoverActions}`}
                        style={{
                          width: 64,
                          opacity: showDesktopOverlay() ? 1 : 0,
                          pointerEvents: showDesktopOverlay() ? "box-none" : "none",
                        }}
                      >
                        <View
                          testID={`host-row-menu-scrim-${entry().id}`}
                          class="absolute inset-0 rounded-r-[9.5px]"
                          style={{
                            pointerEvents: "none",
                            backdropFilter: "blur(8px)",
                            maskImage: "linear-gradient(90deg, transparent 0%, #000000 48%, #000000 100%)",
                            backgroundImage: `linear-gradient(90deg, transparent 0%, ${selected() ? token("selected-row") : token("hover")} 54%, ${selected() ? token("selected-row") : token("hover")} 100%)`,
                          }}
                        />
                        <View
                          class="flex-none"
                          style={{ pointerEvents: showDesktopOverlay() ? "auto" : "none" }}
                        >
                          <RemoteRowMenu
                            profile={entry()}
                            host={host()}
                            blocked={props.blocked()}
                            onOpenChange={(open) => menuOpen.set(open)}
                            onPair={props.onPair}
                            onConnect={props.onConnect}
                            onEdit={props.onEdit}
                            onRemove={props.onRemove}
                          />
                        </View>
                      </View>
                    }
                  >
                    <View
                      class={`absolute right-1.5 top-0 bottom-0 items-center justify-center ${MOTION_CLASS.hoverActions}`}
                      style={{ opacity: 1 }}
                    >
                      <RemoteRowMenu
                        profile={entry()}
                        host={host()}
                        blocked={props.blocked()}
                        onPair={props.onPair}
                        onConnect={props.onConnect}
                        onEdit={props.onEdit}
                        onRemove={props.onRemove}
                      />
                    </View>
                  </If>
                </View>
              );
            }}
          </Each>
        </If>
      </If>
    </View>
  );
}
