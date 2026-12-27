import { Badge, GLASS_CLASS, glassShadow, Icon, MOTION_CLASS, Spinner, TYPE } from "@morino/kit";
import { Text, token, View } from "nsh";
import { Button as BaseButton, Menu, MenuItem, MenuSeparator } from "nsh/base";
import type { HostSummary, WorkspaceBridgeSnapshot } from "morino-client/native";
import { isCompactLayout, t } from "@/state";
import {
  findHostForTarget,
  formatLatencyMs,
  hasLatency,
  hostMenuPhaseLabelKey,
  hostPhaseTone,
  isRelayHost,
  latencyTone,
  latencyToneTextClass,
  transportSummaryMeta,
  type HostTarget,
  type PairReturn,
  type ProfileEntry,
  type TransportSnapshot,
} from "@/hosts/model";

function NavRow(props: {
  icon: "globe" | "cloud" | "link" | "folder";
  testID: string;
  label: string;
  meta: string;
  disabled: boolean;
  onPress: () => void;
}) {
  return (
    <BaseButton
      testID={props.testID}
      disabled={props.disabled}
      accessibilityLabel={props.label}
      onPress={props.onPress}
      class={`flex-row w-full items-center gap-2.5 px-4 py-3 hover:bg-foreground/5 active:bg-foreground/8 ${isCompactLayout() ? "min-h-[48px]" : "min-h-[44px]"} ${MOTION_CLASS.row}`}
    >
      <Icon name={props.icon} size={14} tintColor={token("muted-foreground")} />
      <Text class={`flex-1 min-w-0 ${TYPE.workspace} font-medium text-foreground`} style={{ numberOfLines: 1 }}>
        {props.label}
      </Text>
      <Text class={`${TYPE.secondary} text-muted-foreground`}>{props.meta}</Text>
      <Icon name="chevron-right" size={12} tintColor={token("muted-foreground")} />
    </BaseButton>
  );
}

function ActionPill(props: {
  testID?: string;
  icon: "link" | "pencil" | "refresh-cw" | "close";
  label: string;
  tone?: "primary" | "neutral";
  spinning?: boolean;
  disabled: boolean;
  onPress: () => void;
}) {
  const isPrimary = () => props.tone === "primary";
  return (
    <BaseButton
      testID={props.testID}
      disabled={props.disabled}
      accessibilityLabel={props.label}
      onPress={props.onPress}
      class={`flex-row items-center gap-1.5 ${isCompactLayout() ? "h-11 px-4" : "h-8 px-3.5"} ${MOTION_CLASS.button} ${
        isPrimary()
          ? "rounded-full bg-primary text-primary-foreground hover:opacity-90"
          : `${GLASS_CLASS.pill} text-foreground`
      } ${props.disabled ? "opacity-45" : ""}`}
      style={{ boxShadow: isPrimary() ? undefined : glassShadow() }}
    >
      <If
        when={Boolean(props.spinning)}
        else={
          <Icon
            name={props.icon}
            size={12}
            tintColor={token(isPrimary() ? "primary-foreground" : "foreground")}
          />
        }
      >
        <Spinner
          name={props.icon}
          size={12}
          tintColor={token(isPrimary() ? "primary-foreground" : "foreground")}
        />
      </If>
      <Text class={`${TYPE.secondary} font-medium ${isPrimary() ? "text-primary-foreground" : "text-foreground"}`}>
        {props.label}
      </Text>
    </BaseButton>
  );
}

export function HostDetails(props: {
  snapshot: () => WorkspaceBridgeSnapshot;
  target: () => HostTarget;
  profiles: () => ProfileEntry[] | null;
  deviceCount: () => number;
  transport: () => TransportSnapshot | null;
  probingLatency: () => boolean;
  onProbeLatency: () => void;
  blocked: () => boolean;
  onPair: (target: HostTarget, returnTo: PairReturn) => void;
  onOpenTransport: (target: HostTarget) => void;
  onOpenDevices: (target: HostTarget) => void;
  onOpenProjects: (target: HostTarget) => void;
  onConnect: (hostKeyOrProfileId: string) => void;
  onDisconnect: (profileId: string) => void;
  onEditProfile: (profile: ProfileEntry) => void;
  onRemoveProfile: (profile: ProfileEntry) => void;
  onRenameHost: (target: HostTarget, currentName: string) => void;
}) {
  const host = (): HostSummary | null => findHostForTarget(props.snapshot(), props.target());
  const profile = (): ProfileEntry | null => {
    const tgt = props.target();
    if (tgt.kind !== "remote") return null;
    return (props.profiles() ?? []).find((p) => p.id === tgt.profileId) ?? null;
  };
  const name = () => {
    const prof = profile();
    const row = host();
    if (prof) return prof.label;
    if (row?.hostname) return row.hostname;
    if (props.target().kind === "local") return t("navigator-host-local");
    if (props.target().kind === "attached") return t("navigator-host-attached");
    return t("navigator-host-remote");
  };
  const remoteAddress = () => {
    if (props.target().kind !== "remote") return "";
    const address = host()?.endpointAddress || profile()?.endpointText || "";
    if (!address || address === "Relay") {
      const transport = props.transport();
      const relayUrl = transport?.mode === "relay" ? transport.relay.url?.trim().replace(/\/+$/, "") : "";
      if (relayUrl) return relayUrl;
    }
    return address;
  };
  const showAddressRow = () => props.target().kind === "remote" && remoteAddress().length > 0;
  const isRelay = () => isRelayHost(host(), profile(), props.transport());
  const connected = () => host()?.connected === true;
  const connecting = () => host()?.connecting === true;
  const canPair = () => connected() && host()?.canManagePairing === true;
  const canRename = () => {
    const row = host();
    if (!row) return false;
    const extra = row as HostSummary & { canEditHostName?: boolean };
    return extra.canEditHostName === true || (row.connected && row.canManageHost);
  };
  const activeProjectCount = () => {
    const row = host();
    if (!row) return 0;
    return (props.snapshot().projects ?? []).filter((p) => p.hostKey === row.key && !p.archived).length;
  };
  const archivedProjectCount = () => {
    const row = host();
    if (!row) return 0;
    return (props.snapshot().archivedProjects ?? []).filter((p) => p.hostKey === row.key).length;
  };
  const projectsMeta = () => {
    const active = activeProjectCount();
    const arch = archivedProjectCount();
    return arch > 0 ? `${active} · ${arch}` : String(active);
  };

  return (
    <View class="flex-col w-full gap-4">
      {/* Flat Hero */}
      <View class="flex-col gap-3">
        <View class="flex-row items-center gap-2 min-w-0">
          <Text
            class={`font-semibold text-foreground ${isCompactLayout() ? "text-[19px] leading-[25px]" : "text-[16px] leading-[22px]"}`}
            style={{ numberOfLines: 1 }}
          >
            {name()}
          </Text>
          <Badge
            label={t(hostMenuPhaseLabelKey(host()?.phase ?? "disconnected"))}
            tone={hostPhaseTone(host()?.phase ?? "disconnected")}
            dot
          />
          <If when={isRelay()}>
            <View
              testID="host-detail-relay-badge"
              class="flex-row items-center gap-1 rounded-full border border-border/55 bg-inset px-2 py-0.5 flex-none"
            >
              <Icon name="cloud" size={11} tintColor={token("muted-foreground")} />
              <Text class={`${TYPE.secondary} font-medium text-muted-foreground`}>
                {t("navigator-transport-mode-relay")}
              </Text>
            </View>
          </If>
        </View>

        {/* Action pills */}
        <View class="flex-row flex-wrap items-center gap-2">
          <If when={props.target().kind !== "remote"}>
            <If when={canPair()}>
              <ActionPill
                testID="host-pair-device-button"
                icon="link"
                tone="primary"
                label={t("navigator-pair-new-device")}
                disabled={props.blocked()}
                onPress={() => props.onPair(props.target(), "details")}
              />
            </If>
            <If when={!connected()}>
              <ActionPill
                icon="refresh-cw"
                label={t("navigator-host-retry", { host: name() })}
                spinning={connecting()}
                disabled={props.blocked() || connecting()}
                onPress={() => props.onConnect(host()?.key ?? ":primary")}
              />
            </If>
            <If when={canRename()}>
              <ActionPill
                testID="host-rename-button"
                icon="pencil"
                label={t("navigator-host-name")}
                disabled={props.blocked()}
                onPress={() => props.onRenameHost(props.target(), name())}
              />
            </If>
          </If>

          <If when={props.target().kind === "remote"}>
            <If when={canPair()}>
              <ActionPill
                testID="host-pair-device-button"
                icon="link"
                tone="primary"
                label={t("navigator-pair-new-device")}
                disabled={props.blocked()}
                onPress={() => props.onPair(props.target(), "details")}
              />
            </If>
            <If when={!connected()}>
              <ActionPill
                testID="host-connect-button"
                icon={connecting() ? "refresh-cw" : "link"}
                tone="primary"
                spinning={connecting()}
                label={
                  connecting()
                    ? t("navigator-host-connecting")
                    : t("navigator-host-connect", { host: name() })
                }
                disabled={props.blocked() || connecting()}
                onPress={() => {
                  const tgt = props.target();
                  if (tgt.kind === "remote") props.onConnect(tgt.profileId);
                }}
              />
            </If>
            <If when={profile() !== null}>
              <ActionPill
                testID="host-edit-button"
                icon="pencil"
                label={t("navigator-host-edit")}
                disabled={props.blocked()}
                onPress={() => {
                  const prof = profile();
                  if (prof) props.onEditProfile(prof);
                }}
              />
              <Menu
                trigger={
                  <View
                    testID="host-detail-more"
                    accessibilityLabel={name()}
                    class={`items-center justify-center ${isCompactLayout() ? "h-11 w-11" : "h-8 w-8"} ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
                    style={{ boxShadow: glassShadow() }}
                  >
                    <Icon name="ellipsis" size={14} tintColor={token("foreground")} />
                  </View>
                }
                popupClass="min-w-[168px] rounded-[12px] bg-popover p-[5.25px] shadow-md"
              >
                <If when={canRename()}>
                  <MenuItem
                    disabled={props.blocked()}
                    onSelect={() => props.onRenameHost(props.target(), name())}
                    class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-2 hover:bg-foreground/6 focus:bg-foreground/6"
                  >
                    <Icon name="pencil" size={13} tintColor={token("muted-foreground")} />
                    <Text class={`${TYPE.menu} text-popover-foreground`}>
                      {t("navigator-host-rename-advertised")}
                    </Text>
                  </MenuItem>
                  <MenuSeparator class="my-[5px] mx-[6px] h-px bg-border/55" />
                </If>
                <MenuItem
                  disabled={props.blocked()}
                  onSelect={() => {
                    const prof = profile();
                    if (prof) props.onRemoveProfile(prof);
                  }}
                  class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-2 hover:bg-foreground/6 focus:bg-foreground/6"
                >
                  <Icon name="trash" size={13} tintColor={token("destructive")} />
                  <Text class={`${TYPE.menu} text-destructive`}>{t("navigator-host-delete")}</Text>
                </MenuItem>
              </Menu>
            </If>
          </If>
        </View>
      </View>

      {/* Error notice */}
      <If when={!connected() && Boolean(host()?.error)}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-status-warning/40 bg-status-warning/10 px-3 py-2.5">
          <Icon name="alert-circle" size={14} tintColor={token("status-warning")} />
          <Text class={`${TYPE.workspaceMetadata} text-foreground flex-1`}>
            {host()?.error ?? ""}
          </Text>
        </View>
      </If>

      {/* Grouped Settings-Style Card */}
      <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
        <If when={showAddressRow()}>
          <View class="flex-row min-h-[44px] items-center gap-2.5 px-4 py-3">
            <Icon name={isRelay() ? "cloud" : "server"} size={14} tintColor={token("muted-foreground")} />
            <Text class={`${TYPE.workspace} font-medium text-foreground flex-none`}>
              {t("navigator-host-address")}
            </Text>
            <Text class={`${TYPE.secondary} text-muted-foreground text-right flex-1 min-w-0`} style={{ numberOfLines: 1 }}>
              {remoteAddress()}
            </Text>
          </View>
          <View class="h-px w-full bg-border/35" />
        </If>
        <View
          testID="host-detail-latency"
          class="flex-row min-h-[44px] items-center gap-2.5 px-4 py-3"
        >
          <Icon name="circle-gauge" size={14} tintColor={token("muted-foreground")} />
          <Text class={`flex-1 min-w-0 ${TYPE.workspace} font-medium text-foreground`} style={{ numberOfLines: 1 }}>
            {t("navigator-host-latency")}
          </Text>
          <If
            when={connected()}
            else={
              <Text
                testID="host-detail-latency-value"
                class={`${TYPE.secondary} text-muted-foreground`}
              >
                {"—"}
              </Text>
            }
          >
            <Text
              testID="host-detail-latency-value"
              class={`${TYPE.secondary} ${hasLatency(host()?.latencyMs) ? `font-medium ${latencyToneTextClass(latencyTone(host()?.latencyMs))}` : "text-muted-foreground"}`}
              style={{ fontVariant: ["tabular-nums"] }}
            >
              {hasLatency(host()?.latencyMs)
                ? formatLatencyMs(host()?.latencyMs)
                : t("navigator-host-latency-measuring")}
            </Text>
            <BaseButton
              testID="host-detail-latency-refresh"
              disabled={props.blocked()}
              accessibilityLabel={t("navigator-host-latency-refresh")}
              onPress={props.onProbeLatency}
              class={`items-center justify-center rounded-full hover:bg-foreground/10 ${isCompactLayout() ? "h-10 w-10" : "h-6 w-6"} ${MOTION_CLASS.iconButton}`}
            >
              <If
                when={props.probingLatency()}
                else={<Icon name="refresh-cw" size={12} tintColor={token("muted-foreground")} />}
              >
                <Spinner name="refresh-cw" size={12} tintColor={token("muted-foreground")} />
              </If>
            </BaseButton>
          </If>
        </View>
        <View class="h-px w-full bg-border/35" />
        <If when={host()?.canManagePairing === true}>
          <NavRow
            icon={isRelay() ? "cloud" : "globe"}
            testID="host-detail-transport"
            label={t("navigator-transport-title")}
            meta={transportSummaryMeta(props.transport(), t)}
            disabled={props.blocked() || !connected()}
            onPress={() => props.onOpenTransport(props.target())}
          />
          <View class="h-px w-full bg-border/35" />
          <NavRow
            icon="link"
            testID="host-detail-devices"
            label={t("navigator-pair-devices-title")}
            meta={String(props.deviceCount())}
            disabled={props.blocked()}
            onPress={() => props.onOpenDevices(props.target())}
          />
          <View class="h-px w-full bg-border/35" />
        </If>
        <NavRow
          icon="folder"
          testID="host-detail-projects"
          label={t("navigator-projects")}
          meta={projectsMeta()}
          disabled={props.blocked()}
          onPress={() => props.onOpenProjects(props.target())}
        />
      </View>

      {/* Remote Destructive Action */}
      <If when={props.target().kind === "remote" && profile() !== null}>
        <BaseButton
          disabled={props.blocked()}
          accessibilityLabel={t("navigator-host-delete")}
          onPress={() => {
            const prof = profile();
            if (prof) props.onRemoveProfile(prof);
          }}
          class={`w-full flex-row items-center justify-center gap-1.5 rounded-full border border-destructive/35 bg-destructive/10 hover:bg-destructive/15 ${isCompactLayout() ? "h-11" : "h-9"} ${MOTION_CLASS.button} ${props.blocked() ? "opacity-45" : ""}`}
        >
          <Icon name="trash" size={13} tintColor={token("destructive")} />
          <Text class={`${TYPE.secondary} font-medium text-destructive`}>
            {t("navigator-host-delete")}
          </Text>
        </BaseButton>
      </If>
    </View>
  );
}
