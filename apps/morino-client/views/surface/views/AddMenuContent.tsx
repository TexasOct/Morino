import type { PlacementHint } from "@morino/sdk";
import { MOTION_CLASS, TYPE } from "@morino/kit";
import { computed, Text, View } from "nsh";
import { Button as BaseButton, MenuItem, MenuSeparator } from "nsh/base";
import { dispatch } from "@/host/actions";
import { t, uiTypeStyle } from "@/state";
import { AddMenuItemIcon, type AddMenuIconEntry } from "@/surface/views/AddMenuItemIcon";

export interface AddMenuItem extends AddMenuIconEntry {
  section: string;
  order?: number;
  label: string;
  disabled: boolean;
}

export const ADD_MENU_POPUP_CLASS = `min-w-[216px] max-w-[260px] rounded-[12px] border border-border/70 bg-popover p-[5px] gap-[2px] shadow-lg ${MOTION_CLASS.menuPopup}`;
export const MENU_SEPARATOR_CLASS = "my-[5px] mx-[6px] h-px bg-border/55";

/** Muted non-interactive section heading placed below an inset menu divider. */
export function MenuSectionHeader(props: { label: string }) {
  return (
    <View class="px-[9px] pt-[4px] pb-[4px]">
      <Text
        class={`${TYPE.secondary} font-medium text-muted-foreground`}
        style={uiTypeStyle("secondary", { fontWeight: 500, numberOfLines: 1 })}
      >
        {props.label}
      </Text>
    </View>
  );
}

/** Shared grouped add-menu items used by `+ 添加`, top-strip `+`, and empty-pane `+ 新建面板`. */
export function AddMenuContent(props: {
  entries: () => readonly AddMenuItem[];
  placement: PlacementHint;
  testIdPrefix: string;
  disabled?: () => boolean;
}) {
  const primary = computed(() => props.entries().filter((item) => item.section === "primary"));
  const profiles = computed(() =>
    props.entries().filter(
      (item) => item.section === "profile" && !(item.id === "terminal-profiles" && item.disabled),
    ),
  );
  const agents = computed(() => props.entries().filter((item) => item.section === "agent"));

  const renderItem = (item: () => AddMenuItem) => (
    <MenuItem
      testID={`${props.testIdPrefix}-${item().id}`}
      disabled={Boolean(props.disabled?.()) || item().disabled}
      onSelect={() => void dispatch({
        type: "InvokeAddMenu",
        kind: item().panelKind,
        id: item().id,
        placement: props.placement,
      })}
      class={`h-[30px] flex-row items-center gap-2 rounded-[7px] px-2.5 hover:bg-foreground/6 focus:bg-foreground/6 ${MOTION_CLASS.row}`}
    >
      <AddMenuItemIcon entry={item()} size={14} />
      <Text
        class={`flex-1 min-w-0 truncate ${TYPE.menu} text-popover-foreground`}
        style={uiTypeStyle("menu", { numberOfLines: 1 })}
      >
        {item().label}
      </Text>
    </MenuItem>
  );

  return (
    <>
      <Each of={primary()} key={(item) => item.id}>{(item) => renderItem(item)}</Each>
      <If when={profiles().length > 0}>
        <MenuSeparator class={MENU_SEPARATOR_CLASS} />
        <MenuSectionHeader label={t("shell-terminal-profiles")} />
        <Each of={profiles()} key={(item) => item.id}>{(item) => renderItem(item)}</Each>
      </If>
      <If when={agents().length > 0}>
        <MenuSeparator class={MENU_SEPARATOR_CLASS} />
        <MenuSectionHeader label={t("shell-terminal-agents")} />
        <Each of={agents()} key={(item) => item.id}>{(item) => renderItem(item)}</Each>
      </If>
    </>
  );
}

/** Mobile bottom-sheet variant of the shared grouped add-menu items. */
export function AddMenuSheetContent(props: {
  entries: () => readonly AddMenuItem[];
  placement: PlacementHint;
  testIdPrefix: string;
  disabled?: () => boolean;
  onSelect?: () => void;
}) {
  const primary = computed(() => props.entries().filter((item) => item.section === "primary"));
  const profiles = computed(() =>
    props.entries().filter(
      (item) => item.section === "profile" && !(item.id === "terminal-profiles" && item.disabled),
    ),
  );
  const agents = computed(() => props.entries().filter((item) => item.section === "agent"));

  const renderItem = (item: () => AddMenuItem) => (
    <BaseButton
      testID={`${props.testIdPrefix}-${item().id}`}
      disabled={Boolean(props.disabled?.()) || item().disabled}
      onPress={() => {
        props.onSelect?.();
        void dispatch({
          type: "InvokeAddMenu",
          kind: item().panelKind,
          id: item().id,
          placement: props.placement,
        });
      }}
      class={`min-h-[48px] w-full flex-row items-center gap-3 rounded-[12px] px-3.5 py-2.5 hover:bg-foreground/6 active:bg-foreground/10 ${MOTION_CLASS.row}`}
    >
      <AddMenuItemIcon entry={item()} size={17} />
      <Text
        class={`flex-1 min-w-0 truncate ${TYPE.ui} text-popover-foreground`}
        style={uiTypeStyle("ui", { numberOfLines: 1 })}
      >
        {item().label}
      </Text>
    </BaseButton>
  );

  return (
    <View class="flex-col gap-1">
      <Each of={primary()} key={(item) => item.id}>{(item) => renderItem(item)}</Each>
      <If when={profiles().length > 0}>
        <View class="my-1.5 mx-2 h-px bg-border/45" />
        <MenuSectionHeader label={t("shell-terminal-profiles")} />
        <Each of={profiles()} key={(item) => item.id}>{(item) => renderItem(item)}</Each>
      </If>
      <If when={agents().length > 0}>
        <View class="my-1.5 mx-2 h-px bg-border/45" />
        <MenuSectionHeader label={t("shell-terminal-agents")} />
        <Each of={agents()} key={(item) => item.id}>{(item) => renderItem(item)}</Each>
      </If>
    </View>
  );
}
