import { TYPE } from "./tokens";
import { type StyleProp, Text, token, View, type ViewStyle } from "nsh";
import { Select as BaseSelect, type SelectItem } from "nsh/base";
import { Icon } from "./Icon";
import { MOTION_CLASS } from "./tokens";

/** Styled dropdown select wrapping `nsh/base`'s `Select`. */
export function Select(props: {
  items: SelectItem[];
  value: string;
  placeholder?: string;
  accessibilityLabel?: string;
  testID?: string;
  disabled?: boolean;
  class?: string;
  style?: StyleProp<ViewStyle>;
  onChange: (value: string) => void;
}) {
  const selectedTitle = () =>
    props.items.find((item) => item.value === props.value)?.title ??
    props.placeholder ??
    "Select";

  return (
    <BaseSelect
      testID={props.testID}
      items={props.items}
      value={props.value}
      placeholder={props.placeholder}
      accessibilityLabel={props.accessibilityLabel}
      disabled={props.disabled}
      style={props.style}
      class={`group ${props.class ?? ""}`}
      onChange={(e) => {
        if (e.value !== null) props.onChange(e.value);
      }}
      popupClass={`min-w-[180px] rounded-[10px] border border-border bg-popover p-1 shadow-md ${MOTION_CLASS.selectPopup}`}
      popupStartingClass={MOTION_CLASS.selectStarting}
      popupEndingClass={MOTION_CLASS.selectEnding}
      itemClass="rounded-[6px] px-2.5 py-1.5 ${TYPE.bodySmall} text-popover-foreground hover:bg-hover focus:bg-hover selected:bg-selected-row selected:font-medium"
      trigger={
        <View class="h-8 min-w-[168px] flex-row items-center justify-between gap-2 rounded-(--radius) border border-input bg-composer px-2.5 hover:bg-hover focus-visible:outline-2 focus-visible:outline-ring group-disabled:opacity-45">
          <Text class={`${TYPE.bodySmall} text-foreground`}>{selectedTitle()}</Text>
          <Icon name="chevron-down" size={14} tintColor={token("muted-foreground")} />
        </View>
      }
    />
  );
}
