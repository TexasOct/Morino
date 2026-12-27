import { GLASS_CLASS, glassLiftedShadow, glassShadow, Icon, MOTION_CLASS, TYPE } from "@morino/kit";
import { platform, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Menu, MenuItem, MenuSeparator } from "nsh/base";
import type { HostSummary, WorkspaceBridgeSnapshot } from "morino-client/native";
import { isCompactLayout, t } from "@/state";
import {
  findHostForTarget,
  formatLatencyMs,
  hasLatency,
  hostDotClass,
  hostMenuPhaseLabelKey,
  isRelayHost,
  latencyTone,
  latencyToneTextClass,
  targetsEqual,
  type HostTarget,
  type PairReturn,
  type ProfileEntry,
} from "@/hosts/model";

function HostDot(props: { idx: number; online: boolean }) {
  return (
    <View
      class={`flex-none rounded-full ${hostDotClass(props.idx)}`}
      style={{
        width: 7,
        height: 7,
        opacity: props.online ? 1 : 0.4,
      }}
    />
  );
}

function phaseWarning(phase: string): boolean {
  return phase === "connecting" || phase === "reconnecting" || phase === "syncing";
}

function RemoteRowMenu(props: {
  profile: ProfileEntry;
  host: HostSummary | null;
  blocked: boolean;
  onPair: (target: HostTarget, returnTo: PairReturn) => void;
  onConnect: (profileId: string) => void;
  onDisconnect: (profileId: string) => void;
  onEdit: (profile: ProfileEntry) => void;
  onRemove: (profile: ProfileEntry) => void;
}) {
  const target = (): HostTarget => ({ kind: "remote", profileId: props.profile.id });
  const online = () => props.host?.connected === true;
  const canPair = () => online() && props.host?.canManagePairing === true;
  return (
    <Menu
      trigger={
        <View
          testID={`host-row-menu-${props.profile.id}`}
          accessibilityLabel={props.profile.label}
          class={`items-center justify-center rounded-full hover:bg-foreground/10 ${isCompactLayout() ? "h-10 w-10" : "h-6 w-6"}`}
        >
          <Icon name="ellipsis" size={isCompactLayout() ? 16 : 13} tintColor={token("muted-foreground")} />
        </View>
      }
      popupClass="min-w-[168px] rounded-[14px] border border-border/70 bg-popover p-[5.25px] shadow-md"
    >
      <If when={canPair()}>
        <MenuItem
          onSelect={() => props.onPair(target(), "list")}
          class="flex-row items-center gap-2 rounded-[9px] px-2.5 py-2 hover:bg-foreground/6 focus:bg-foreground/6"
        >
          <Icon name="link" size={13} tintColor={token("muted-foreground")} />
          <Text class={`${TYPE.menu} text-popover-foreground`}>{t("navigator-pair-new-device")}</Text>
        </MenuItem>
      </If>
      <If when={!online()}>
        <MenuItem
          disabled={props.blocked}
          onSelect={() => props.onConnect(props.profile.id)}
          class="flex-row items-center gap-2 rounded-[9px] px-2.5 py-2 hover:bg-foreground/6 focus:bg-foreground/6"
        >
          <Icon name="link" size={13} tintColor={token("muted-foreground")} />
          <Text class={`${TYPE.menu} text-popover-foreground`}>
            {t("navigator-host-connect", { host: props.profile.label })}
          </Text>
        </MenuItem>
      </If>
      <MenuItem
        disabled={props.blocked}
        onSelect={() => props.onEdit(props.profile)}
        class="flex-row items-center gap-2 rounded-[9px] px-2.5 py-2 hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="pencil" size={13} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`}>{t("navigator-host-edit")}</Text>
      </MenuItem>
      <MenuSeparator class="my-[5px] mx-[6px] h-px bg-border/55" />
      <MenuItem
        disabled={props.blocked}
        onSelect={() => props.onRemove(props.profile)}
        class="flex-row items-center gap-2 rounded-[9px] px-2.5 py-2 hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="trash" size={13} tintColor={token("destructive")} />
        <Text class={`${TYPE.menu} text-destructive`}>{t("navigator-host-delete")}</Text>
      </MenuItem>
    </Menu>
  );
}

export function HostRail(props: {
  snapshot: () => WorkspaceBridgeSnapshot;
  selected: () => HostTarget;
  profiles: () => ProfileEntry[] | null;
  blocked: () => boolean;
  onSelect: (target: HostTarget) => void;
  onAddHost: () => void;
  onReloadProfiles: () => void;
  onPair: (target: HostTarget, returnTo: PairReturn) => void;
  onConnect: (profileId: string) => void;
  onDisconnect: (profileId: string) => void;
  onEdit: (profile: ProfileEntry) => void;
  onRemove: (profile: ProfileEntry) => void;
}) {
  const localRow = () => findHostForTarget(props.snapshot(), { kind: "local" });
  const attachedRow = () => findHostForTarget(props.snapshot(), { kind: "attached" });
  const localOnline = () => localRow()?.connected === true;
  const localName = () => localRow()?.hostname || localRow()?.label || t("navigator-host-local");
  const localSub = () => {
    const row = localRow();
    const localLabel = t("navigator-host-local");
    return `${localLabel} · ${t(hostMenuPhaseLabelKey(row?.phase ?? "disconnected"))}`;
  };
  const remoteProfiles = () => props.profiles();

  return (
    <View class="flex-col w-full gap-0.5 px-2 py-1">
      <If when={platform.desktop}>
        <View testID="host-manager-local" class="flex-row items-center w-full">
          <BaseButton
            testID="host-local-details"
            disabled={props.blocked()}
            accessibilityLabel={localName()}
            onPress={() => props.onSelect({ kind: "local" })}
            class={`flex-row flex-1 items-center gap-2.5 rounded-[10px] border-[0.5px] px-3 py-2.5 ${MOTION_CLASS.row} ${targetsEqual(props.selected(), { kind: "local" }) ? "border-glass-edge bg-selected-row" : "border-transparent hover:bg-glass-fill"}`}
            style={{ boxShadow: targetsEqual(props.selected(), { kind: "local" }) ? glassLiftedShadow() : undefined }}
          >
            <HostDot idx={0} online={localOnline()} />
            <View class="flex-col flex-1 min-w-0 gap-0.5">
              <View class="flex-row items-center gap-1.5 min-w-0">
                <Text class={`${TYPE.workspace} font-medium text-foreground flex-1 min-w-0`} style={{ numberOfLines: 1 }}>
                  {localName()}
                </Text>
                <If when={localOnline() && hasLatency(localRow()?.latencyMs)}>
                  <Text
                    testID="host-rail-latency-local"
                    class={`${TYPE.micro} flex-none ${latencyToneTextClass(latencyTone(localRow()?.latencyMs))}`}
                    style={{ fontVariant: ["tabular-nums"] }}
                  >
                    {formatLatencyMs(localRow()?.latencyMs)}
                  </Text>
                </If>
              </View>
              <Text class={`${TYPE.secondary} text-muted-foreground`} style={{ numberOfLines: 1 }}>
                {localSub()}
              </Text>
            </View>
          </BaseButton>
        </View>
      </If>

      <If when={attachedRow() !== null}>
        <BaseButton
          disabled={props.blocked()}
          accessibilityLabel={t("navigator-host-attached")}
          onPress={() => props.onSelect({ kind: "attached" })}
          class={`flex-row w-full items-center gap-2.5 rounded-[10px] border-[0.5px] px-3 py-2.5 ${MOTION_CLASS.row} ${targetsEqual(props.selected(), { kind: "attached" }) ? "border-glass-edge bg-selected-row" : "border-transparent hover:bg-glass-fill"}`}
          style={{ boxShadow: targetsEqual(props.selected(), { kind: "attached" }) ? glassLiftedShadow() : undefined }}
        >
          <HostDot idx={1} online={attachedRow()?.connected === true} />
          <View class="flex-col flex-1 min-w-0 gap-0.5">
            <View class="flex-row items-center gap-1.5 min-w-0">
              <Text class={`${TYPE.workspace} font-medium text-foreground flex-1 min-w-0`} style={{ numberOfLines: 1 }}>
                {attachedRow()?.hostname || t("navigator-host-attached")}
              </Text>
              <If when={attachedRow()?.connected === true && hasLatency(attachedRow()?.latencyMs)}>
                <Text
                  testID="host-rail-latency-attached"
                  class={`${TYPE.micro} flex-none ${latencyToneTextClass(latencyTone(attachedRow()?.latencyMs))}`}
                  style={{ fontVariant: ["tabular-nums"] }}
                >
                  {formatLatencyMs(attachedRow()?.latencyMs)}
                </Text>
              </If>
            </View>
            <Text class={`${TYPE.secondary} text-muted-foreground`} style={{ numberOfLines: 1 }}>
              {t(hostMenuPhaseLabelKey(attachedRow()?.phase ?? "disconnected"))}
            </Text>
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
              <Icon name="refresh-cw" size={12} tintColor={token("foreground")} />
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
                <Icon name="plus" size={12} tintColor={token("foreground")} />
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
              const host = () => findHostForTarget(props.snapshot(), { kind: "remote", profileId: entry().id });
              const target = (): HostTarget => ({ kind: "remote", profileId: entry().id });
              const selected = () => targetsEqual(props.selected(), target());
              const idx = () => (remoteProfiles() ?? []).findIndex((p) => p.id === entry().id) + 1;
              const subText = () => {
                const row = host();
                if (row && row.phase !== "connected") return t(hostMenuPhaseLabelKey(row.phase));
                return row?.endpointAddress || entry().endpointHint || t("navigator-host-online");
              };
              const isWarn = () => phaseWarning(host()?.phase ?? "");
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
                    class={`flex-row flex-1 items-center gap-2.5 rounded-[10px] border-[0.5px] pl-3 py-2.5 ${isCompactLayout() ? "min-h-[52px] pr-12" : "pr-8"} ${MOTION_CLASS.row} ${selected() ? "border-glass-edge bg-selected-row" : hovered() ? "border-transparent bg-glass-fill" : "border-transparent"}`}
                    style={{ boxShadow: selected() ? glassLiftedShadow() : undefined }}
                  >
                    <HostDot idx={idx()} online={host()?.connected === true} />
                    <View class="flex-col flex-1 min-w-0 gap-0.5">
                      <View class="flex-row items-center gap-1.5 min-w-0">
                        <Text class={`${TYPE.workspace} font-medium text-foreground flex-1 min-w-0`} style={{ numberOfLines: 1 }}>
                          {host()?.hostname || entry().label}
                        </Text>
                        <If when={host()?.connected === true && hasLatency(host()?.latencyMs)}>
                          <Text
                            testID={`host-rail-latency-${entry().id}`}
                            class={`${TYPE.micro} flex-none ${latencyToneTextClass(latencyTone(host()?.latencyMs))}`}
                            style={{ fontVariant: ["tabular-nums"] }}
                          >
                            {formatLatencyMs(host()?.latencyMs)}
                          </Text>
                        </If>
                      </View>
                      <View class="flex-row items-center gap-1 min-w-0">
                        <If when={isRelayHost(host(), entry())}>
                          <View testID={`host-rail-relay-icon-${entry().id}`} class="flex-none">
                            <Icon
                              name="cloud"
                              size={11}
                              tintColor={token(isWarn() ? "status-warning" : "muted-foreground")}
                            />
                          </View>
                        </If>
                        <Text
                          class={`${TYPE.secondary} flex-1 min-w-0 ${isWarn() ? "text-status-warning" : "text-muted-foreground"}`}
                          style={{ numberOfLines: 1 }}
                        >
                          {subText()}
                        </Text>
                      </View>
                    </View>
                  </BaseButton>
                  <View
                    class={`absolute right-1.5 top-0 bottom-0 items-center justify-center ${MOTION_CLASS.hoverActions}`}
                    style={{ opacity: isCompactLayout() || hovered() || selected() ? 1 : 0 }}
                  >
                    <RemoteRowMenu
                      profile={entry()}
                      host={host()}
                      blocked={props.blocked()}
                      onPair={props.onPair}
                      onConnect={props.onConnect}
                      onDisconnect={props.onDisconnect}
                      onEdit={props.onEdit}
                      onRemove={props.onRemove}
                    />
                  </View>
                </View>
              );
            }}
          </Each>
        </If>
      </If>
    </View>
  );
}
