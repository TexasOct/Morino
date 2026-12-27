import { Badge, Button, GLASS_CLASS, glassLiftedShadow, glassShadow, Icon, MOTION_CLASS, TYPE } from "@morino/kit";
import { effect, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import type { HostSummary, ProjectSummary, WorkspaceBridgeSnapshot } from "morino-client/native";
import { isCompactLayout, t } from "@/state";
import { animateDisclosure } from "@/surface/motion";
import {
  findHostForTarget,
  transportStatusTone,
  type HostTarget,
  type PairedDevice,
  type PairReturn,
  type RelayProviderKind,
  type TransportMode,
  type TransportSnapshot,
} from "@/hosts/model";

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
      {/* Subpage head */}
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

      {/* Segmented toggle */}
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
          <Icon name="folder" size={12} tintColor={token(!props.showArchived() ? "foreground" : "muted-foreground")} />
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
          <Icon name="archive" size={12} tintColor={token(props.showArchived() ? "foreground" : "muted-foreground")} />
          <Text class={`${TYPE.secondary} ${props.showArchived() ? "font-medium text-foreground" : "text-muted-foreground"}`}>
            {`${t("navigator-host-archived-projects")} ${archivedProjects().length}`}
          </Text>
        </BaseButton>
      </View>

      {/* Project list */}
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
                  class="flex-row w-full min-h-[44px] items-center gap-2.5 px-4 py-2.5"
                >
                  <Icon
                    name={project().archived ? "archive" : "folder"}
                    size={14}
                    tintColor={token("muted-foreground")}
                  />
                  <Text class={`flex-1 min-w-0 ${TYPE.workspace} font-medium text-foreground`} style={{ numberOfLines: 1 }}>
                    {project().title}
                  </Text>
                  <If when={canEdit()}>
                    <View class="flex-row items-center gap-1 flex-none">
                      <BaseButton
                        testID="host-project-rename"
                        disabled={props.blocked()}
                        accessibilityLabel={t("navigator-rename-project")}
                        onPress={() => props.onRenameProject(props.target(), project())}
                        class={`items-center justify-center rounded-full hover:bg-foreground/10 ${isCompactLayout() ? "h-10 w-10" : "h-7 w-7"} ${MOTION_CLASS.iconButton}`}
                      >
                        <Icon name="pencil" size={isCompactLayout() ? 15 : 12} tintColor={token("muted-foreground")} />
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
                          tintColor={token("muted-foreground")}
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
  const confirmSelfRevoke = signal(false);
  const host = () => findHostForTarget(props.snapshot(), props.target());
  const currentDeviceId = () =>
    ((host() as (HostSummary & { currentDeviceId?: string | null }) | null)?.currentDeviceId) ?? null;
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
              const confirming = () => isSelf() && confirmSelfRevoke();
              return (
                <View class="flex-col w-full">
                  <If when={index() > 0}>
                    <View class="h-px w-full bg-border/35" />
                  </If>
                  <View class="flex-row w-full min-h-[48px] items-center justify-between gap-2.5 px-4 py-3">
                    <View class="flex-row items-center gap-2.5 flex-1 min-w-0">
                      <Icon name="link" size={15} tintColor={token(device().connected ? "status-done" : "muted-foreground")} />
                      <View class="flex-col flex-1 min-w-0 gap-0.5">
                        <View class="flex-row items-center gap-1.5 min-w-0">
                          <Text class={`${TYPE.workspace} font-medium text-foreground`} style={{ numberOfLines: 1 }}>
                            {device().deviceName || device().deviceId}
                          </Text>
                          <If when={isSelf()}>
                            <Badge label={t("navigator-pair-this-device")} tone="done" />
                          </If>
                        </View>
                        <Text class={`${TYPE.caption} text-muted-foreground`} style={{ numberOfLines: 1 }}>
                          {device().fingerprint.slice(0, 16)}
                        </Text>
                      </View>
                    </View>
                    <BaseButton
                      testID={`host-device-revoke-${device().deviceId}`}
                      disabled={props.blocked()}
                      onPress={() => {
                        if (isSelf() && !confirmSelfRevoke()) {
                          confirmSelfRevoke.set(true);
                          return;
                        }
                        confirmSelfRevoke.set(false);
                        props.onRevoke(device().deviceId);
                      }}
                      class={`flex-none flex-row items-center gap-1 rounded-full border ${isCompactLayout() ? "h-9 px-3.5" : "h-7 px-3"} ${MOTION_CLASS.button} ${
                        confirming()
                          ? "border-destructive bg-destructive"
                          : "border-destructive/35 bg-destructive/10 hover:bg-destructive/18"
                      }`}
                    >
                      <Icon
                        name="unlink"
                        size={11}
                        tintColor={token(confirming() ? "destructive-foreground" : "destructive")}
                      />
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

export interface TransportSavePayload {
  mode: TransportMode;
  advertiseHosts?: string[];
  relay?: {
    kind: RelayProviderKind;
    url?: string;
    secret?: string;
    hostname?: string;
  };
}

export function TransportSubpage(props: {
  target: () => HostTarget;
  snapshot: () => TransportSnapshot | null;
  deviceCount: () => number;
  saving: () => boolean;
  error: () => string | null;
  onSave: (payload: TransportSavePayload) => void;
}) {
  const draftMode = signal<TransportMode>("direct");
  const draftProvider = signal<RelayProviderKind>("cloudflare_worker");
  const draftAdvertise = signal("");
  const draftUrl = signal("");
  const draftSecret = signal("");
  const seeded = signal(false);

  const resetFromSnapshot = (snap: TransportSnapshot | null) => {
    if (!snap) return;
    draftMode.set(snap.mode);
    draftProvider.set(snap.relay.provider ?? "cloudflare_worker");
    draftAdvertise.set(snap.direct.advertiseHosts.join(", "));
    draftUrl.set(snap.relay.url ?? "");
    draftSecret.set("");
  };

  effect(() => {
    const snap = props.snapshot();
    if (snap && !seeded()) {
      resetFromSnapshot(snap);
      seeded.set(true);
    }
  });

  const badgeLabel = () => {
    const snap = props.snapshot();
    if (!snap) return t("navigator-transport-status-disabled");
    if (snap.mode === "direct") {
      return snap.direct.listeningPort !== null
        ? t("navigator-transport-listening-port", { port: String(snap.direct.listeningPort) })
        : t("navigator-transport-listening");
    }
    switch (snap.relay.status.state) {
      case "connected":
        return t("navigator-transport-status-connected");
      case "connecting":
        return t("navigator-transport-status-connecting");
      case "reconnecting":
        return t("navigator-transport-status-reconnecting");
      case "needs_auth":
        return t("navigator-transport-status-needs-auth");
      case "error":
        return t("navigator-transport-status-error");
      default:
        return t("navigator-transport-status-disabled");
    }
  };

  const badgeTone = () => {
    const tone = transportStatusTone(props.snapshot());
    if (tone === "done") return "done";
    if (tone === "running") return "running";
    if (tone === "error") return "error";
    if (tone === "warning") return "warning";
    return "muted";
  };

  const otherDeviceCount = () => Math.max(0, props.deviceCount() - (props.target().kind === "remote" ? 1 : 0));
  const modeChanged = () => {
    const snap = props.snapshot();
    return snap !== null && snap.mode !== draftMode();
  };
  const directManagedByEnv = () => props.snapshot()?.direct.managedByEnv === true;
  const relayManagedByEnv = () => props.snapshot()?.relay.managedByEnv === true;
  const relaySecretSaved = () => props.snapshot()?.relay.secretConfigured === true;

  const canSubmit = () => {
    if (props.saving() || !props.snapshot()) return false;
    if (draftMode() === "direct") return true;
    if (draftProvider() !== "cloudflare_worker") return false;
    if (draftUrl().trim().length === 0) return false;
    if (!relaySecretSaved() && draftSecret().trim().length === 0) return false;
    return true;
  };

  const submit = () => {
    if (!canSubmit()) return;
    if (draftMode() === "direct") {
      const hosts = draftAdvertise()
        .split(",")
        .map((item) => item.trim())
        .filter((item) => item.length > 0);
      props.onSave({
        mode: "direct",
        advertiseHosts: directManagedByEnv() ? undefined : hosts,
      });
    } else {
      const secret = draftSecret().trim();
      props.onSave({
        mode: "relay",
        relay: {
          kind: "cloudflare_worker",
          url: draftUrl().trim(),
          secret: secret.length > 0 ? secret : undefined,
        },
      });
    }
  };

  return (
    <View testID="host-transport-subpage" class="flex-col w-full gap-3.5">
      <View class="flex-row items-center justify-between gap-2">
        <Text class={`${TYPE.workspace} font-semibold text-foreground`}>
          {t("navigator-transport-title")}
        </Text>
        <Badge label={badgeLabel()} tone={badgeTone()} dot />
      </View>

      <If when={Boolean(props.error())}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
          <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
          <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>
            {props.error() ?? ""}
          </Text>
        </View>
      </If>

      <View
        testID="host-transport-mode-switch"
        class={`flex-row w-full p-[3px] gap-[2px] ${GLASS_CLASS.track}`}
        style={{ boxShadow: glassShadow() }}
      >
        <BaseButton
          testID="host-transport-mode-direct"
          disabled={props.saving()}
          accessibilityLabel={t("navigator-transport-mode-direct")}
          onPress={() => { animateDisclosure(); draftMode.set("direct"); }}
          class={`flex-1 flex-row items-center justify-center gap-1.5 rounded-full ${isCompactLayout() ? "h-9" : "h-7"} ${MOTION_CLASS.button} ${draftMode() === "direct" ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"}`}
          style={{ boxShadow: draftMode() === "direct" ? glassLiftedShadow() : undefined }}
        >
          <Icon name="globe" size={12} tintColor={token(draftMode() === "direct" ? "foreground" : "muted-foreground")} />
          <Text class={`${TYPE.secondary} ${draftMode() === "direct" ? "font-medium text-foreground" : "text-muted-foreground"}`}>
            {t("navigator-transport-mode-direct")}
          </Text>
        </BaseButton>
        <BaseButton
          testID="host-transport-mode-relay"
          disabled={props.saving()}
          accessibilityLabel={t("navigator-transport-mode-relay")}
          onPress={() => { animateDisclosure(); draftMode.set("relay"); }}
          class={`flex-1 flex-row items-center justify-center gap-1.5 rounded-full ${isCompactLayout() ? "h-9" : "h-7"} ${MOTION_CLASS.button} ${draftMode() === "relay" ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"}`}
          style={{ boxShadow: draftMode() === "relay" ? glassLiftedShadow() : undefined }}
        >
          <Icon name="cloud" size={12} tintColor={token(draftMode() === "relay" ? "foreground" : "muted-foreground")} />
          <Text class={`${TYPE.secondary} ${draftMode() === "relay" ? "font-medium text-foreground" : "text-muted-foreground"}`}>
            {t("navigator-transport-mode-relay")}
          </Text>
        </BaseButton>
      </View>

      <If when={draftMode() === "direct"}>
        <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
          <View class="flex-row items-center justify-between gap-3 px-4 py-3">
            <Text class={`${TYPE.workspace} font-medium text-foreground`}>
              {t("navigator-transport-listening")}
            </Text>
            <Text class={`${TYPE.secondary} text-muted-foreground text-right flex-1 min-w-0`} style={{ numberOfLines: 1 }}>
              {(props.snapshot()?.direct.endpoints ?? []).join(" · ") || "—"}
            </Text>
          </View>
          <View class="h-px w-full bg-border/35" />
          <View class="flex-row items-center justify-between gap-3 px-4 py-3">
            <Text class={`${TYPE.workspace} font-medium text-foreground`}>
              {t("navigator-transport-discovery")}
            </Text>
            <Text class={`${TYPE.secondary} text-muted-foreground`}>UDP :47878</Text>
          </View>
          <View class="h-px w-full bg-border/35" />
          <View class="flex-col gap-2 px-4 py-3">
            <Text class={`${TYPE.secondary} font-medium text-foreground`}>
              {t("navigator-transport-advertise-label")}
            </Text>
            <Input
              testID="host-transport-advertise-input"
              value={draftAdvertise()}
              readonly={directManagedByEnv() || props.saving()}
              placeholder={t("navigator-transport-advertise-placeholder")}
              onChange={({ value }) => draftAdvertise.set(value)}
              class={`w-full rounded-[9px] bg-inset/70 border border-border/55 px-3 text-foreground placeholder:text-muted-foreground ${isCompactLayout() ? "h-11" : "h-9"}`}
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary") }}
            />
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {directManagedByEnv()
                ? t("navigator-transport-env-managed-direct")
                : t("navigator-transport-advertise-hint")}
            </Text>
          </View>
        </View>
      </If>

      <If when={draftMode() === "relay"}>
        <View class="flex-col w-full gap-3">
          <View class="flex-col w-full gap-1.5">
            <Text class={`${TYPE.caption} font-medium text-muted-foreground px-1`}>
              {t("navigator-transport-providers")}
            </Text>
            <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
              <BaseButton
                testID="host-transport-provider-cloudflare"
                disabled={props.saving()}
                onPress={() => draftProvider.set("cloudflare_worker")}
                class={`flex-row w-full items-center gap-3 px-4 py-3 ${MOTION_CLASS.row} ${draftProvider() === "cloudflare_worker" ? "bg-selected-row/60" : "hover:bg-foreground/5"}`}
              >
                <Icon
                  name={draftProvider() === "cloudflare_worker" ? "check" : "cloud"}
                  size={14}
                  tintColor={token(draftProvider() === "cloudflare_worker" ? "primary" : "muted-foreground")}
                />
                <View class="flex-col flex-1 min-w-0 gap-0.5">
                  <Text class={`${TYPE.workspace} font-medium text-foreground`}>
                    {t("navigator-transport-provider-cloudflare")}
                  </Text>
                  <Text class={`${TYPE.caption} text-muted-foreground`}>
                    {t("navigator-transport-provider-cloudflare-desc")}
                  </Text>
                </View>
              </BaseButton>
              <View class="h-px w-full bg-border/35" />
              <View
                testID="host-transport-provider-tailscale"
                class="flex-row w-full items-center gap-3 px-4 py-3 opacity-60"
              >
                <Icon name="globe" size={14} tintColor={token("muted-foreground")} />
                <View class="flex-col flex-1 min-w-0 gap-0.5">
                  <View class="flex-row items-center gap-2">
                    <Text class={`${TYPE.workspace} font-medium text-foreground`}>
                      {t("navigator-transport-provider-tailscale")}
                    </Text>
                    <Badge label={t("navigator-transport-coming-soon")} tone="muted" />
                  </View>
                  <Text class={`${TYPE.caption} text-muted-foreground`}>
                    {t("navigator-transport-provider-tailscale-desc")}
                  </Text>
                </View>
              </View>
            </View>
          </View>

          <If when={draftProvider() === "cloudflare_worker"}>
            <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 px-4 py-3 gap-3">
              <View class="flex-col gap-1.5">
                <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                  {t("navigator-transport-relay-url")}
                </Text>
                <Input
                  testID="host-transport-relay-url-input"
                  value={draftUrl()}
                  readonly={relayManagedByEnv() || props.saving()}
                  placeholder={t("navigator-transport-relay-url-placeholder")}
                  onChange={({ value }) => draftUrl.set(value)}
                  class={`w-full rounded-[9px] bg-inset/70 border border-border/55 px-3 text-foreground placeholder:text-muted-foreground ${isCompactLayout() ? "h-11" : "h-9"}`}
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary") }}
                />
              </View>
              <View class="flex-col gap-1.5">
                <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                  {t("navigator-transport-relay-secret")}
                </Text>
                <Input
                  testID="host-transport-relay-secret-input"
                  value={draftSecret()}
                  masked
                  readonly={relayManagedByEnv() || props.saving()}
                  placeholder={
                    relaySecretSaved()
                      ? t("navigator-transport-relay-secret-saved")
                      : t("navigator-transport-relay-secret-placeholder")
                  }
                  onChange={({ value }) => draftSecret.set(value)}
                  class={`w-full rounded-[9px] bg-inset/70 border border-border/55 px-3 text-foreground placeholder:text-muted-foreground ${isCompactLayout() ? "h-11" : "h-9"}`}
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary") }}
                />
              </View>
              <If when={relayManagedByEnv()}>
                <Text class={`${TYPE.caption} text-muted-foreground`}>
                  {t("navigator-transport-env-managed-relay")}
                </Text>
              </If>
            </View>
          </If>
        </View>
      </If>

      <If when={modeChanged() && otherDeviceCount() > 0}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-status-warning/40 bg-status-warning/10 px-3 py-2">
          <Icon name="alert-circle" size={14} tintColor={token("status-warning")} />
          <Text class={`${TYPE.workspaceMetadata} text-foreground flex-1`}>
            {t("navigator-transport-switch-warning", { count: String(otherDeviceCount()) })}
          </Text>
        </View>
      </If>

      <View class="flex-row items-center justify-end gap-2 pt-1">
        <Button
          testID="host-transport-reset"
          variant="secondary"
          size="sm"
          disabled={props.saving() || !props.snapshot()}
          label={t("navigator-transport-reset")}
          onPress={() => resetFromSnapshot(props.snapshot())}
        />
        <Button
          testID="host-transport-apply"
          variant="primary"
          size="sm"
          disabled={!canSubmit()}
          loading={props.saving()}
          label={props.saving() ? t("navigator-transport-applying") : t("navigator-transport-apply")}
          onPress={submit}
        />
      </View>
    </View>
  );
}
