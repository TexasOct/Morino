import { GLASS_CLASS, glassShadow, Icon, MOTION_CLASS, Spinner, TYPE } from "@morino/kit";
import { computed, platform, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Tooltip } from "nsh/base";
import { dispatch } from "@/host/actions";
import { updateBannerInfo } from "@/shell/updateModel";
import {
  cancelUpdate,
  checkForUpdates,
  getNavigatorMode,
  getUpdateSnapshot,
  isSidebarFullscreen,
  openUpdatePage,
  remindLaterUpdate,
  t,
  uiTypeStyle,
  updateAndRestart,
} from "@/state";
import { getSidebarDragVisual } from "./drag";

export function sidebarTooltip(label: () => string) {
  return (
    <Tooltip
      class="rounded-[10px] border border-border/70 bg-popover px-2 py-1 shadow-md"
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
  const full = () => isSidebarFullscreen();
  const titleText = () => {
    const model = info();
    return model.version ? t(model.labelKey, { version: model.version }) : t(model.labelKey);
  };
  const showProgress = () => info().phase === "downloading" || info().phase === "opening";
  const progressPercent = () => Math.round((info().progress ?? 0.36) * 100);
  const toneColor = (): string => {
    const tone = info().tone;
    if (tone === "error") return token("status-error");
    if (tone === "done") return token("status-done");
    return token("primary");
  };
  const actionHeight = () => (full() ? 30 : 24);
  const actionIconSize = () => (full() ? 12 : 11);
  const btnTextRole = () => (full() ? "secondary" : "caption") as "secondary" | "caption";
  const btnTextClass = () => (full() ? TYPE.secondary : TYPE.caption);
  const actionGridColumns = (): string => {
    const model = info();
    const count =
      Number(model.canUpdateAndRestart) +
      Number(model.canCancel) +
      Number(model.canOpen) +
      Number(model.canCheck) +
      Number(model.canRemind);
    if (count >= 3) return "minmax(0, 0.85fr) minmax(0, 1.35fr) minmax(0, 1fr)";
    if (count === 2) return "repeat(2, minmax(0, 1fr))";
    return "minmax(0, 1fr)";
  };
  const hasActions = () => {
    const model = info();
    return model.canCheck || model.canUpdateAndRestart || model.canCancel || model.canOpen || model.canRemind;
  };
  return (
    <If when={platform.os !== "ios" && info().visible}>
      <View class={`flex-none ${full() ? "px-3.5 pb-2" : "px-[10px] pb-2"}`}>
        <View
          testID="sidebar-update-banner"
          class={`flex-col border-[0.5px] border-glass-edge bg-card/90 ${full() ? "gap-2 rounded-[14px] px-3 py-2.5" : "gap-1.5 rounded-[10px] px-2.5 py-2"}`}
          style={{ boxShadow: glassShadow() }}
        >
          <View class="flex-row items-center gap-1.5 min-w-0">
            <View class="flex-none items-center justify-center w-3.5 h-3.5">
              <If
                when={info().phase === "checking" || info().phase === "opening"}
                else={
                  <Icon
                    name={
                      info().tone === "error"
                        ? "triangle-alert"
                        : info().tone === "done"
                          ? "circle-check"
                          : "arrow-up"
                    }
                    size={full() ? 13 : 12}
                    tintColor={toneColor()}
                  />
                }
              >
                <Spinner size={full() ? 13 : 12} tintColor={toneColor()} />
              </If>
            </View>
            <Text
              testID="update-banner-title"
              class={`flex-1 min-w-0 ${full() ? TYPE.workspaceMetadata : TYPE.secondary} font-medium text-foreground`}
              style={uiTypeStyle(full() ? "workspaceMetadata" : "secondary", { fontWeight: 500, numberOfLines: 1 })}
            >
              {titleText()}
            </Text>
            <If when={info().percentText !== null}>
              <Text
                testID="update-banner-percent"
                class={`flex-none ${TYPE.caption} font-medium text-muted-foreground`}
                style={uiTypeStyle("caption", { fontWeight: 500, fontVariant: ["tabular-nums"] })}
              >
                {info().percentText ?? ""}
              </Text>
            </If>
          </View>

          <If when={showProgress()}>
            <View class="flex-col gap-1">
              <View
                testID="update-banner-progress"
                class="h-[3px] w-full overflow-hidden rounded-full bg-inset"
              >
                <View
                  class="h-[3px] rounded-full bg-primary"
                  style={{ width: `${progressPercent()}%` }}
                />
              </View>
              <If when={info().transferText !== null}>
                <Text
                  testID="update-banner-transfer"
                  class={`${TYPE.caption} text-muted-foreground`}
                  style={uiTypeStyle("caption", { fontVariant: ["tabular-nums"] })}
                >
                  {info().transferText ?? ""}
                </Text>
              </If>
            </View>
          </If>

          <If when={hasActions()}>
            <View
              testID="update-banner-actions"
              class="w-full items-center gap-1.5"
              style={{ display: "grid", gridTemplateColumns: actionGridColumns() }}
            >
              <If when={info().canUpdateAndRestart}>
                <BaseButton
                  testID="update-banner-install"
                  accessibilityLabel={
                    info().phase === "downloadFailed"
                      ? t("settings-updates-retry")
                      : t("settings-updates-install-restart")
                  }
                  onPress={() => { updateAndRestart(); }}
                  class={`w-full min-w-0 flex-row items-center justify-center gap-1 rounded-full bg-primary px-1.5 ${MOTION_CLASS.button}`}
                  style={{ height: actionHeight() }}
                >
                  <If
                    when={info().phase === "opening"}
                    else={
                      <Icon
                        name={info().phase === "downloadFailed" ? "refresh-cw" : "arrow-up"}
                        size={actionIconSize()}
                        tintColor={token("primary-foreground")}
                      />
                    }
                  >
                    <Spinner size={actionIconSize()} tintColor={token("primary-foreground")} />
                  </If>
                  <Text
                    class={`${btnTextClass()} font-medium text-primary-foreground`}
                    style={uiTypeStyle(btnTextRole(), { fontWeight: 500, numberOfLines: 1 })}
                  >
                    {info().phase === "downloadFailed"
                      ? t("settings-updates-retry")
                      : t("settings-updates-install-restart")}
                  </Text>
                </BaseButton>
              </If>
              <If when={info().canCancel}>
                <BaseButton
                  testID="update-banner-cancel"
                  accessibilityLabel={t("settings-updates-cancel-download")}
                  onPress={() => { cancelUpdate(); }}
                  class={`w-full min-w-0 flex-row items-center justify-center gap-1 px-1.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
                  style={{ height: actionHeight(), boxShadow: glassShadow() }}
                >
                  <Icon name="close" size={actionIconSize()} tintColor={token("icon")} />
                  <Text class={`${btnTextClass()} text-foreground`} style={uiTypeStyle(btnTextRole(), { numberOfLines: 1 })}>
                    {t("settings-updates-cancel-download")}
                  </Text>
                </BaseButton>
              </If>
              <If when={info().canOpen}>
                <BaseButton
                  testID="update-banner-open"
                  accessibilityLabel={t("settings-updates-open")}
                  onPress={() => { openUpdatePage(); }}
                  class={
                    info().canUpdateAndRestart
                      ? `w-full min-w-0 flex-row items-center justify-center gap-1 px-1.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`
                      : `w-full min-w-0 flex-row items-center justify-center gap-1 rounded-full bg-primary px-1.5 ${MOTION_CLASS.button}`
                  }
                  style={
                    info().canUpdateAndRestart
                      ? { height: actionHeight(), boxShadow: glassShadow() }
                      : { height: actionHeight() }
                  }
                >
                  <Icon
                    name="external-link"
                    size={actionIconSize()}
                    tintColor={token(info().canUpdateAndRestart ? "icon" : "primary-foreground")}
                  />
                  <Text
                    class={
                      info().canUpdateAndRestart
                        ? `${btnTextClass()} text-foreground`
                        : `${btnTextClass()} font-medium text-primary-foreground`
                    }
                    style={uiTypeStyle(btnTextRole(), {
                      fontWeight: info().canUpdateAndRestart ? 400 : 500,
                      numberOfLines: 1,
                    })}
                  >
                    {t("settings-updates-open")}
                  </Text>
                </BaseButton>
              </If>
              <If when={info().canCheck}>
                <BaseButton
                  testID="update-banner-check"
                  accessibilityLabel={t("settings-updates-check")}
                  onPress={() => { checkForUpdates(); }}
                  class={`w-full min-w-0 flex-row items-center justify-center gap-1 px-1.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
                  style={{ height: actionHeight(), boxShadow: glassShadow() }}
                >
                  <Icon name="refresh-cw" size={actionIconSize()} tintColor={token("icon")} />
                  <Text class={`${btnTextClass()} text-foreground`} style={uiTypeStyle(btnTextRole(), { numberOfLines: 1 })}>
                    {t("settings-updates-check")}
                  </Text>
                </BaseButton>
              </If>
              <If when={info().canRemind}>
                <BaseButton
                  testID="update-banner-later"
                  accessibilityLabel={t("settings-updates-later")}
                  onPress={() => { remindLaterUpdate(); }}
                  class={`w-full min-w-0 flex-row items-center justify-center px-1.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
                  style={{ height: actionHeight(), boxShadow: glassShadow() }}
                >
                  <Text class={`${btnTextClass()} text-muted-foreground`} style={uiTypeStyle(btnTextRole(), { numberOfLines: 1 })}>
                    {t("settings-updates-later")}
                  </Text>
                </BaseButton>
              </If>
            </View>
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
      class={isSidebarFullscreen() ? "flex-row items-center gap-1.5" : "flex-row items-center gap-1"}
    >
      <BaseButton
        testID="sidebar-mode-projects"
        selected={mode() === "projects"}
        accessibilityLabel={t("navigator-view-projects")}
        tooltip={sidebarTooltip(() => t("navigator-view-projects"))}
        onPress={() => void dispatch({ type: "SetNavigatorMode", mode: "projects" })}
        class={`flex-row items-center justify-center rounded-full ${
          isSidebarFullscreen() ? "h-[38px] px-4" : "h-[26px] px-2.5"
        } ${MOTION_CLASS.button} ${
          mode() === "projects"
            ? "bg-glass-fill-hover"
            : hovered() === "projects"
              ? "bg-glass-fill"
              : "bg-transparent"
        }`}
        onMouseEnter={() => hovered.set("projects")}
        onMouseLeave={() => hovered.set(null)}
      >
        <Text
          class={`${isSidebarFullscreen() ? TYPE.workspace : TYPE.secondary} ${
            mode() === "projects" ? "font-semibold text-foreground" : "text-muted-foreground"
          }`}
          style={uiTypeStyle(isSidebarFullscreen() ? "workspace" : "secondary", {
            fontWeight: mode() === "projects" ? 600 : 500,
          })}
        >
          {t("navigator-tab-projects")}
        </Text>
      </BaseButton>
      <BaseButton
        testID="sidebar-mode-activity"
        selected={mode() === "activity"}
        accessibilityLabel={t("navigator-view-activity")}
        tooltip={sidebarTooltip(() => t("navigator-view-activity"))}
        onPress={() => void dispatch({ type: "SetNavigatorMode", mode: "activity" })}
        class={`flex-row items-center justify-center rounded-full ${
          isSidebarFullscreen() ? "h-[38px] px-4" : "h-[26px] px-2.5"
        } ${MOTION_CLASS.button} ${
          mode() === "activity"
            ? "bg-glass-fill-hover"
            : hovered() === "activity"
              ? "bg-glass-fill"
              : "bg-transparent"
        }`}
        onMouseEnter={() => hovered.set("activity")}
        onMouseLeave={() => hovered.set(null)}
      >
        <Text
          class={`${isSidebarFullscreen() ? TYPE.workspace : TYPE.secondary} ${
            mode() === "activity" ? "font-semibold text-foreground" : "text-muted-foreground"
          }`}
          style={uiTypeStyle(isSidebarFullscreen() ? "workspace" : "secondary", {
            fontWeight: mode() === "activity" ? 600 : 500,
          })}
        >
          {t("navigator-tab-activity")}
        </Text>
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
            class="absolute flex-row items-center rounded-[10px] border border-primary/45 bg-popover px-2 shadow-md"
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

