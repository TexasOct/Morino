import {
  AgentIcon,
  glassOverlayStyle,
  glassPopupMacos,
  Icon,
  ICON_SIZE,
  IconButton,
  isTouchCompact,
  MENU_CLASS,
  menuPopupClass,
  MOTION_CLASS,
  StatusDot,
  TYPE,
  type StatusTone,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Text, token, View } from "nsh";
import { Button as BaseButton, ContextMenu, MenuItem } from "nsh/base";
import { trCommon, trSession } from "../state/i18n";
import {
  dispatchSessionCommand,
  openSessionRename,
  useWorkspaceSessionsSnapshot,
} from "../state/store";
import type { SidebarSessionDto } from "../state/types";

function panelResourceKey(row: SidebarSessionDto): string {
  return row.resourceKey.startsWith("session:") ? row.resourceKey : `session:${row.resourceKey}`;
}

function SessionRowItem(props: {
  row: () => SidebarSessionDto;
  connected: () => boolean;
  host: HostContext;
}) {
  const statusTone = (): StatusTone => props.row().statusLight;
  const findExisting = () => {
    const r = props.row();
    const targetKey = panelResourceKey(r);
    return props.host.surface
      .snapshot()
      .panels.find((p) => p.resourceKey === targetKey || p.resourceKey === r.resourceKey || p.id === targetKey);
  };
  const isSelected = () => {
    const active = props.host.surface.snapshot().activePanelId;
    if (!active) return false;
    const existing = findExisting();
    const targetKey = panelResourceKey(props.row());
    return active === existing?.id || active === targetKey || active === props.row().resourceKey;
  };

  const focusSession = () => {
    const r = props.row();
    const existing = findExisting();
    if (existing) {
      props.host.surface.activatePanel(existing.id);
      return;
    }
    const targetKey = panelResourceKey(r);
    if (props.connected()) {
      dispatchSessionCommand(
        { type: "focusSession", sessionKeyJson: r.sessionKeyJson },
        props.host,
      );
    }
    void props.host.actions.dispatch({
      type: "OpenPanel",
      kind: "session",
      resource: targetKey,
      placement: "reuseOrActive",
    });
  };

  return (
    <ContextMenu
      disabled={!props.row().canRename}
      popupClass={menuPopupClass("min-w-[168px]")}
      popupStyle={glassOverlayStyle("menu")}
      popupMacos={glassPopupMacos()}
      popupStartingClass={MOTION_CLASS.menuStartingDown}
      popupEndingClass={MOTION_CLASS.menuEndingDown}
      trigger={
        <BaseButton
          testID={`sessions-sidebar-row-${props.row().resourceKey}`}
          selected={isSelected()}
          accessibilityLabel={props.row().title}
          onPress={focusSession}
          class={`group/session-row w-full flex-row items-center border-[0.5px] transition-colors duration-[130ms] ease-out motion-reduce:transition-none ${
            isTouchCompact()
              ? "min-h-[44px] rounded-[12px] px-3 py-2 gap-2"
              : "min-h-[34px] rounded-[9px] px-2 py-1 gap-1.5"
          } ${MOTION_CLASS.row} ${
            isSelected()
              ? "border-glass-edge bg-selected-row shadow-sm"
              : "border-transparent hover:bg-glass-fill"
          }`}
        >
          <View
            testID="sidebar-row-status-slot"
            class="w-[16px] h-[16px] flex-none items-center justify-center"
          >
            <If when={statusTone() !== "idle"}>
              <StatusDot
                tone={statusTone()}
                size={6}
                pulse={statusTone() === "running"}
              />
            </If>
          </View>
          <View
            testID="sidebar-row-icon-slot"
            class="w-[16px] h-[16px] flex-none items-center justify-center"
          >
            <If
              when={Boolean(props.row().agentMarkKey)}
              else={
                <Icon
                  name="message-square"
                  size={ICON_SIZE.sm()}
                  tintColor={token("icon-active")}
                  class={
                    isSelected()
                      ? "opacity-100"
                      : "opacity-60 group-hover/session-row:opacity-100 transition-opacity duration-[130ms] ease-out motion-reduce:transition-none"
                  }
                />
              }
            >
              <AgentIcon name={props.row().agentMarkKey ?? ""} size={15} />
            </If>
          </View>
          <Text
            class={`min-w-0 flex-1 truncate ${
              isTouchCompact() ? TYPE.mobileUi : TYPE.workspace
            } ${isSelected() ? "font-medium text-foreground" : "text-foreground"}`}
            style={{ numberOfLines: 1 }}
          >
            {props.row().title || trSession("sessions-untitled", undefined, props.host)}
          </Text>
          <If when={props.row().attention}>
            <Icon name="alert-circle" size={ICON_SIZE.xs()} tintColor={token("status-warning")} />
          </If>
        </BaseButton>
      }
    >
      <MenuItem
        disabled={!props.row().canRename}
        class={MENU_CLASS.item}
        onSelect={() => {
          openSessionRename(props.row().sessionKeyJson, props.row().title, props.host);
        }}
      >
        <Icon name="pencil" size={14} tintColor={token("icon-active")} />
        <Text class={`${TYPE.menu} text-popover-foreground`}>
          {trCommon(props.host, "navigator-rename-open", "Rename")}
        </Text>
      </MenuItem>
    </ContextMenu>
  );
}

/** Current-workspace session list rendered inside the shell sidebar. */
export function SessionSidebarSection(props: { host: HostContext }) {
  const ws = useWorkspaceSessionsSnapshot();

  return (
    <View
      testID="sessions-sidebar-section"
      class="w-full flex-col gap-1 pt-2"
    >
      <View class="flex-row items-center justify-between px-2 py-0.5">
        <Text class={`${TYPE.workspaceMetadata} font-medium text-muted-foreground`}>
          {trCommon(props.host, "navigator-current-workspace-sessions", "Current workspace")}
        </Text>
        <IconButton
          testID="sessions-sidebar-create"
          icon="plus"
          label={trSession("shell-create-session", undefined, props.host)}
          size="sm"
          tone="muted"
          disabled={ws().createDisabled}
          onPress={() => {
            dispatchSessionCommand({ type: "createSession" }, props.host);
          }}
        />
      </View>

      <Each of={ws().sessions} key={(row) => row.sessionKeyJson}>
        {(row) => <SessionRowItem row={row} connected={() => ws().connected} host={props.host} />}
      </Each>
    </View>
  );
}
