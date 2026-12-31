import { Badge, Button, GLASS_CLASS, glassLiftedShadow, glassShadow, Icon, MOTION_CLASS, Switch, TYPE } from "@morino/kit";
import { effect, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import type { HostSummary, ProjectSummary, WorkspaceBridgeSnapshot } from "morino-client/native";
import { isCompactLayout, t } from "@/state";
import { animateDisclosure } from "@/surface/motion";
import {
  findHostForTarget,
  type HostTarget,
  type HostTransportEntryStatus,
  type HostTransportsSnapshot,
  type PairedDevice,
  type PairReturn,
} from "@/hosts/model";

const MONO_STYLE = { fontFamily: "var(--font-terminal, var(--font-mono, monospace))" };

export function ProjectsSubpage(props: {
  snapshot: () => WorkspaceBridgeSnapshot;
  target: () => HostTarget;
  showArchived: () => boolean;
  setShowArchived: (next: boolean) => void;
  blocked: () => boolean;
  onAddProject: () => void;
  onRenameProject: (target: HostTarget, project: ProjectSummary) => void;
  onArchiveProject: (target: HostTarget, project: ProjectSummary, archived: boolean) => void;
}) {
  const host = () => findHostForTarget(props.snapshot(), props.target());
  const activeProjects = () => {
    const row = host();
    if (!row) return [];
    return (props.snapshot().projects ?? [])
      .filter((p) => p.hostKey === row.key && !p.archived)
      .sort((a, b) => a.title.localeCompare(b.title) || a.id.localeCompare(b.id));
  };
  const archivedProjects = () => {
    const row = host();
    if (!row) return [];
    return (props.snapshot().archivedProjects ?? [])
      .filter((p) => p.hostKey === row.key)
      .sort((a, b) => a.title.localeCompare(b.title) || a.id.localeCompare(b.id));
  };
  const visible = () => (props.showArchived() ? archivedProjects() : activeProjects());
  const canEdit = () => host()?.connected === true && host()?.canManageHost === true;

  return (
    <View class="flex-col w-full gap-3">
      <View class="flex-row items-center justify-between gap-2">
        <Text class={`${TYPE.workspace} font-semibold text-foreground`}>{t("navigator-projects")}</Text>
        <If when={host()?.connected === true && !props.showArchived()}>
          <BaseButton
            testID="host-add-project-button"
            disabled={props.blocked()}
            accessibilityLabel={t("navigator-add-project-folder")}
            onPress={props.onAddProject}
            class={`flex-row items-center gap-1.5 rounded-full bg-primary hover:opacity-90 ${isCompactLayout() ? "h-10 px-4" : "h-[30px] px-3.5"} ${MOTION_CLASS.button}`}
          >
            <Icon name="plus" size={12} tintColor={token("primary-foreground")} />
            <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
              {t("navigator-add-project-folder")}
            </Text>
          </BaseButton>
        </If>
      </View>

      <View
        testID="host-projects-tabs"
        class={`flex-row w-full p-[3px] gap-[2px] ${GLASS_CLASS.track}`}
        style={{ boxShadow: glassShadow() }}
      >
        <BaseButton
          testID="host-projects-tab-active"
          disabled={props.blocked()}
          onPress={() => { animateDisclosure(); props.setShowArchived(false); }}
          class={`flex-1 flex-row items-center justify-center gap-1.5 rounded-full ${isCompactLayout() ? "h-9" : "h-7"} ${MOTION_CLASS.button} ${!props.showArchived() ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"}`}
          style={{ boxShadow: !props.showArchived() ? glassLiftedShadow() : undefined }}
        >
          <Icon name="folder" size={12} tintColor={token(!props.showArchived() ? "icon-active" : "icon")} />
          <Text class={`${TYPE.secondary} ${!props.showArchived() ? "font-medium text-foreground" : "text-muted-foreground"}`}>
            {`${t("navigator-projects")} ${activeProjects().length}`}
          </Text>
        </BaseButton>
        <BaseButton
          testID="host-projects-tab-archived"
          disabled={props.blocked()}
          onPress={() => { animateDisclosure(); props.setShowArchived(true); }}
          class={`flex-1 flex-row items-center justify-center gap-1.5 rounded-full ${isCompactLayout() ? "h-9" : "h-7"} ${MOTION_CLASS.button} ${props.showArchived() ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"}`}
          style={{ boxShadow: props.showArchived() ? glassLiftedShadow() : undefined }}
        >
          <Icon name="archive" size={12} tintColor={token(props.showArchived() ? "icon-active" : "icon")} />
          <Text class={`${TYPE.secondary} ${props.showArchived() ? "font-medium text-foreground" : "text-muted-foreground"}`}>
            {`${t("navigator-host-archived-projects")} ${archivedProjects().length}`}
          </Text>
        </BaseButton>
      </View>

      <If
        when={visible().length > 0}
        else={
          <View class="rounded-[13px] bg-card border border-border/50 px-4 py-6 items-center">
            <Text class={`${TYPE.secondary} text-muted-foreground`}>
              {!host()?.connected
                ? t("navigator-host-projects-unavailable")
                : props.showArchived()
                  ? t("navigator-host-archived-empty")
                  : t("navigator-no-projects")}
            </Text>
          </View>
        }
      >
        <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
          <Each of={visible()} key={(project) => project.id}>
            {(project, index) => (
              <View class="flex-col w-full">
                <If when={index() > 0}>
                  <View class="h-px w-full bg-border/35" />
                </If>
                <View
                  testID={`host-project-row-${project().id}`}
                  class="flex-row w-full min-h-[44px] items-center justify-between gap-2.5 px-4 py-2.5"
                >
                  <View class="flex-row flex-1 min-w-0 items-center gap-2.5">
                    <Icon
                      name={project().archived ? "archive" : "folder"}
                      size={14}
                      tintColor={token("icon")}
                    />
                    <Text class={`flex-1 min-w-0 ${TYPE.workspace} font-medium text-foreground`} style={{ numberOfLines: 1 }}>
                      {project().title}
                    </Text>
                  </View>
                  <If when={canEdit()}>
                    <View class="flex-row items-center gap-1 flex-none ml-auto">
                      <BaseButton
                        testID="host-project-rename"
                        disabled={props.blocked()}
                        accessibilityLabel={t("navigator-rename-project")}
                        onPress={() => props.onRenameProject(props.target(), project())}
                        class={`items-center justify-center rounded-full hover:bg-foreground/10 ${isCompactLayout() ? "h-10 w-10" : "h-7 w-7"} ${MOTION_CLASS.iconButton}`}
                      >
                        <Icon name="pencil" size={isCompactLayout() ? 15 : 12} tintColor={token("icon")} />
                      </BaseButton>
                      <BaseButton
                        testID="host-project-archive"
                        disabled={props.blocked()}
                        accessibilityLabel={
                          project().archived
                            ? t("navigator-host-restore-project")
                            : t("navigator-host-archive-project")
                        }
                        onPress={() => props.onArchiveProject(props.target(), project(), !project().archived)}
                        class={`items-center justify-center rounded-full hover:bg-foreground/10 ${isCompactLayout() ? "h-10 w-10" : "h-7 w-7"} ${MOTION_CLASS.iconButton}`}
                      >
                        <Icon
                          name={project().archived ? "undo-2" : "archive"}
                          size={isCompactLayout() ? 15 : 12}
                          tintColor={token("icon")}
                        />
                      </BaseButton>
                    </View>
                  </If>
                </View>
              </View>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

export function DevicesSubpage(props: {
  snapshot: () => WorkspaceBridgeSnapshot;
  target: () => HostTarget;
  devices: () => PairedDevice[];
  blocked: () => boolean;
  onPair: (target: HostTarget, returnTo: PairReturn) => void;
  onRevoke: (deviceId: string) => void;
}) {
  const confirmSelfRevoke = signal<string | null>(null);
  const host = () => findHostForTarget(props.snapshot(), props.target());
  const currentDeviceId = () => host()?.currentDeviceId ?? null;
  const canPair = () => host()?.connected === true && host()?.canManagePairing === true;

  return (
    <View class="flex-col w-full gap-3">
      <View class="flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-2">
          <Text class={`${TYPE.workspace} font-semibold text-foreground`}>
            {t("navigator-pair-devices-title")}
          </Text>
          <If when={props.devices().length > 0}>
            <Badge label={String(props.devices().length)} tone="muted" />
          </If>
        </View>
        <If when={canPair()}>
          <BaseButton
            testID="host-devices-pair-button"
            disabled={props.blocked()}
            accessibilityLabel={t("navigator-pair-new-device")}
            onPress={() => props.onPair(props.target(), "devices")}
            class={`flex-row items-center gap-1.5 rounded-full bg-primary hover:opacity-90 ${isCompactLayout() ? "h-10 px-4" : "h-[30px] px-3.5"} ${MOTION_CLASS.button}`}
          >
            <Icon name="link" size={12} tintColor={token("primary-foreground")} />
            <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
              {t("navigator-pair-new-device")}
            </Text>
          </BaseButton>
        </If>
      </View>

      <If
        when={props.devices().length > 0}
        else={
          <View class="rounded-[13px] bg-card border border-border/50 px-4 py-6 items-center">
            <Text class={`${TYPE.secondary} text-muted-foreground`}>
              {t("navigator-pair-devices-empty")}
            </Text>
          </View>
        }
      >
        <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
          <Each of={props.devices()} key={(device) => device.deviceId}>
            {(device, index) => {
              const isSelf = () =>
                currentDeviceId() !== null && currentDeviceId() === device().deviceId;
              const confirming = () => isSelf() && confirmSelfRevoke() === device().deviceId;
              return (
                <View class="flex-col w-full">
                  <If when={index() > 0}>
                    <View class="h-px w-full bg-border/35" />
                  </If>
                  <View class="flex-row w-full min-h-[46px] items-center justify-between gap-2.5 px-4 py-2.5">
                    <View class="flex-row items-center gap-2 flex-1 min-w-0">
                      <View
                        class="flex-none rounded-full"
                        style={{
                          width: 7,
                          height: 7,
                          backgroundColor: token(device().connected ? "status-done" : "status-error"),
                        }}
                      />
                      <Text class={`${TYPE.workspace} font-medium text-foreground flex-none`} style={{ numberOfLines: 1 }}>
                        {device().deviceName || t("navigator-pair-devices-title")}
                      </Text>
                      <If when={isSelf()}>
                        <View class="flex-row flex-none items-center gap-1 rounded-full border border-status-done/30 bg-status-done/14 px-2 py-[2px]">
                          <Icon name="check" size={10} tintColor={token("status-done")} />
                          <Text class={`${TYPE.caption} font-medium text-status-done`}>
                            {t("navigator-pair-this-device")}
                          </Text>
                        </View>
                      </If>
                    </View>
                    <BaseButton
                      testID={`host-device-revoke-${device().deviceId}`}
                      disabled={props.blocked()}
                      onPress={() => {
                        if (isSelf() && confirmSelfRevoke() !== device().deviceId) {
                          confirmSelfRevoke.set(device().deviceId);
                          return;
                        }
                        confirmSelfRevoke.set(null);
                        props.onRevoke(device().deviceId);
                      }}
                      class={`flex-none flex-row items-center gap-1 rounded-full border ${isCompactLayout() ? "h-9 px-3.5" : "h-7 px-3"} ${MOTION_CLASS.button} ${
                        confirming()
                          ? "border-destructive bg-destructive"
                          : "border-destructive/35 bg-destructive/10 hover:bg-destructive/18"
                      }`}
                    >
                      <Text class={`${TYPE.secondary} font-medium ${confirming() ? "text-destructive-foreground" : "text-destructive"}`}>
                        {confirming()
                          ? t("navigator-pair-confirm-revoke-self")
                          : t("navigator-pair-revoke")}
                      </Text>
                    </BaseButton>
                  </View>
                </View>
              );
            }}
          </Each>
        </View>
      </If>
    </View>
  );
}

export function TransportsSubpage(props: {
  snapshot: () => HostTransportsSnapshot | null;
  host: () => HostSummary | null;
  blocked: () => boolean;
  error: () => string | null;
  onAddChannel: () => void;
  onOpenDirect: () => void;
  onOpenEntry: (endpointId: string) => void;
  onToggleDirect: (enabled: boolean) => void;
  onToggleEntry: (entry: HostTransportEntryStatus, enabled: boolean) => void;
}) {
  const direct = () => props.snapshot()?.direct ?? null;
  const sortedEntries = () =>
    (props.snapshot()?.transports ?? []).slice().sort((a, b) => a.priority - b.priority);
  const directSub = () => {
    const d = direct();
    if (!d) return "—";
    const port = d.listeningPort ?? 47879;
    const base = `${d.endpoints.join(", ") || "0.0.0.0"}:${port}`;
    return d.advertiseHosts.length > 0 ? `${base} · ${d.advertiseHosts.join(", ")}` : base;
  };
  const upstreamBlockedId = () => props.host()?.upstreamAuthEndpointId ?? null;

  return (
    <View testID="host-transport-subpage" class="flex-col w-full gap-3">
      {/* Header: NO route revision vX pill, NO section label separator */}
      <View class="flex-row items-center justify-between gap-2">
        <Text class={`${TYPE.workspace} font-semibold text-foreground`}>
          {t("navigator-transport-channels-title")}
        </Text>
        <BaseButton
          testID="host-transport-add-button"
          disabled={props.blocked()}
          accessibilityLabel={t("navigator-transport-add")}
          onPress={props.onAddChannel}
          class={`flex-row items-center gap-1.5 rounded-full bg-primary hover:opacity-90 ${isCompactLayout() ? "h-10 px-4" : "h-[30px] px-3.5"} ${MOTION_CLASS.button}`}
        >
          <Icon name="plus" size={12} tintColor={token("primary-foreground")} />
          <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
            {t("navigator-transport-add")}
          </Text>
        </BaseButton>
      </View>

      <If when={Boolean(props.error())}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
          <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
          <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>
            {props.error() ?? ""}
          </Text>
        </View>
      </If>

      <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
        {/* LAN Direct row */}
        <View
          class="flex-row w-full items-center gap-2.5 px-4 py-3"
          style={{ opacity: direct()?.enabled === false ? 0.62 : 1 }}
        >
          <BaseButton
            testID="host-transport-direct-row"
            disabled={props.blocked()}
            onPress={props.onOpenDirect}
            class="flex-row flex-1 min-w-0 items-center gap-2.5"
          >
            <Icon
              name="wifi"
              size={15}
              tintColor={token(direct()?.enabled === false ? "muted-foreground" : "status-done")}
            />
            <View class="flex-col flex-1 min-w-0 gap-0.5">
              <View class="flex-row items-center gap-1.5 min-w-0">
                <View
                  class="flex-none rounded-full"
                  style={{
                    width: 6,
                    height: 6,
                    backgroundColor: token(direct()?.enabled === false ? "muted-foreground" : "status-done"),
                  }}
                />
                <Text class={`${TYPE.workspace} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
                  {t("navigator-transport-lan-direct")}
                </Text>
              </View>
              <Text
                class={`${TYPE.caption} font-mono text-muted-foreground`}
                style={{ ...MONO_STYLE, numberOfLines: 1 }}
              >
                {directSub()}
              </Text>
            </View>
          </BaseButton>
          <View class="flex-row flex-none items-center gap-2">
            <Switch
              testID="host-transport-direct-switch"
              checked={direct()?.enabled !== false}
              disabled={props.blocked() || direct()?.managedByEnv === true}
              onChange={(event) => props.onToggleDirect(event.value)}
            />
            <BaseButton
              accessibilityLabel={t("navigator-transport-lan-direct")}
              onPress={props.onOpenDirect}
              class="p-1"
            >
              <Icon name="chevron-right" size={13} tintColor={token("icon")} />
            </BaseButton>
          </View>
        </View>

        {/* Unified relay / overlay entries without label separator */}
        <Each of={sortedEntries()} key={(entry) => entry.id}>
          {(entry) => {
            const isTs = () => entry().provider === "tailscale";
            const isError = () => entry().status.state === "error";
            const isBlockedAuth = () =>
              entry().enabled &&
              (entry().needsHostAuth || upstreamBlockedId() === entry().id);
            const dotColor = () => {
              if (!entry().enabled) return "muted-foreground";
              if (isBlockedAuth()) return "status-warning";
              if (isError()) return "status-error";
              return "status-done";
            };
            const subtitle = () => {
              const e = entry();
              if (e.provider === "tailscale") {
                return e.tailnetId ? `${e.hostname ?? ""}.${e.tailnetId}` : (e.hostname ?? "");
              }
              const base = (e.publicUrl || e.url || "").replace(/\/+$/, "");
              return `${base} · ${e.allowP2p ? "P2P · Relay" : "Relay"}`;
            };
            return (
              <View class="flex-col w-full">
                <View class="h-px w-full bg-border/35" />
                <View
                  class="flex-row w-full items-center gap-2.5 px-4 py-3"
                  style={{ opacity: entry().enabled ? 1 : 0.62 }}
                >
                  <BaseButton
                    testID={`host-transport-entry-${entry().id}`}
                    disabled={props.blocked()}
                    onPress={() => props.onOpenEntry(entry().id)}
                    class="flex-row flex-1 min-w-0 items-center gap-2.5"
                  >
                    <Icon
                      name={isTs() ? "tailscale" : "cloud"}
                      size={15}
                      tintColor={token(entry().enabled ? "primary" : "muted-foreground")}
                    />
                    <View class="flex-col flex-1 min-w-0 gap-0.5">
                      <View class="flex-row flex-wrap items-center gap-1.5 min-w-0">
                        <View
                          class="flex-none rounded-full"
                          style={{ width: 6, height: 6, backgroundColor: token(dotColor()) }}
                        />
                        <Text class={`${TYPE.workspace} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
                          {entry().label}
                        </Text>
                        <If when={entry().managedByEnv}>
                          <Badge label="ENV" tone="muted" />
                        </If>
                        <If when={isBlockedAuth()}>
                          <View class="flex-row flex-none items-center gap-1 rounded-full border border-status-warning/30 bg-status-warning/14 px-1.5 py-[1px]">
                            <Icon name="key" size={9.5} tintColor={token("status-warning")} />
                            <Text class={`${TYPE.caption} font-medium text-status-warning`}>Auth</Text>
                          </View>
                        </If>
                        <If when={entry().enabled && !isBlockedAuth() && isError()}>
                          <Badge label="Error" tone="error" dot />
                        </If>
                      </View>
                      <Text
                        class={`${TYPE.caption} font-mono text-muted-foreground`}
                        style={{ ...MONO_STYLE, numberOfLines: 1 }}
                      >
                        {subtitle()}
                      </Text>
                    </View>
                  </BaseButton>
                  <View class="flex-row flex-none items-center gap-2">
                    <Switch
                      testID={`host-transport-switch-${entry().id}`}
                      checked={entry().enabled}
                      disabled={props.blocked() || entry().managedByEnv}
                      onChange={(event) => props.onToggleEntry(entry(), event.value)}
                    />
                    <BaseButton
                      accessibilityLabel={entry().label}
                      onPress={() => props.onOpenEntry(entry().id)}
                      class="p-1"
                    >
                      <Icon name="chevron-right" size={13} tintColor={token("icon")} />
                    </BaseButton>
                  </View>
                </View>
              </View>
            );
          }}
        </Each>
      </View>
    </View>
  );
}

export function DirectConfigSubpage(props: {
  hostKey: () => string;
  snapshot: () => HostTransportsSnapshot | null;
  saving: () => boolean;
  error: () => string | null;
  onToggleDirect: (enabled: boolean) => void;
  onSaveAdvertise: (hosts: string[]) => void;
}) {
  const draftAdvertise = signal("");
  const seededFor = signal<string | null>(null);

  effect(() => {
    const key = props.hostKey();
    const snap = props.snapshot();
    if (snap && key && seededFor() !== key) {
      draftAdvertise.set(snap.direct.advertiseHosts.join(", "));
      seededFor.set(key);
    }
  });

  const direct = () => props.snapshot()?.direct ?? null;
  const active = () => direct()?.enabled !== false;
  const managedByEnv = () => direct()?.managedByEnv === true;

  return (
    <View testID="host-direct-config-subpage" class="flex-col w-full gap-3">
      <View class="flex-row items-center gap-2">
        <Icon name="wifi" size={15} tintColor={token(active() ? "status-done" : "icon")} />
        <Text class={`${TYPE.workspace} font-semibold text-foreground`}>
          {t("navigator-transport-lan-direct")}
        </Text>
        <Badge label={active() ? "Active" : "Off"} tone={active() ? "done" : "muted"} dot />
      </View>

      <If when={Boolean(props.error())}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
          <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
          <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{props.error() ?? ""}</Text>
        </View>
      </If>

      <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
        <View class="flex-row items-center justify-between gap-3 px-4 py-3">
          <View class="flex-row items-center gap-2">
            <Icon name="wifi" size={14} tintColor={token("icon")} />
            <Text class={`${TYPE.workspace} font-medium text-foreground`}>
              {t("navigator-transport-enable-direct")}
            </Text>
          </View>
          <Switch
            checked={active()}
            disabled={props.saving() || managedByEnv()}
            onChange={(event) => props.onToggleDirect(event.value)}
          />
        </View>
        <View class="h-px w-full bg-border/35" />
        <View class="flex-row items-center justify-between gap-3 px-4 py-3">
          <Text class={`${TYPE.workspace} font-medium text-foreground flex-none`}>
            {t("navigator-transport-listen-address")}
          </Text>
          <Text
            class={`${TYPE.secondary} font-mono text-muted-foreground text-right flex-1 min-w-0`}
            style={{ ...MONO_STYLE, numberOfLines: 1 }}
          >
            {`${direct()?.endpoints.join(", ") || "—"}:${direct()?.listeningPort ?? 47879}`}
          </Text>
        </View>
        <View class="h-px w-full bg-border/35" />
        <View class="flex-row items-center justify-between gap-3 px-4 py-3">
          <View class="flex-row items-center gap-2 flex-none">
            <Icon name="globe" size={14} tintColor={token("icon")} />
            <Text class={`${TYPE.workspace} font-medium text-foreground`}>
              {t("navigator-transport-discovery")}
            </Text>
          </View>
          <Text
            class={`${TYPE.secondary} font-mono text-muted-foreground text-right flex-1 min-w-0`}
            style={{ ...MONO_STYLE, numberOfLines: 1 }}
          >
            {`mDNS _morino._tcp · UDP :${direct()?.discoveryUdpPort ?? 47878}`}
          </Text>
        </View>
      </View>

      <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 px-4 py-3 gap-3">
        <View class="flex-col gap-1.5">
          <Text class={`${TYPE.secondary} font-medium text-foreground`}>
            {t("navigator-transport-advertise")}
          </Text>
          <Input
            testID="host-transport-advertise-input"
            value={draftAdvertise()}
            readonly={managedByEnv() || props.saving()}
            placeholder={t("navigator-transport-advertise-placeholder")}
            onChange={({ value }) => draftAdvertise.set(value)}
            class={`w-full rounded-[10px] border border-input bg-composer px-3 font-mono text-foreground placeholder:text-muted-foreground ${isCompactLayout() ? "h-11" : "h-9"}`}
            style={{ ...MONO_STYLE, placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
          />
          <Text class={`${TYPE.caption} text-muted-foreground`}>
            {managedByEnv()
              ? t("navigator-transport-managed-by-env")
              : t("navigator-transport-advertise-optional-hint")}
          </Text>
        </View>
        <If when={!managedByEnv()}>
          <View class="flex-row items-center justify-end gap-2">
            <Button
              variant="secondary"
              size="sm"
              disabled={props.saving()}
              label={t("navigator-transport-reset")}
              onPress={() => draftAdvertise.set((direct()?.advertiseHosts ?? []).join(", "))}
            />
            <Button
              variant="primary"
              size="sm"
              loading={props.saving()}
              label={t("navigator-transport-save")}
              onPress={() => {
                const list = draftAdvertise()
                  .split(",")
                  .map((item) => item.trim())
                  .filter((item) => item.length > 0);
                props.onSaveAdvertise(list);
              }}
            />
          </View>
        </If>
      </View>
    </View>
  );
}

export function TransportEntrySubpage(props: {
  snapshot: () => HostTransportsSnapshot | null;
  host: () => HostSummary | null;
  endpointId: () => string;
  saving: () => boolean;
  error: () => string | null;
  onUpdateEntry: (payload: Record<string, unknown>) => void;
  onMovePriority: (entry: HostTransportEntryStatus, direction: -1 | 1) => void;
  onDeleteEntry: (endpointId: string) => void;
  onOpenTailscaleAuth: (scope: "host" | "client", authUrl: string) => void;
}) {
  const sorted = () =>
    (props.snapshot()?.transports ?? []).slice().sort((a, b) => a.priority - b.priority);
  const idx = () => sorted().findIndex((item) => item.id === props.endpointId());
  const entry = (): HostTransportEntryStatus | null => {
    const i = idx();
    return i >= 0 ? sorted()[i]! : null;
  };

  const draftLabel = signal("");
  const draftUrl = signal("");
  const draftPublicUrl = signal("");
  const seededFor = signal<string | null>(null);

  effect(() => {
    const e = entry();
    if (e && seededFor() !== e.id) {
      draftLabel.set(e.label);
      draftUrl.set(e.url ?? "");
      draftPublicUrl.set(e.publicUrl ?? "");
      seededFor.set(e.id);
    }
  });

  const isTs = () => entry()?.provider === "tailscale";
  const clientAuthNeeded = () => {
    const e = entry();
    if (!e || e.provider !== "tailscale" || !e.enabled) return false;
    return props.host()?.upstreamAuthEndpointId === e.id;
  };
  const needsAnyAuth = () => Boolean(entry()?.enabled && (entry()?.needsHostAuth || clientAuthNeeded()));
  const statusInfo = () => {
    const e = entry();
    if (!e || !e.enabled) return { label: "Off", tone: "muted" as const, dot: true };
    if (needsAnyAuth()) return { label: "Auth", tone: "warning" as const, dot: false };
    if (e.status.state === "error") return { label: "Error", tone: "error" as const, dot: true };
    return { label: "Online", tone: "done" as const, dot: true };
  };

  return (
    <If when={entry() !== null}>
      <View testID="host-transport-entry-subpage" class="flex-col w-full gap-3 pb-2">
        <View class="flex-row flex-wrap items-center gap-2 min-w-0">
          <Icon
            name={isTs() ? "tailscale" : "cloud"}
            size={15}
            tintColor={token(entry()?.enabled ? "primary" : "muted-foreground")}
          />
          <Text class={`${TYPE.workspace} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
            {entry()?.label ?? ""}
          </Text>
          <If
            when={statusInfo().tone === "warning"}
            else={<Badge label={statusInfo().label} tone={statusInfo().tone} dot={statusInfo().dot} />}
          >
            <View class="flex-row flex-none items-center gap-1 rounded-full border border-status-warning/30 bg-status-warning/14 px-2 py-[2px]">
              <Icon name="key" size={10} tintColor={token("status-warning")} />
              <Text class={`${TYPE.caption} font-medium text-status-warning`}>Auth</Text>
            </View>
          </If>
          <If when={entry()?.managedByEnv === true}>
            <Badge label="ENV" tone="muted" />
          </If>
        </View>

        <If when={Boolean(props.error())}>
          <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
            <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
            <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{props.error() ?? ""}</Text>
          </View>
        </If>

        {/* Metadata card: uses flex-1 min-w-0 + numberOfLines to prevent clipping/overflow */}
        <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
          <View class="flex-row items-center justify-between gap-3 px-4 py-2.5 min-h-[42px]">
            <Text class={`${TYPE.workspace} font-medium text-foreground flex-none`}>
              {t("navigator-transport-capability")}
            </Text>
            <Text class={`${TYPE.secondary} text-muted-foreground text-right flex-1 min-w-0`} style={{ numberOfLines: 1 }}>
              {isTs() ? "Tailscale" : entry()?.allowP2p ? "P2P · Relay" : "Relay"}
            </Text>
          </View>
          <View class="h-px w-full bg-border/35" />
          <View class="flex-row items-center justify-between gap-2 px-4 py-2.5 min-h-[42px]">
            <Text class={`${TYPE.workspace} font-medium text-foreground flex-none`}>
              {t("navigator-transport-broadcast")}
            </Text>
            <View class="flex-row items-center gap-2 flex-none">
              <Text class={`${TYPE.secondary} text-muted-foreground`}>All paired devices</Text>
              <Badge label={String(props.snapshot()?.pairedDeviceCount ?? 0)} tone="running" />
            </View>
          </View>
          <View class="h-px w-full bg-border/35" />
          <View class="flex-row items-center justify-between gap-2 px-4 py-2.5 min-h-[42px]">
            <Text class={`${TYPE.workspace} font-medium text-foreground flex-none`}>
              {t("navigator-transport-priority")}
            </Text>
            <View class="flex-row items-center gap-1.5 flex-none">
              <Text class={`${TYPE.secondary} font-mono text-muted-foreground`} style={MONO_STYLE}>
                {`#${idx() + 1}`}
              </Text>
              <BaseButton
                disabled={props.saving() || idx() <= 0}
                accessibilityLabel={t("navigator-transport-move-up", { name: entry()?.label ?? "" })}
                onPress={() => {
                  const e = entry();
                  if (e) props.onMovePriority(e, -1);
                }}
                class="h-6 w-6 items-center justify-center rounded-full hover:bg-foreground/10 disabled:opacity-35"
              >
                <Icon name="chevron-up" size={13} tintColor={token("icon")} />
              </BaseButton>
              <BaseButton
                disabled={props.saving() || idx() >= sorted().length - 1}
                accessibilityLabel={t("navigator-transport-move-down", { name: entry()?.label ?? "" })}
                onPress={() => {
                  const e = entry();
                  if (e) props.onMovePriority(e, 1);
                }}
                class="h-6 w-6 items-center justify-center rounded-full hover:bg-foreground/10 disabled:opacity-35"
              >
                <Icon name="chevron-down" size={13} tintColor={token("icon")} />
              </BaseButton>
            </View>
          </View>
          <View class="h-px w-full bg-border/35" />
          <View class="flex-row items-center justify-between gap-3 px-4 py-2.5 min-h-[42px]">
            <Text class={`${TYPE.workspace} font-medium text-foreground flex-none`}>Standby</Text>
            <Text class={`${TYPE.secondary} font-mono text-muted-foreground`} style={MONO_STYLE}>
              {(entry()?.standbyCap ?? 0) > 0 ? `×${entry()?.standbyCap}` : "On-demand"}
            </Text>
          </View>
          <View class="h-px w-full bg-border/35" />
          <View class="flex-row items-center justify-between gap-3 px-4 py-2.5 min-h-[42px]">
            <Text class={`${TYPE.workspace} font-medium text-foreground flex-none`}>Dedup Key</Text>
            <Text
              class={`${TYPE.secondary} font-mono text-muted-foreground text-right flex-1 min-w-0`}
              style={{ ...MONO_STYLE, numberOfLines: 1 }}
            >
              {entry()?.canonicalKeyShort || "—"}
            </Text>
          </View>
        </View>

        {/* Provider-specific settings card */}
        <If
          when={isTs()}
          else={
            <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 px-4 py-3 gap-3">
              <View class="flex-col gap-1">
                <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                  {t("navigator-host-name")}
                </Text>
                <Input
                  value={draftLabel()}
                  readonly={entry()?.managedByEnv === true || props.saving()}
                  onChange={({ value }) => draftLabel.set(value)}
                  class={`w-full rounded-[10px] border border-input bg-composer px-3 text-foreground ${isCompactLayout() ? "h-11" : "h-9"}`}
                />
              </View>
              <View class="flex-col gap-1">
                <Text class={`${TYPE.secondary} font-medium text-foreground`}>URL</Text>
                <Input
                  value={draftUrl()}
                  readonly={entry()?.managedByEnv === true || props.saving()}
                  placeholder="https://relay.example.com"
                  onChange={({ value }) => draftUrl.set(value)}
                  class={`w-full rounded-[10px] border border-input bg-composer px-3 font-mono text-foreground ${isCompactLayout() ? "h-11" : "h-9"}`}
                  style={MONO_STYLE}
                />
              </View>
              <View class="flex-col gap-1">
                <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                  {t("navigator-transport-public-url")}
                </Text>
                <Input
                  value={draftPublicUrl()}
                  readonly={entry()?.managedByEnv === true || props.saving()}
                  placeholder={t("navigator-transport-public-url-placeholder")}
                  onChange={({ value }) => draftPublicUrl.set(value)}
                  class={`w-full rounded-[10px] border border-input bg-composer px-3 font-mono text-foreground ${isCompactLayout() ? "h-11" : "h-9"}`}
                  style={MONO_STYLE}
                />
              </View>
              <View class="flex-row items-center justify-between">
                <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                  {t("navigator-transport-enable")}
                </Text>
                <Switch
                  checked={entry()?.enabled === true}
                  disabled={props.saving() || entry()?.managedByEnv === true}
                  onChange={(event) => {
                    const e = entry();
                    if (e) props.onUpdateEntry({ endpointId: e.id, enabled: event.value });
                  }}
                />
              </View>
              <If
                when={entry()?.managedByEnv === true}
                else={
                  <View class="flex-row justify-end">
                    <Button
                      variant="primary"
                      size="sm"
                      loading={props.saving()}
                      label={t("navigator-transport-save")}
                      onPress={() => {
                        const e = entry();
                        if (!e) return;
                        props.onUpdateEntry({
                          endpointId: e.id,
                          label: draftLabel().trim(),
                          url: draftUrl().trim(),
                          publicUrl: draftPublicUrl().trim(),
                        });
                      }}
                    />
                  </View>
                }
              >
                <Text class={`${TYPE.caption} text-muted-foreground`}>
                  {t("navigator-transport-managed-by-env")}
                </Text>
              </If>
            </View>
          }
        >
          <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
            <View class="flex-row items-center justify-between gap-3 px-4 py-2.5 min-h-[42px]">
              <Text class={`${TYPE.workspace} font-medium text-foreground flex-none`}>Hostname</Text>
              <Text
                class={`${TYPE.secondary} font-mono text-muted-foreground text-right flex-1 min-w-0`}
                style={{ ...MONO_STYLE, numberOfLines: 1 }}
              >
                {entry()?.hostname || "—"}
              </Text>
            </View>
            <View class="h-px w-full bg-border/35" />
            <View class="flex-row items-center justify-between gap-3 px-4 py-2.5 min-h-[42px]">
              <Text class={`${TYPE.workspace} font-medium text-foreground flex-none`}>Tailnet</Text>
              <Text
                class={`${TYPE.secondary} font-mono text-muted-foreground text-right flex-1 min-w-0`}
                style={{ ...MONO_STYLE, numberOfLines: 1 }}
              >
                {entry()?.tailnetId || "—"}
              </Text>
            </View>
            <View class="h-px w-full bg-border/35" />
            <View class="flex-row items-center justify-between gap-3 px-4 py-2.5 min-h-[42px]">
              <Text class={`${TYPE.workspace} font-medium text-foreground flex-none`}>
                {t("navigator-transport-enable")}
              </Text>
              <Switch
                checked={entry()?.enabled === true}
                disabled={props.saving() || entry()?.managedByEnv === true}
                onChange={(event) => {
                  const e = entry();
                  if (e) props.onUpdateEntry({ endpointId: e.id, enabled: event.value });
                }}
              />
            </View>
            <If when={entry()?.needsHostAuth === true && Boolean(entry()?.hostAuthUrl)}>
              <View class="h-px w-full bg-border/35" />
              <View class="flex-row items-center justify-between gap-3 px-4 py-2.5 min-h-[44px]">
                <Text class={`${TYPE.workspace} font-medium text-foreground flex-none`}>
                  {t("navigator-transport-host-auth")}
                </Text>
                <BaseButton
                  disabled={props.saving()}
                  onPress={() => props.onOpenTailscaleAuth("host", entry()?.hostAuthUrl ?? "")}
                  class={`flex-row items-center gap-1 h-7 px-3 rounded-full bg-primary hover:opacity-90 ${MOTION_CLASS.button}`}
                >
                  <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
                    {t("navigator-transport-authorize")}
                  </Text>
                  <Icon name="external-link" size={11} tintColor={token("primary-foreground")} />
                </BaseButton>
              </View>
            </If>
            <If when={clientAuthNeeded()}>
              <View class="h-px w-full bg-border/35" />
              <View class="flex-row items-center justify-between gap-3 px-4 py-2.5 min-h-[44px]">
                <Text class={`${TYPE.workspace} font-medium text-foreground flex-none`}>
                  {t("navigator-transport-client-auth")}
                </Text>
                <BaseButton
                  disabled={props.saving()}
                  onPress={() =>
                    props.onOpenTailscaleAuth(
                      "client",
                      entry()?.enrollmentUrl || props.host()?.upstreamAuthUrl || "https://login.tailscale.com",
                    )
                  }
                  class={`flex-row items-center gap-1 h-7 px-3 rounded-full bg-primary hover:opacity-90 ${MOTION_CLASS.button}`}
                >
                  <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
                    {t("navigator-transport-authorize")}
                  </Text>
                  <Icon name="external-link" size={11} tintColor={token("primary-foreground")} />
                </BaseButton>
              </View>
            </If>
          </View>
        </If>

        <If when={entry()?.managedByEnv !== true}>
          <BaseButton
            testID="host-transport-delete-button"
            disabled={props.saving()}
            onPress={() => {
              const e = entry();
              if (e) props.onDeleteEntry(e.id);
            }}
            class={`w-full flex-row items-center justify-center gap-1.5 rounded-full border border-destructive/35 bg-destructive/10 hover:bg-destructive/15 ${isCompactLayout() ? "h-11" : "h-9"} ${MOTION_CLASS.button}`}
          >
            <Icon name="trash" size={13} tintColor={token("destructive")} />
            <Text class={`${TYPE.secondary} font-medium text-destructive`}>
              {t("navigator-transport-delete")}
            </Text>
          </BaseButton>
        </If>
      </View>
    </If>
  );
}
