import { TYPE } from "./tokens";
import { Text, type StyleProp, type ViewStyle } from "nsh";
import { Switch as BaseSwitch } from "nsh/base";

/** Styled toggle switch wrapping `nsh/base`'s `Switch` with visible track and thumb. */
export function Switch(props: {
  checked: boolean;
  disabled?: boolean;
  label?: string;
  accessibilityLabel?: string;
  testID?: string;
  class?: string;
  style?: StyleProp<ViewStyle>;
  onChange: (checked: boolean) => void;
}) {
  return (
    <BaseSwitch
      testID={props.testID}
      checked={props.checked}
      disabled={props.disabled}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      onChange={(e) => props.onChange(e.checked)}
      style={props.style}
      class={`flex-row items-center gap-2.5 disabled:opacity-50 focus-visible:outline-2 focus-visible:outline-ring ${props.class ?? ""}`}
      trackClass="h-5 w-9 rounded-full bg-border p-0.5 justify-center transition-colors duration-[130ms] ease-out checked:bg-primary"
      thumbClass="h-4 w-4 rounded-full shadow-sm bg-control-thumb checked:bg-primary-foreground transition-transform duration-[130ms] ease-out active:scale-x-[1.15] checked:translate-x-4"
    >
      <If when={props.label}>
        <Text class={`${TYPE.bodySmall} text-foreground`}>{props.label}</Text>
      </If>
    </BaseSwitch>
  );
}
