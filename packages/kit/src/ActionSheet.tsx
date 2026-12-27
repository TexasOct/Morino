import { safeArea, Scroll, Text, token, View, windowSize, type JSX } from "nsh";
import { Button as BaseButton, Sheet } from "nsh/base";
import { Icon } from "./Icon";
import { isTouchCompact, RESPONSIVE } from "./responsive";
import { glassShadow, MOTION_CLASS, TYPE } from "./tokens";

export interface ActionSheetProps {
  testID?: string;
  open: () => boolean;
  onClose: () => void;
  title: () => string;
  closeLabel?: string;
  footer?: JSX.Element;
  children?: JSX.Element;
}

/**
 * Reusable mobile bottom-to-top action sheet matching the native Model Sheet
 * geometry (`plugins/sessions/src/composer/view/selectors/mobile_sheet.rs`).
 */
export function ActionSheet(props: ActionSheetProps) {
  return (
    <Sheet
      open={props.open()}
      side="bottom"
      closeOnEscape
      closeOnBackdropPress
      closeOnSwipe
      grabber
      grabberClass="w-full pt-2.5 pb-1 items-center justify-center"
      grabberContent={
        <View
          class="rounded-full bg-border"
          style={{
            width: RESPONSIVE.mobileSheetHandleWidth,
            height: RESPONSIVE.mobileSheetHandleHeight,
          }}
        />
      }
      backdropClass="bg-black/40"
      popupClass="flex-col w-full max-h-[82%] rounded-b-none border-t border-border/50 bg-popover shadow-xl overflow-hidden"
      popupStyle={{
        borderTopLeftRadius: RESPONSIVE.mobileSheetRadius,
        borderTopRightRadius: RESPONSIVE.mobileSheetRadius,
      }}
      accessibilityLabel={props.title()}
      onOpenChange={(event) => {
        if (!event.open) props.onClose();
      }}
    >
      <View class="flex-row flex-none items-center justify-between px-4 pt-1 pb-2.5">
        <Text
          class="flex-1 min-w-0 truncate text-foreground"
          style={{ fontSize: 17, lineHeight: 22, fontWeight: 600, numberOfLines: 1 }}
        >
          {props.title()}
        </Text>
        <BaseButton
          accessibilityLabel={props.closeLabel ?? "Close"}
          onPress={props.onClose}
          class={`items-center justify-center rounded-full bg-inset/80 hover:bg-hover flex-none ${MOTION_CLASS.iconButton}`}
          style={{
            width: RESPONSIVE.mobileCloseCircle,
            height: RESPONSIVE.mobileCloseCircle,
          }}
          hitSlop={{ top: 4, right: 4, bottom: 4, left: 4 }}
        >
          <Icon
            name="close"
            size={RESPONSIVE.mobileIconMd}
            tintColor={token("muted-foreground")}
          />
        </BaseButton>
      </View>
      <Scroll
        testID={props.testID}
        class="w-full min-w-0"
        style={{
          flexShrink: 1,
          maxHeight: Math.max(180, Math.round(windowSize().height * 0.62)),
        }}
        scrollbar={false}
        contentClass="px-3.5 pt-1 gap-1.5"
        contentStyle={{
          paddingBottom: props.footer ? 12 : Math.max(20, safeArea().bottom + 12),
        }}
      >
        {props.children}
      </Scroll>
      <If when={Boolean(props.footer)}>
        <View
          class="flex-none border-t border-border/45 px-3.5 pt-2.5"
          style={{ paddingBottom: Math.max(16, safeArea().bottom + 8) }}
        >
          {props.footer}
        </View>
      </If>
    </Sheet>
  );
}

export interface ListRowProps {
  testID?: string;
  title: string;
  subtitle?: string;
  leading?: JSX.Element;
  trailing?: JSX.Element;
  selected?: boolean;
  disabled?: boolean;
  onPress?: () => void;
}

/** Unified responsive selectable row for sheets, popovers, and lists. */
export function ListRow(props: ListRowProps) {
  const compact = () => isTouchCompact();
  return (
    <BaseButton
      testID={props.testID}
      selected={props.selected}
      disabled={props.disabled}
      onPress={props.onPress}
      class={`w-full flex-row items-center ${MOTION_CLASS.row} ${
        compact()
          ? "min-h-[54px] gap-3 rounded-[14px] px-3.5 py-2.5"
          : "min-h-[34px] gap-2.5 rounded-[9px] px-2.5 py-1.5"
      } ${
        props.selected
          ? "bg-selected-row border-[0.5px] border-glass-edge"
          : "hover:bg-foreground/6 active:bg-foreground/10"
      } ${props.disabled ? "opacity-45" : ""}`}
      style={{ boxShadow: props.selected ? glassShadow() : undefined }}
    >
      <If when={Boolean(props.leading)}>
        <View class="flex-none items-center justify-center">{props.leading}</View>
      </If>
      <View class="flex-1 min-w-0 flex-col gap-0.5">
        <Text
          class={`${compact() ? TYPE.ui : TYPE.menu} ${
            props.selected ? "font-semibold text-foreground" : "text-popover-foreground"
          }`}
          style={{ numberOfLines: 1 }}
        >
          {props.title}
        </Text>
        <If when={Boolean(props.subtitle)}>
          <Text
            class={`${compact() ? TYPE.secondary : TYPE.workspaceMetadata} text-muted-foreground`}
            style={{ numberOfLines: 1 }}
          >
            {props.subtitle}
          </Text>
        </If>
      </View>
      <If when={Boolean(props.trailing)}>
        <View class="flex-none flex-row items-center gap-2">{props.trailing}</View>
      </If>
    </BaseButton>
  );
}
