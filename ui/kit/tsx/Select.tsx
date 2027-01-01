import { Icon } from "morino-ui-kit/native";
import {
  GLASS_CLASS,
  glassOverlayStyle,
  glassPopupMacos,
  glassShadow,
  isTouchCompact,
  MENU_CLASS,
  menuPopupClass,
  MOTION_CLASS,
  TYPE,
} from "./tokens";
import { type StyleProp, Text, token, View, type ViewStyle } from "nsh";
import { Select as BaseSelect, type SelectItem } from "nsh/base";

/** Styled dropdown select wrapping `nsh/base`'s `Select`. */
export function Select(props: {
  items: SelectItem[];
  value: string;
  placeholder?: string;
  accessibilityLabel?: string;
  testID?: string;
  disabled?: boolean;
  searchable?: boolean;
  searchPlaceholder?: string;
  size?: "default" | "sm";
  variant?: "default" | "pill";
  triggerClass?: string;
  class?: string;
  style?: StyleProp<ViewStyle>;
  onChange: (value: string) => void;
}) {
  const selectedTitle = () =>
    props.items.find((item) => item.value === props.value)?.title ??
    props.placeholder ??
    "Select";
  const isPill = () => props.variant === "pill" || props.size === "sm";

  return (
    <BaseSelect
      testID={props.testID}
      items={props.items}
      value={props.value}
      placeholder={props.placeholder}
      accessibilityLabel={props.accessibilityLabel}
      disabled={props.disabled}
      searchable={props.searchable}
      searchPlaceholder={props.searchPlaceholder}
      cover={false}
      offset={6}
      style={props.style}
      class={`group ${props.class ?? ""}`}
      onChange={(e) => {
        if (e.value !== null) props.onChange(e.value);
      }}
      popupClass={
        isTouchCompact()
          ? `w-full rounded-t-[24px] rounded-b-none pt-3 px-4 pb-5 ${MOTION_CLASS.selectPopup}`
          : menuPopupClass(isPill() ? "min-w-[168px]" : "min-w-[180px]")
      }
      popupStyle={glassOverlayStyle(isTouchCompact() ? "sheet" : "menu")}
      popupMacos={isTouchCompact() ? undefined : glassPopupMacos()}
      popupStartingClass={MOTION_CLASS.selectStarting}
      popupEndingClass={MOTION_CLASS.selectEnding}
      searchClass={
        isTouchCompact()
          ? "min-h-[44px] w-full rounded-[12px] border-[0.5px] border-glass-edge bg-glass-fill px-3 mb-1 text-[16px] leading-[22px] text-foreground placeholder:text-muted-foreground outline-none focus:border-border/80 focus:bg-glass-fill-hover"
          : MENU_CLASS.search
      }
      listClass={isTouchCompact() ? "gap-[4px] max-h-[360px]" : `${MENU_CLASS.list} max-h-[260px]`}
      itemClass={
        isTouchCompact()
          ? `group min-h-[44px] rounded-[12px] px-3 py-2.5 ${TYPE.mobileUi} text-popover-foreground transition-colors duration-[110ms] ease-out motion-reduce:transition-none hover:bg-glass-fill-hover focus:bg-glass-fill-hover selected:bg-selected-row selected:text-foreground selected:font-medium`
          : `group rounded-[8px] px-2.5 py-[6.5px] ${TYPE.pickerOption} text-popover-foreground transition-colors duration-[110ms] ease-out motion-reduce:transition-none hover:bg-glass-fill-hover focus:bg-glass-fill-hover selected:bg-selected-row selected:text-foreground selected:font-medium`
      }
      renderItem={(item) => (
        <View class="flex-row items-center gap-2 w-full">
          <Text
            class={`flex-1 min-w-0 truncate ${isTouchCompact() ? TYPE.mobileUi : TYPE.pickerOption} text-popover-foreground group-selected:text-foreground group-selected:font-medium`}
            style={{ numberOfLines: 1 }}
          >
            {item.title}
          </Text>
          <View class="flex-none opacity-0 group-selected:opacity-100">
            <Icon
              name="check"
              size={isTouchCompact() ? 16 : 14}
              tintColor={token("primary")}
            />
          </View>
        </View>
      )}
      trigger={
        <View
          class={
            props.triggerClass ??
            (isPill()
              ? `h-[28px] min-w-[116px] max-w-[180px] flex-row items-center justify-between gap-1.5 px-2.5 ${GLASS_CLASS.pill} focus-visible:outline-2 focus-visible:outline-ring group-disabled:opacity-45`
              : "h-8 min-w-[168px] flex-row items-center justify-between gap-2 rounded-(--radius) border border-input bg-composer px-2.5 hover:bg-hover focus-visible:outline-2 focus-visible:outline-ring group-disabled:opacity-45")
          }
          style={isPill() ? { boxShadow: glassShadow() } : undefined}
        >
          <Text
            class={`${isPill() ? TYPE.secondary : TYPE.bodySmall} text-foreground truncate`}
            style={{ numberOfLines: 1 }}
          >
            {selectedTitle()}
          </Text>
          <Icon
            name="chevron-down"
            size={isPill() ? 12 : 14}
            tintColor={token("icon")}
          />
        </View>
      }
    />
  );
}
