import { TYPE } from "@morino/kit";
import type { JSX } from "nsh";
import type { PanelInstance, PanelRenderContext, TabMenuEntry } from "@morino/sdk";
import { glassOverlayStyle, glassPopupMacos, Icon, LAYOUT, MENU_CLASS, menuPopupClass, MOTION_CLASS, StatusDot, type IconName, type StatusTone } from "@morino/kit";
import { computed, signal, Text, token, View } from "nsh";
import { Button as BaseButton, ContextMenu, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { CorePanelHeaderBadge, CorePanelHeaderLeading, CorePanelInlineEditor, CorePanelLeading } from "morino-client/native";
import { getPanelContribution, getPanelSpec, renderPluginHeaderBadge, renderPluginHeaderLeading } from "@/plugins/registry";
import { activeWorkspace, isCompactLayout, t, uiTypeStyle } from "@/state";
import { dispatch } from "@/host/actions";
import { collectLeaves, findLeaf } from "@/surface/model";
import { findStageForLeaf } from "@/surface/stages";
import {
  getFocusedLeafId,
  getOpenPanels,
  getStages,
  getTilingRoot,
  invokeRustTabMenuEntry,
  isStageNarrowFolded,
  readRustTabMenuEntries,
} from "@/surface/store";
import { tabGesture } from "@/surface/drag/tabGesture";
import { createGuardedMenuOpen, isSurfaceBlocked } from "@/surface/guards/gates";
import { asIconName } from "@morino/kit";

export function PaneHeader(props: {
  panel: PanelInstance;
  leafId: string;
  ctx: PanelRenderContext;
  multiLeaf: boolean;
}) {
  const spec = () => getPanelSpec(props.panel.kind);
  const panelKind = props.panel.kind;
  const identityHidden = () =>
    getPanelContribution(panelKind)?.hideHeaderIdentity === true;
  const leadingExpands = () =>
    getPanelContribution(panelKind)?.headerLeadingExpands === true;
  const pluginHeaderLeading = renderPluginHeaderLeading(panelKind, props.ctx);
  const pluginHeaderBadge = renderPluginHeaderBadge(panelKind, props.ctx);
  const tabHovered = signal(false);
  const splitHovered = signal(false);
  const narrowHovered = signal(false);
  const closeHovered = signal(false);
  const splitMenu = createGuardedMenuOpen();
  const narrowMenu = createGuardedMenuOpen();
  const ws = () => activeWorkspace();
  const compact = () => isCompactLayout();
  const blocked = () => compact() || isSurfaceBlocked() || inlineEditorActive();
  const tabDrag = tabGesture(() => props.panel.id, {
    source: "tab",
    disabled: blocked,
  });
  const headerDrag = tabGesture(() => props.panel.id, {
    source: "header",
    disabled: blocked,
  });
  const isQuiet = () => spec()?.headerDivider === "none";
  const icon = () => asIconName(props.panel.icon || spec()?.icon || "stack");
  const statusTone = (): StatusTone => {
    switch (props.panel.status) {
      case "running": return "running";
      case "done": return "done";
      case "error": return "error";
      default: return "idle";
    }
  };
  const paneCount = () => {
    const stage = findStageForLeaf(getStages(), props.leafId);
    return stage ? collectLeaves(stage.stage.root).length : 1;
  };
  const isMaximized = () => {
    const stage = findStageForLeaf(getStages(), props.leafId);
    return stage?.stage.maximizedLeafId === props.leafId;
  };
  const leafTabs = () => findLeaf(getTilingRoot(), props.leafId)?.tabIds ?? [];
  const tabMenuEntries = computed<readonly TabMenuEntry[]>(
    () => getPanelContribution(props.panel.kind)?.tabMenuEntries?.(props.ctx) ?? [],
  );
  const inlineEditor = computed(() =>
    getPanelContribution(props.panel.kind)?.tabInlineEditor?.(props.ctx) ?? null,
  );
  const inlineEditorActive = () => {
    if (props.panel.nativeChrome && props.panel.inlineEditorActive) return true;
    const editor = inlineEditor();
    if (!editor) return false;
    return typeof editor.active === "function" ? editor.active() : editor.active;
  };
  const headerVisible = () =>
    !(compact() && getPanelContribution(props.panel.kind)?.hideCompactHeader?.(props.ctx) === true);
  const switchLeaves = computed(() => {
    const found = findStageForLeaf(getStages(), props.leafId);
    if (!found || !isStageNarrowFolded(found.stage.id)) return [];
    const leaves = collectLeaves(found.stage.root);
    return leaves.length > 1 ? leaves : [];
  });
  const leafTitle = (leafId: string) => {
    const found = findStageForLeaf(getStages(), props.leafId);
    const leaf = found ? findLeaf(found.stage.root, leafId) : null;
    const panel = getOpenPanels().find((entry) => entry.id === leaf?.activeTabId);
    return panel?.title ?? "Pane";
  };

  return (
    <If when={headerVisible()}>
      <View
        testID="pane-header"
        class="relative flex-row items-center justify-between gap-1"
        style={{ height: compact() ? 42 : LAYOUT.paneHeaderHeight }}
      >
        <If when={!isQuiet()}>
          <View class="absolute left-0 right-0 bottom-0 h-px bg-border/65" />
        </If>
        <View
          class={`flex-1 flex-row items-center justify-between gap-1 min-w-0 h-full ${
            compact() ? "px-4" : "pl-2.5 pr-2"
          }`}
          style={{ opacity: paneCount() > 1 && !props.ctx.active() ? 0.68 : 1 }}
        >
        <View class={compact() || leadingExpands() ? "flex-1 flex-row items-center gap-1 min-w-0" : "flex-row items-center gap-1 min-w-0 shrink"}>
          <If
            when={inlineEditorActive()}
            else={
          <ContextMenu
            disabled={isSurfaceBlocked() || inlineEditorActive()}
            trigger={
              <View
                {...tabDrag}
                testID="pane-tab"
                accessibilityLabel={props.panel.title}
                accessibilityState={{ selected: props.ctx.active() }}
                class={`flex-row items-center overflow-hidden rounded-full ${MOTION_CLASS.row} ${
                  compact()
                    ? identityHidden()
                      ? "h-[34px] flex-none px-0"
                      : "h-[34px] flex-1 min-w-0 max-w-full px-0 gap-1.5"
                    : identityHidden()
                      ? "h-[30px] shrink px-1.5"
                      : "h-[30px] min-w-[80px] shrink max-w-[290px] px-2.5 gap-1"
                } ${!props.ctx.active() && tabHovered() && !identityHidden() ? "bg-foreground/5" : ""}`}
                onMouseEnter={() => tabHovered.set(true)}
                onMouseLeave={() => tabHovered.set(false)}
                onPress={() => {
                  if (!isSurfaceBlocked()) void dispatch({ type: "FocusPanel", resource: props.panel.id });
                }}
              >
                <View
                  class="flex-none"
                  style={{ display: compact() ? "none" : "flex", opacity: tabHovered() ? 0.9 : 0.45 }}
                >
                  <Icon name={asIconName("grip-vertical")} size={12} tintColor={token("icon")} />
                </View>
                <If when={!identityHidden()}>
                  <If
                    when={props.panel.nativeChrome}
                    else={
                      <>
                        <Icon
                          name={icon()}
                          size={compact() ? 16 : 14}
                          tintColor={token(props.ctx.active() || tabHovered() ? "icon-active" : "icon")}
                        />
                        <If when={props.panel.status !== "idle"}>
                          <StatusDot tone={statusTone()} size={6} />
                        </If>
                      </>
                    }
                  >
                    <View
                      class={`flex-row items-center ${props.ctx.active() || tabHovered() ? "text-icon-active" : "text-icon"}`}
                    >
                      <CorePanelLeading panelId={props.panel.id} />
                    </View>
                  </If>
                  <Text
                    class={`min-w-0 flex-1 truncate ${compact() ? "text-[15px] leading-[20px] font-semibold" : TYPE.secondary} ${props.ctx.active() || tabHovered() ? "text-foreground" : "text-muted-foreground"}`}
                    style={{
                      numberOfLines: 1,
                      lineHeight: compact() ? 20 : 16,
                      fontWeight: compact() ? 600 : props.ctx.active() ? 500 : 400,
                      textOverflow: "ellipsis",
                    }}
                  >
                    {props.panel.title}
                  </Text>
                </If>
              </View>
            }
            popupClass={menuPopupClass("min-w-[176px]")}
            popupStyle={glassOverlayStyle("menu")}
            popupMacos={glassPopupMacos()}
            popupStartingClass={MOTION_CLASS.menuStartingDown}
            popupEndingClass={MOTION_CLASS.menuEndingDown}
          >
            <MenuItem
              testID="tab-menu-close"
              disabled={isSurfaceBlocked()}
              onSelect={() => void dispatch({ type: "ClosePanel", resource: props.panel.id })}
              class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
            >
              <Icon name="close" size={13} tintColor={token("icon")} />
              <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-close-tab")}</Text>
            </MenuItem>
            <MenuItem
              testID="tab-menu-close-others"
              disabled={isSurfaceBlocked() || leafTabs().length <= 1}
              onSelect={() => void dispatch({ type: "CloseOtherPanels", resource: props.panel.id })}
              class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
            >
              <Icon name="circle-x" size={13} tintColor={token("icon")} />
              <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-close-other-tabs")}</Text>
            </MenuItem>
            <Each of={readRustTabMenuEntries(props.panel.id)} key={(entry) => entry.id}>
              {(entry) => (
                <MenuItem
                  testID={`tab-menu-rust-${entry().id}`}
                  disabled={isSurfaceBlocked() || entry().disabled}
                  onSelect={() => {
                    if (entry().id === "rename") {
                      void dispatch({ type: "FocusPanel", resource: props.panel.id });
                    }
                    invokeRustTabMenuEntry(props.panel.id, entry().id);
                  }}
                  class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
                >
                  <Icon
                    name={asIconName(entry().icon)}
                    size={13}
                    tintColor={token("icon")}
                  />
                  <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{entry().label}</Text>
                </MenuItem>
              )}
            </Each>
            <Each of={tabMenuEntries()} key={(entry) => entry.id}>
              {(entry) => (
                <MenuItem
                  testID={`tab-menu-${entry().id}`}
                  disabled={isSurfaceBlocked() || (entry().disabled?.() ?? false)}
                  onSelect={() => entry().onSelect(props.ctx)}
                  class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
                >
                  <Icon
                    name={asIconName(entry().icon)}
                    size={13}
                    tintColor={token("icon")}
                  />
                  <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{entry().label}</Text>
                </MenuItem>
              )}
            </Each>
            <MenuSeparator class={MENU_CLASS.separator} />
            <MenuItem
              testID="tab-menu-split-horizontal"
              disabled={isSurfaceBlocked()}
              onSelect={() => void dispatch({ type: "SplitLeaf", leaf: props.leafId, axis: "horizontal" })}
              class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
            >
              <Icon name="columns-2" size={13} tintColor={token("icon")} />
              <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-split-horizontal")}</Text>
            </MenuItem>
            <MenuItem
              testID="tab-menu-split-vertical"
              disabled={isSurfaceBlocked()}
              onSelect={() => void dispatch({ type: "SplitLeaf", leaf: props.leafId, axis: "vertical" })}
              class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
            >
              <Icon name="rows-2" size={13} tintColor={token("icon")} />
              <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-split-vertical")}</Text>
            </MenuItem>
            <MenuItem
              testID="tab-menu-detach"
              disabled={isSurfaceBlocked() || paneCount() <= 1}
              onSelect={() => void dispatch({ type: "DetachLeafToStage", leaf: props.leafId })}
              class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
            >
              <Icon name="external-link" size={13} tintColor={token("icon")} />
              <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-detach-pane")}</Text>
            </MenuItem>
          </ContextMenu>
            }
          >
            <View
              testID="tab-inline-rename"
              class={`h-[30px] flex-row items-center gap-1 min-w-[172px] max-w-[260px] rounded-full px-2.5 ${
                props.ctx.active() ? "bg-foreground/10" : "bg-foreground/5"
              }`}
            >
              {inlineEditor() ? (
                inlineEditor()!.render(props.ctx)
              ) : (
                <CorePanelInlineEditor panelId={props.panel.id} />
              )}
            </View>
          </If>
          <CorePanelHeaderLeading panelId={props.panel.id} />
          {pluginHeaderLeading}
        </View>

        <If when={!compact()}>
          <View
            {...headerDrag}
            testID="pane-header-drag-zone"
            class={leadingExpands() ? "flex-none w-4 h-full" : "flex-1 min-w-[16px] h-full"}
          />
        </If>

        <View class="flex-row items-center gap-1 min-w-0 shrink">
          <CorePanelHeaderBadge panelId={props.panel.id} />
          {pluginHeaderBadge}
          <If when={!compact()}>
            <Menu
              open={splitMenu.open()}
              onOpenChange={splitMenu.onOpenChange}
              trigger={
                <View
                  testID="pane-split-menu"
                  style={{ pointerEvents: isSurfaceBlocked() ? "none" : "auto", opacity: isSurfaceBlocked() ? 0.45 : 1 }}
                  accessibilityLabel={t("workspace-panel-options")}
                  class={`h-[28px] w-[28px] items-center justify-center rounded-full ${splitHovered() ? "bg-foreground/7" : ""} ${MOTION_CLASS.iconButton}`}
                  onMouseEnter={() => splitHovered.set(true)}
                  onMouseLeave={() => splitHovered.set(false)}
                >
                  <Icon name="columns-2" size={14} tintColor={token(splitHovered() ? "icon-active" : "icon")} />
                </View>
              }
              popupClass={menuPopupClass("min-w-[176px]")}
              popupStyle={glassOverlayStyle("menu")}
              popupMacos={glassPopupMacos()}
              popupStartingClass={MOTION_CLASS.menuStartingDown}
              popupEndingClass={MOTION_CLASS.menuEndingDown}
            >
              <MenuItem
                testID="pane-menu-split-horizontal"
                onSelect={() => void dispatch({ type: "SplitLeaf", leaf: props.leafId, axis: "horizontal" })}
                class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
              >
                <Icon name="columns-2" size={16} tintColor={token("icon")} />
                <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-split-horizontal")}</Text>
              </MenuItem>
              <MenuItem
                testID="pane-menu-split-vertical"
                onSelect={() => void dispatch({ type: "SplitLeaf", leaf: props.leafId, axis: "vertical" })}
                class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
              >
                <Icon name="rows-2" size={13} tintColor={token("icon")} />
                <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-split-vertical")}</Text>
              </MenuItem>
              <MenuItem
                testID="pane-menu-toggle-maximize"
                disabled={isSurfaceBlocked() || (paneCount() <= 1 && !isMaximized())}
                onSelect={() => void dispatch({ type: "ToggleMaximizeLeaf", leaf: props.leafId })}
                class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
              >
                <Icon
                  name={isMaximized() ? "minimize" : "maximize"}
                  size={13}
                  tintColor={token("icon")}
                />
                <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>
                  {t(isMaximized() ? "workspace-zoom-out" : "workspace-zoom-in")}
                </Text>
              </MenuItem>
              <MenuItem
                testID="pane-menu-equalize"
                disabled={isSurfaceBlocked() || paneCount() <= 1}
                onSelect={() => {
                  void (async () => {
                    const stage = findStageForLeaf(getStages(), props.leafId);
                    if (stage) await dispatch({ type: "ActivateStage", stage: stage.stage.id });
                    await dispatch({ type: "EqualizeSplits" });
                  })();
                }}
                class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
              >
                <Icon name="layout-dashboard" size={13} tintColor={token("icon")} />
                <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-equalize-splits")}</Text>
              </MenuItem>
              <MenuItem
                testID="pane-menu-detach"
                disabled={isSurfaceBlocked() || paneCount() <= 1 || leafTabs().length === 0}
                onSelect={() => void dispatch({ type: "DetachLeafToStage", leaf: props.leafId })}
                class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
              >
                <Icon name="external-link" size={13} tintColor={token("icon")} />
                <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-detach-pane")}</Text>
              </MenuItem>
              <MenuSeparator class={MENU_CLASS.separator} />
              <MenuItem
                testID="pane-menu-close-others"
                disabled={isSurfaceBlocked() || leafTabs().length <= 1}
                onSelect={() => void dispatch({ type: "CloseOtherPanels", resource: props.panel.id })}
                class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
              >
                <Icon name="circle-x" size={13} tintColor={token("icon")} />
                <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-close-other-tabs")}</Text>
              </MenuItem>
              <MenuItem
                testID="pane-menu-close-leaf"
                disabled={isSurfaceBlocked()}
                onSelect={() => void dispatch({ type: "CloseLeaf", leaf: props.leafId })}
                class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
              >
                <Icon name="close" size={13} tintColor={token("icon")} />
                <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-close-pane")}</Text>
              </MenuItem>
            </Menu>
          </If>
          <If when={switchLeaves().length > 0}>
            <Menu
              open={narrowMenu.open()}
              onOpenChange={narrowMenu.onOpenChange}
              trigger={
                <View
                  testID="pane-narrow-switcher"
                  style={{ pointerEvents: isSurfaceBlocked() ? "none" : "auto", opacity: isSurfaceBlocked() ? 0.45 : 1 }}
                  accessibilityLabel={t("workspace-switch-pane")}
                  class={`h-[28px] w-[28px] items-center justify-center rounded-full ${narrowHovered() ? "bg-foreground/7" : ""} ${MOTION_CLASS.iconButton}`}
                  onMouseEnter={() => narrowHovered.set(true)}
                  onMouseLeave={() => narrowHovered.set(false)}
                >
                  <Icon name="columns-2" size={14} tintColor={token(narrowHovered() ? "icon-active" : "icon")} />
                </View>
              }
              popupClass={menuPopupClass("min-w-[168px]")}
              popupStyle={glassOverlayStyle("menu")}
              popupMacos={glassPopupMacos()}
              popupStartingClass={MOTION_CLASS.menuStartingDown}
              popupEndingClass={MOTION_CLASS.menuEndingDown}
            >
              <Each of={switchLeaves()} key={(leaf) => leaf.id}>
                {(leaf) => (
                  <MenuItem
                    testID={`pane-switch-${leaf().id}`}
                    disabled={isSurfaceBlocked()}
                    checked={getFocusedLeafId() === leaf().id}
                    onSelect={() => void dispatch({ type: "FocusLeaf", leaf: leaf().id })}
                    class={`flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] ${
                      getFocusedLeafId() === leaf().id
                        ? "bg-selected-row"
                        : "hover:bg-glass-fill-hover focus:bg-glass-fill-hover"
                    }`}
                  >
                    <Icon
                      name={getFocusedLeafId() === leaf().id ? "check" : "columns-2"}
                      size={13}
                      tintColor={token(getFocusedLeafId() === leaf().id ? "primary" : "icon")}
                    />
                    <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{leafTitle(leaf().id)}</Text>
                  </MenuItem>
                )}
              </Each>
            </Menu>
          </If>
          <If when={!compact()}>
            <BaseButton
              testID={`pane-close-${props.panel.id}`}
              accessibilityLabel={t("workspace-close-pane")}
              disabled={isSurfaceBlocked()}
              onPress={() => void dispatch({ type: "CloseLeaf", leaf: props.leafId })}
              class={`h-[28px] w-[28px] items-center justify-center rounded-full ${closeHovered() ? "bg-foreground/7" : ""} ${MOTION_CLASS.iconButton}`}
              onMouseEnter={() => closeHovered.set(true)}
              onMouseLeave={() => closeHovered.set(false)}
            >
              <Icon name="close" size={14} tintColor={token(closeHovered() ? "icon-active" : "icon")} />
            </BaseButton>
          </If>
        </View>
        </View>
      </View>
    </If>
  );
}
