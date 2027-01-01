import { Badge, GLASS_CLASS, glassShadow, Icon, MOTION_CLASS, SegmentedControl, Spinner, TYPE } from "@morino/kit";
import { platform, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import type { HostSummary, WorkspaceBridgeSnapshot } from "morino-client/native";
import { isCompactLayout, t } from "@/state";
import {
  findHostForTarget,
  formatLatencyMs,
  hasLatency,
  hostStatusPill,
  isLocalDesktopAppDaemon,
  latencyTone,
  latencyToneTextClass,
  latencyToneToken,
  normalizeVersionLabel,
  shortenUpdateVersion,
  type HostTarget,
  type HostUpdateSnapshot,
  type PairReturn,
  type ProfileEntry,
} from "@/hosts/model";

function NavRow(props: {
  icon: "settings-2" | "link" | "folder" | "layers";
  testID: string;
  label: string;
  showAuthBadge?: boolean;
  disabled: boolean;
  onPress: () => void;
}) {
  return (
    <BaseButton
      testID={props.testID}
      disabled={props.disabled}
      accessibilityLabel={props.label}
      onPress={props.onPress}
      class={`flex-row w-full items-center gap-2.5 px-4 py-2.5 hover:bg-foreground/5 active:bg-foreground/8 ${isCompactLayout() ? "min-h-[48px]" : "min-h-[44px]"} ${MOTION_CLASS.row}`}
    >
      <Icon name={props.icon} size={14} tintColor={token("icon")} />
      <Text class={`flex-1 min-w-0 ${TYPE.workspace} font-medium text-foreground`} style={{ numberOfLines: 1 }}>
        {props.label}
      </Text>
      <If when={Boolean(props.showAuthBadge)}>
        <View class="flex-row flex-none items-center gap-1 rounded-full border border-status-warning/30 bg-status-warning/14 px-2 py-[2px]">
          <Icon name="key" size={9.5} tintColor={token("status-warning")} />
          <Text class={`${TYPE.caption} font-medium text-status-warning`}>Auth</Text>
        </View>
      </If>
      <Icon name="chevron-right" size={13} tintColor={token("icon")} />
    </BaseButton>
  );
}

function ActionPill(props: {
  testID?: string;
  icon: "link" | "pencil" | "refresh-cw" | "trash";
  label: string;
  tone?: "primary" | "neutral" | "danger";
  spinning?: boolean;
  disabled: boolean;
  onPress: () => void;
}) {
  const isPrimary = () => props.tone === "primary";
  const isDanger = () => props.tone === "danger";
  const iconColor = () => {
    if (isPrimary()) return "primary-foreground";
    if (isDanger()) return "destructive";
    return "icon-active";
  };
  return (
    <BaseButton
      testID={props.testID}
      disabled={props.disabled}
      accessibilityLabel={props.label}
      onPress={props.onPress}
      class={`flex-row items-center gap-1.5 ${isCompactLayout() ? "h-10 px-4" : "h-8 px-3.5"} ${MOTION_CLASS.button} ${
        isPrimary()
          ? "rounded-full bg-primary hover:opacity-90"
          : isDanger()
            ? "rounded-full border border-destructive/35 bg-destructive/10 hover:bg-destructive/16"
            : GLASS_CLASS.pill
      } ${props.disabled ? "opacity-45" : ""}`}
      style={{ boxShadow: isPrimary() || isDanger() ? undefined : glassShadow() }}
    >
      <If
        when={Boolean(props.spinning)}
        else={<Icon name={props.icon} size={12} tintColor={token(iconColor())} />}
      >
        <Spinner name={props.icon} size={12} tintColor={token(iconColor())} />
      </If>
      <Text
        class={`${TYPE.secondary} font-medium ${
          isPrimary()
            ? "text-primary-foreground"
            : isDanger()
              ? "text-destructive"
              : "text-foreground"
        }`}
      >
        {props.label}
      </Text>
    </BaseButton>
  );
}

function VersionControl(props: {
  host: () => HostSummary | null;
  update: () => HostUpdateSnapshot | null;
  connected: () => boolean;
  blocked: () => boolean;
  onCheckUpdate: () => void;
  onOpenUpgrade: (targetVersion: string) => void;
}) {
  const state = () => props.update()?.state ?? { state: "idle" as const };
  const canUpgrade = () => props.update()?.canUpgrade ?? props.host()?.canUpgrade === true;
  const pillVersion = () => {
    const s = state();
    return s.state === "available"
      ? shortenUpdateVersion(s.latestVersion, isCompactLayout())
      : "";
  };
  const downloadPct = () => {
    const s = state();
    if (s.state !== "downloading") return 0;
    if (!s.totalBytes || s.totalBytes <= 0) return 0;
    return Math.min(100, Math.max(0, Math.round((s.downloadedBytes / s.totalBytes) * 100)));
  };

  return (
    <View class="flex-row flex-none items-center gap-2">
      <If when={props.connected()}>
        <If when={state().state === "checking"}>
          <View class="flex-row items-center gap-1.5">
            <Spinner name="refresh-cw" size={12} tintColor={token("primary")} />
            <Text class={`${TYPE.secondary} text-muted-foreground`}>
              {t("navigator-host-update-checking")}
            </Text>
          </View>
        </If>

        <If when={state().state === "downloading"}>
          <View class="flex-row items-center gap-1.5">
            <Spinner name="refresh-cw" size={12} tintColor={token("primary")} />
            <Text class={`${TYPE.secondary} text-muted-foreground`}>
              {t("navigator-host-update-downloading", { percent: `${downloadPct()}%` })}
            </Text>
            <View class="w-[44px] h-[4px] rounded-full bg-inset overflow-hidden">
              <View
                class="h-full rounded-full bg-primary"
                style={{ width: `${downloadPct()}%` }}
              />
            </View>
          </View>
        </If>

        <If when={state().state === "installing"}>
          <View class="flex-row items-center gap-1.5">
            <Spinner name="refresh-cw" size={12} tintColor={token("primary")} />
            <Text class={`${TYPE.secondary} text-muted-foreground`}>
              {t("navigator-host-update-installing")}
            </Text>
          </View>
        </If>

        <If when={state().state === "restarting"}>
          <View class="flex-row items-center gap-1.5">
            <Spinner name="refresh-cw" size={12} tintColor={token("primary")} />
            <Text class={`${TYPE.secondary} text-muted-foreground`}>
              {t("navigator-host-update-restarting")}
            </Text>
          </View>
        </If>

        <If when={state().state === "available"}>
          <If
            when={canUpgrade()}
            else={
              <BaseButton
                testID="host-version-upgrade-trigger"
                disabled={props.blocked()}
                onPress={() => {
                  const s = state();
                  if (s.state === "available") props.onOpenUpgrade(s.latestVersion);
                }}
                class="flex-row items-center gap-1 rounded-full border border-border/60 bg-inset px-2 py-[2px] hover:bg-hover"
              >
                <Icon name="arrow-up" size={10} tintColor={token("muted-foreground")} />
                <Text class={`${TYPE.caption} font-mono text-muted-foreground`}>
                  {`v${pillVersion()}`}
                </Text>
              </BaseButton>
            }
          >
            <BaseButton
              testID="host-version-upgrade-trigger"
              disabled={props.blocked()}
              onPress={() => {
                const s = state();
                if (s.state === "available") props.onOpenUpgrade(s.latestVersion);
              }}
              class={`flex-row items-center gap-1 h-6 px-2.5 rounded-full bg-primary hover:opacity-90 ${MOTION_CLASS.button}`}
            >
              <Icon name="arrow-up" size={11} tintColor={token("primary-foreground")} />
              <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
                {t("navigator-host-update-available", { version: pillVersion() })}
              </Text>
            </BaseButton>
          </If>
        </If>

        <If when={state().state === "up_to_date"}>
          <Text
            class={`${TYPE.secondary} text-muted-foreground`}
            style={{ numberOfLines: 1 }}
          >
            {t("navigator-host-update-up-to-date")}
          </Text>
        </If>

        <If
          when={
            state().state === "idle" ||
            state().state === "up_to_date" ||
            state().state === "failed"
          }
        >
          <BaseButton
            testID="host-version-check-button"
            disabled={props.blocked()}
            accessibilityLabel={t("navigator-host-update-check")}
            onPress={props.onCheckUpdate}
            class={`items-center justify-center rounded-full hover:bg-foreground/10 ${isCompactLayout() ? "h-9 w-9" : "h-6 w-6"} ${MOTION_CLASS.iconButton}`}
          >
            <Icon
              name="refresh-cw"
              size={12}
              tintColor={token(state().state === "failed" ? "status-warning" : "icon")}
            />
          </BaseButton>
        </If>
      </If>
    </View>
  );
}

export function HostDetails(props: {
  snapshot: () => WorkspaceBridgeSnapshot;
  target: () => HostTarget;
  profiles: () => ProfileEntry[] | null;
  update: () => HostUpdateSnapshot | null;
  probingLatency: () => boolean;
  onProbeLatency: () => void;
  blocked: () => boolean;
  onPair: (target: HostTarget, returnTo: PairReturn) => void;
  onOpenTransports: (target: HostTarget) => void;
  onOpenDevices: (target: HostTarget) => void;
  onOpenProjects: (target: HostTarget) => void;
  onOpenAgents: (target: HostTarget) => void;
  onCheckUpdate: (target: HostTarget) => void;
  onSetUpdateChannel: (target: HostTarget, channel: string) => void;
  onOpenUpgrade: (target: HostTarget, targetVersion: string) => void;
  onConnect: (hostKeyOrProfileId: string) => void;
  onEditHost: (target: HostTarget, profile: ProfileEntry | null) => void;
  onRemoveProfile: (profile: ProfileEntry) => void;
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
  const connected = () => host()?.connected === true;
  const connecting = () => host()?.connecting === true;
  const canPair = () => connected() && host()?.canManagePairing === true;
  const status = () => hostStatusPill(host());
  const latTone = () => latencyTone(host()?.latencyMs);
  const upstreamBlocked = () => Boolean(host()?.upstreamAuthEndpointId);
  const versionText = () =>
    normalizeVersionLabel(props.update()?.currentVersion || host()?.appVersion || "");
  const updateBusy = () => {
    const state = props.update()?.state.state;
    return (
      state === "checking" ||
      state === "downloading" ||
      state === "installing" ||
      state === "restarting"
    );
  };
  const updateChannel = () =>
    (props.update()?.channel || host()?.updateChannel || "stable").toLowerCase() === "nightly"
      ? "nightly"
      : "stable";
  const channelDisabled = () => !connected() || props.blocked() || updateBusy();
  const showUpdateSection = () =>
    !isLocalDesktopAppDaemon(props.target(), host(), props.update(), platform.desktop);

  return (
    <View class="flex-col w-full gap-4">
      {/* Flat Hero */}
      <View class="flex-col gap-3">
        <View class="flex-row flex-wrap items-center gap-2 min-w-0">
          <Text
            class={`font-semibold text-foreground ${isCompactLayout() ? "text-[19px] leading-[25px]" : "text-[16px] leading-[22px]"}`}
            style={{ numberOfLines: 1 }}
          >
            {name()}
          </Text>
          <If
            when={status().kind === "auth"}
            else={<Badge label={status().label} tone={status().tone} dot={status().dot} />}
          >
            <View class="flex-row flex-none items-center gap-1 rounded-full border border-status-warning/30 bg-status-warning/14 px-2 py-[2px]">
              <Icon name="key" size={10} tintColor={token("status-warning")} />
              <Text class={`${TYPE.caption} font-medium text-status-warning`}>{status().label}</Text>
            </View>
          </If>
          <If when={connected()}>
            <BaseButton
              testID="host-detail-latency"
              disabled={props.blocked()}
              accessibilityLabel={t("navigator-host-probe-latency")}
              onPress={props.onProbeLatency}
              class={`flex-row flex-none items-center gap-[5px] h-[22px] px-2 rounded-full border border-border/55 bg-inset hover:bg-hover ${MOTION_CLASS.button}`}
            >
              <If when={hasLatency(host()?.latencyMs)}>
                <Icon name="signal" size={11} tintColor={token(latencyToneToken(latTone()))} />
              </If>
              <Text
                testID="host-detail-latency-value"
                class={`${TYPE.micro} font-mono font-medium ${hasLatency(host()?.latencyMs) ? latencyToneTextClass(latTone()) : "text-muted-foreground"}`}
                style={{
                  fontVariant: ["tabular-nums"],
                  fontFamily: "var(--font-terminal, var(--font-mono, monospace))",
                }}
              >
                {hasLatency(host()?.latencyMs)
                  ? formatLatencyMs(host()?.latencyMs)
                  : "—"}
              </Text>
              <If
                when={props.probingLatency()}
                else={<Icon name="refresh-cw" size={11} tintColor={token("icon")} />}
              >
                <Spinner name="refresh-cw" size={11} tintColor={token("icon")} />
              </If>
            </BaseButton>
          </If>
        </View>

        {/* Action pills */}
        <View class="flex-row flex-wrap items-center gap-2">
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
              icon="refresh-cw"
              tone="primary"
              spinning={connecting()}
              label={
                connecting()
                  ? t("navigator-host-connecting")
                  : t("shell-reconnect")
              }
              disabled={props.blocked() || connecting()}
              onPress={() => {
                const tgt = props.target();
                if (tgt.kind === "remote") {
                  props.onConnect(tgt.profileId);
                } else {
                  props.onConnect(host()?.key ?? ":primary");
                }
              }}
            />
          </If>
          <ActionPill
            testID="host-edit-button"
            icon="pencil"
            label={t("navigator-host-edit")}
            disabled={props.blocked()}
            onPress={() => props.onEditHost(props.target(), profile())}
          />
          <If when={props.target().kind === "remote" && profile() !== null}>
            <ActionPill
              testID="host-remove-button"
              icon="trash"
              tone="danger"
              label={t("navigator-host-delete")}
              disabled={props.blocked()}
              onPress={() => {
                const prof = profile();
                if (prof) props.onRemoveProfile(prof);
              }}
            />
          </If>
        </View>
      </View>

      {/* Error notice when disconnected */}
      <If when={!connected() && Boolean(host()?.error)}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-status-warning/40 bg-status-warning/10 px-3 py-2.5">
          <Icon name="alert-circle" size={14} tintColor={token("status-warning")} />
          <Text class={`${TYPE.workspaceMetadata} text-foreground flex-1`}>
            {host()?.error ?? ""}
          </Text>
        </View>
      </If>

      {/* Grouped Settings-Style Card (count-free navigation rows + peer version row) */}
      <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
        <If when={host()?.canManagePairing === true}>
          <NavRow
            icon="settings-2"
            testID="host-detail-transport"
            label={t("navigator-transport-channels-title")}
            showAuthBadge={upstreamBlocked()}
            disabled={props.blocked() || !connected()}
            onPress={() => props.onOpenTransports(props.target())}
          />
          <View class="h-px w-full bg-border/35" />
          <NavRow
            icon="link"
            testID="host-detail-devices"
            label={t("navigator-pair-devices-title")}
            disabled={props.blocked()}
            onPress={() => props.onOpenDevices(props.target())}
          />
          <View class="h-px w-full bg-border/35" />
        </If>
        <NavRow
          icon="folder"
          testID="host-detail-projects"
          label={t("navigator-projects")}
          disabled={props.blocked()}
          onPress={() => props.onOpenProjects(props.target())}
        />
        <View class="h-px w-full bg-border/35" />
        <NavRow
          icon="layers"
          testID="host-detail-agents"
          label={t("navigator-agents-title")}
          disabled={props.blocked() || !connected()}
          onPress={() => props.onOpenAgents(props.target())}
        />
        <If when={showUpdateSection()}>
          <View class="h-px w-full bg-border/35" />
          <View
            testID="host-detail-version"
            class={`flex-row w-full items-center gap-2.5 px-4 py-2.5 ${isCompactLayout() ? "min-h-[48px]" : "min-h-[44px]"}`}
          >
            <Icon name="tag" size={14} tintColor={token("icon")} />
            <View class="flex-col flex-1 min-w-0 gap-0.5">
              <Text
                class={`${TYPE.workspace} font-medium text-foreground whitespace-nowrap`}
                style={{ numberOfLines: 1 }}
              >
                {t("navigator-host-version")}
              </Text>
              <Text
                testID="host-detail-version-value"
                accessibilityLabel={versionText()}
                class={`${TYPE.caption} font-mono text-muted-foreground`}
                style={{
                  fontVariant: ["tabular-nums"],
                  fontFamily: "var(--font-terminal, var(--font-mono, monospace))",
                  numberOfLines: 1,
                }}
              >
                {versionText()}
              </Text>
            </View>
            <VersionControl
              host={host}
              update={props.update}
              connected={connected}
              blocked={props.blocked}
              onCheckUpdate={() => props.onCheckUpdate(props.target())}
              onOpenUpgrade={(ver) => props.onOpenUpgrade(props.target(), ver)}
            />
          </View>
          <View class="h-px w-full bg-border/35" />
          <View
            testID="host-detail-update-channel"
            class={`flex-row w-full items-center gap-2.5 px-4 py-2.5 ${isCompactLayout() ? "min-h-[48px]" : "min-h-[44px]"}`}
          >
            <Icon name="replace" size={14} tintColor={token("icon")} />
            <Text
              class={`flex-1 min-w-0 ${TYPE.workspace} font-medium text-foreground whitespace-nowrap`}
              style={{ numberOfLines: 1 }}
            >
              {t("navigator-host-update-channel")}
            </Text>
            <SegmentedControl
              class={isCompactLayout() ? "w-[204px]" : "w-[196px]"}
              items={[
                {
                  value: "stable",
                  label: t("navigator-host-update-channel-stable"),
                  icon: "circle-check",
                  testID: "host-update-channel-stable",
                },
                {
                  value: "nightly",
                  label: t("navigator-host-update-channel-nightly"),
                  icon: "moon",
                  testID: "host-update-channel-nightly",
                },
              ]}
              value={updateChannel}
              onChange={(next) => {
                if (!channelDisabled()) props.onSetUpdateChannel(props.target(), next);
              }}
              disabled={channelDisabled}
            />
          </View>
        </If>
      </View>

      {/* Update check / apply error banner when connected */}
      <If when={showUpdateSection() && connected() && props.update()?.state.state === "failed"}>
        <View
          testID="host-update-error"
          class="flex-row items-center gap-2 rounded-[10px] border border-status-warning/40 bg-status-warning/10 px-3 py-2.5"
        >
          <Icon name="alert-circle" size={14} tintColor={token("status-warning")} />
          <Text class={`${TYPE.workspaceMetadata} text-foreground flex-1`}>
            {(props.update()?.state.state === "failed"
              ? (props.update()!.state as { state: "failed"; message: string }).message
              : "") || t("navigator-host-update-failed")}
          </Text>
        </View>
      </If>
    </View>
  );
}
