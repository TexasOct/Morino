import { Badge, GLASS_CLASS, glassLiftedShadow, glassShadow, Icon, MOTION_CLASS, TYPE } from "@morino/kit";
import { signal, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import type { HostSummary, ProjectSummary, WorkspaceBridgeSnapshot } from "morino-client/native";
import { t } from "@/state";
import { animateDisclosure } from "@/surface/motion";
import {
  findHostForTarget,
  type HostTarget,
  type PairedDevice,
  type PairReturn,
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
            class={`h-[30px] flex-row items-center gap-1.5 rounded-full bg-primary px-3.5 hover:opacity-90 ${MOTION_CLASS.button}`}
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
          class={`flex-1 h-7 flex-row items-center justify-center gap-1.5 rounded-full ${MOTION_CLASS.button} ${!props.showArchived() ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"}`}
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
          class={`flex-1 h-7 flex-row items-center justify-center gap-1.5 rounded-full ${MOTION_CLASS.button} ${props.showArchived() ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"}`}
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
                        class={`h-7 w-7 items-center justify-center rounded-full hover:bg-foreground/10 ${MOTION_CLASS.iconButton}`}
                      >
                        <Icon name="pencil" size={12} tintColor={token("muted-foreground")} />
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
                        class={`h-7 w-7 items-center justify-center rounded-full hover:bg-foreground/10 ${MOTION_CLASS.iconButton}`}
                      >
                        <Icon
                          name={project().archived ? "undo-2" : "archive"}
                          size={12}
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
            class={`h-[30px] flex-row items-center gap-1.5 rounded-full bg-primary px-3.5 hover:opacity-90 ${MOTION_CLASS.button}`}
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
                      class={`h-7 flex-none flex-row items-center gap-1 rounded-full border px-3 ${MOTION_CLASS.button} ${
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
