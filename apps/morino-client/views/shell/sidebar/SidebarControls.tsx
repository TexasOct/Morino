import { Icon, LAYOUT, MOTION_CLASS, TYPE } from "@morino/kit";
import { computed, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Tooltip } from "nsh/base";
import { MorinoUpdates } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { updateBannerInfo } from "@/shell/updateModel";
import { getNavigatorMode, getUpdateSnapshot, t, uiTypeStyle } from "@/state";
import { getSidebarDragVisual } from "./drag";

export function sidebarTooltip(label: () => string) {
  return (
    <Tooltip
      class="rounded-[8px] border border-border bg-popover px-2 py-1 shadow-md"
      startingClass="opacity-0 transition-none"
      endingClass="opacity-0 duration-100 ease-in"
    >
      <Text class={`${TYPE.secondary} text-popover-foreground`} style={uiTypeStyle("secondary")}>
        {label()}
      </Text>
    </Tooltip>
  );
}

export function UpdateBanner() {
  const snapshot = () => getUpdateSnapshot();
  const info = computed(() => updateBannerInfo(snapshot()));
  return (
    <If when={info().visible}>
      <View testID="sidebar-update-banner" class="flex-col gap-1.5 px-3 py-2 border-t border-border/35">
        <View class="flex-row items-center justify-between gap-2">
          <Text class={`flex-1 ${TYPE.workspaceMetadata} text-foreground`} style={uiTypeStyle("workspaceMetadata", { numberOfLines: 1 })}>
            {t(info().labelKey)}
          </Text>
          <View class={`h-2 w-2 rounded-full ${info().tone === "error" ? "bg-destructive" : info().tone === "done" ? "bg-status-done" : "bg-status-running"}`} />
        </View>
        <If when={info().progress !== null}>
          <View class="h-1 w-full rounded-full bg-inset">
            <View class="h-1 rounded-full bg-primary" style={{ width: `${Math.round((info().progress ?? 0) * 100)}%` }} />
          </View>
        </If>
        <View class="flex-row flex-wrap gap-1.5">
          <If when={info().canCheck}>
            <BaseButton
              testID="update-banner-check"
              onPress={() => { MorinoUpdates.checkNow(); }}
              class="h-6 px-2 items-center rounded-[6px] border border-border/50 hover:bg-hover/70"
            >
              <Text class={`${TYPE.secondary} text-foreground`} style={uiTypeStyle("secondary")}>{t("settings-updates-check")}</Text>
            </BaseButton>
          </If>
          <If when={info().canDownload}>
            <BaseButton
              testID="update-banner-download"
              onPress={() => { MorinoUpdates.download(); }}
              class="h-6 px-2 items-center rounded-[6px] bg-primary"
            >
              <Text class={`${TYPE.secondary} text-primary-foreground`} style={uiTypeStyle("secondary")}>{t("settings-updates-download")}</Text>
            </BaseButton>
          </If>
          <If when={info().canCancel}>
            <BaseButton
              testID="update-banner-cancel"
              onPress={() => { MorinoUpdates.cancel(); }}
              class="h-6 px-2 items-center rounded-[6px] border border-border/50 hover:bg-hover/70"
            >
              <Text class={`${TYPE.secondary} text-foreground`} style={uiTypeStyle("secondary")}>{t("settings-updates-cancel-download")}</Text>
            </BaseButton>
          </If>
          <If when={info().canOpen}>
            <BaseButton
              testID="update-banner-open"
              onPress={() => { MorinoUpdates.openPage(); }}
              class="h-6 px-2 items-center rounded-[6px] border border-border/50 hover:bg-hover/70"
            >
              <Text class={`${TYPE.secondary} text-foreground`} style={uiTypeStyle("secondary")}>{t("settings-updates-open")}</Text>
            </BaseButton>
          </If>
          <If when={info().canInstall}>
            <BaseButton
              testID="update-banner-install"
              onPress={() => { MorinoUpdates.installAndRestart(); }}
              class="h-6 px-2 items-center rounded-[6px] bg-primary"
            >
              <Text class={`${TYPE.secondary} text-primary-foreground`} style={uiTypeStyle("secondary")}>{t("settings-updates-install-restart")}</Text>
            </BaseButton>
          </If>
          <If when={info().canRemind}>
            <BaseButton
              testID="update-banner-later"
              onPress={() => { MorinoUpdates.remindLater(); }}
              class="h-6 px-2 items-center rounded-[6px] border border-border/50 hover:bg-hover/70"
            >
              <Text class={`${TYPE.secondary} text-foreground`} style={uiTypeStyle("secondary")}>{t("settings-updates-later")}</Text>
            </BaseButton>
          </If>
        </View>
      </View>
    </If>
  );
}

export function ViewSwitcher() {
  const mode = () => getNavigatorMode();
  const hovered = signal<string | null>(null);
  return (
    <View
      testID="sidebar-view-switcher"
      class="flex-row items-center gap-[2.25px] bg-foreground/7 p-[3px]"
      style={{
        height: LAYOUT.titlebarAction,
        borderRadius: LAYOUT.segmentedTrackRadius,
      }}
    >
      <BaseButton
        testID="sidebar-mode-projects"
        selected={mode() === "projects"}
        accessibilityLabel={t("navigator-view-projects")}
        tooltip={sidebarTooltip(() => t("navigator-view-projects"))}
        onPress={() => void dispatch({ type: "SetNavigatorMode", mode: "projects" })}
        class={`h-6 w-[26px] items-center justify-center rounded-[8px] ${MOTION_CLASS.button} ${
          mode() === "projects"
            ? "bg-selected-row"
            : hovered() === "projects" ? "bg-foreground/6" : ""
        }`}
        onMouseEnter={() => hovered.set("projects")}
        onMouseLeave={() => hovered.set(null)}
      >
        <Icon
          name="folder"
          size={16}
          tintColor={token(mode() === "projects" || hovered() === "projects" ? "foreground" : "muted-foreground")}
        />
      </BaseButton>
      <BaseButton
        testID="sidebar-mode-activity"
        selected={mode() === "activity"}
        accessibilityLabel={t("navigator-view-activity")}
        tooltip={sidebarTooltip(() => t("navigator-view-activity"))}
        onPress={() => void dispatch({ type: "SetNavigatorMode", mode: "activity" })}
        class={`h-6 w-[26px] items-center justify-center rounded-[8px] ${MOTION_CLASS.button} ${
          mode() === "activity"
            ? "bg-selected-row"
            : hovered() === "activity" ? "bg-foreground/6" : ""
        }`}
        onMouseEnter={() => hovered.set("activity")}
        onMouseLeave={() => hovered.set(null)}
      >
        <Icon
          name="list"
          size={16}
          tintColor={token(mode() === "activity" || hovered() === "activity" ? "foreground" : "muted-foreground")}
        />
      </BaseButton>
    </View>
  );
}

export function SidebarDragLayer() {
  const visual = () => getSidebarDragVisual();
  const line = () => visual()?.preview?.line ?? null;
  const ghost = () => visual()?.ghost ?? null;
  return (
    <If when={visual() !== null}>
      <View
        testID="sidebar-drag-layer"
        class="absolute inset-0"
        style={{ pointerEvents: "none", zIndex: 30 }}
      >
        <If when={line() !== null}>
          <View
            testID="sidebar-drop-line"
            class="absolute rounded-full bg-primary"
            style={{
              left: line()!.x,
              top: line()!.y,
              width: line()!.width,
              height: line()!.height,
            }}
          />
        </If>
        <If when={ghost() !== null}>
          <View
            testID="sidebar-drag-ghost"
            class="absolute flex-row items-center rounded-[8px] border border-primary/45 bg-popover px-2 shadow-md"
            style={{
              left: ghost()!.x,
              top: ghost()!.y,
              width: ghost()!.width,
              height: ghost()!.height,
            }}
          >
            <Text class={`${TYPE.small} font-medium text-foreground`} style={uiTypeStyle("small", { fontWeight: 500, numberOfLines: 1 })}>
              {visual()?.title ?? ""}
            </Text>
          </View>
        </If>
      </View>
    </If>
  );
}

