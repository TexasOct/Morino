import { Badge, Icon, MOTION_CLASS, Spinner, TYPE } from "@morino/kit";
import { Text, token, View } from "nsh";
import { Button as BaseButton, Menu, MenuItem, MenuSeparator } from "nsh/base";
import type { HostSummary, WorkspaceBridgeSnapshot } from "morino-client/native";
import { t } from "@/state";
import {
  findHostForTarget,
  hostMenuPhaseLabelKey,
  hostPhaseTone,
  type HostTarget,
  type PairReturn,
  type ProfileEntry,
} from "@/hosts/model";

function NavRow(props: {
  icon: "link" | "folder";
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
      class="flex-row w-full min-h-[38px] items-center gap-2 rounded-[8px] px-2.5 py-1.5 hover:bg-foreground/5 active:bg-foreground/8"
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
      class={`h-[30px] flex-row items-center gap-1.5 rounded-full px-3 ${MOTION_CLASS.button} ${
        isPrimary()
          ? "bg-primary text-primary-foreground hover:opacity-90"
          : "border border-border/50 bg-secondary text-foreground hover:bg-hover"
      } ${props.disabled ? "opacity-45" : ""}`}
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
  blocked: () => boolean;
  onPair: (target: HostTarget, returnTo: PairReturn) => void;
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
  const subtitle = () => {
    if (props.target().kind !== "remote") return t("navigator-host-private-connection");
    return host()?.endpointAddress || profile()?.endpointText || t("navigator-host-remote");
  };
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
        <View class="flex-col gap-1">
          <View class="flex-row items-center gap-2 min-w-0">
            <Text class={`${TYPE.heading} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
              {name()}
            </Text>
            <Badge
              label={t(hostMenuPhaseLabelKey(host()?.phase ?? "disconnected"))}
              tone={hostPhaseTone(host()?.phase ?? "disconnected")}
              dot
            />
          </View>
          <Text class={`${TYPE.workspaceMetadata} text-muted-foreground`} style={{ numberOfLines: 1 }}>
            {subtitle()}
          </Text>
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
            <If when={connected() && !canPair()}>
              <ActionPill
                testID="host-disconnect-button"
                icon="close"
                label={t("navigator-host-disconnect", { host: name() })}
                disabled={props.blocked()}
                onPress={() => {
                  const tgt = props.target();
                  if (tgt.kind === "remote") props.onDisconnect(tgt.profileId);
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
                    class="h-[30px] w-[30px] items-center justify-center rounded-full border border-border/50 bg-secondary hover:bg-hover"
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

      {/* Grouped Navigation Card */}
      <View class="flex-col w-full rounded-[12px] bg-inset/60 border border-border/35 p-1 gap-0.5">
        <If when={host()?.canManagePairing === true}>
          <NavRow
            icon="link"
            testID="host-detail-devices"
            label={t("navigator-pair-devices-title")}
            meta={String(props.deviceCount())}
            disabled={props.blocked()}
            onPress={() => props.onOpenDevices(props.target())}
          />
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
    </View>
  );
}
