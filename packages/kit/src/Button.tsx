import type { ButtonSize, ButtonVariant } from "morino-ui-kit/native";
import { TYPE } from "./tokens";
import type { JSX, StyleProp, ViewStyle } from "nsh";
import { Text } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { MOTION_CLASS } from "./tokens";

export type { ButtonSize, ButtonVariant };

const VARIANT_CLASS: Record<ButtonVariant, string> = {
  primary: "bg-primary hover:opacity-90 active:opacity-80",
  secondary: "bg-secondary border border-border hover:bg-hover active:opacity-85",
  ghost: "bg-transparent hover:bg-hover active:opacity-80",
  destructive: "bg-destructive hover:opacity-90 active:opacity-80",
  icon: "bg-transparent hover:bg-hover active:opacity-75",
};

const TEXT_CLASS: Record<ButtonVariant, string> = {
  primary: "text-primary-foreground font-medium",
  secondary: "text-foreground font-medium",
  ghost: "text-foreground",
  destructive: "text-destructive-foreground font-medium",
  icon: "text-muted-foreground",
};

const SIZE_CLASS: Record<ButtonSize, string> = {
  sm: "h-7 px-2.5 gap-1.5 rounded-[7px]",
  md: "h-8 px-3 gap-2 rounded-(--radius)",
};

const ICON_SIZE_CLASS: Record<ButtonSize, string> = {
  sm: "h-7 w-7 rounded-[7px]",
  md: "h-8 w-8 rounded-(--radius)",
};

/** Styled button wrapping `nsh/base`'s `Button`. */
export function Button(props: {
  variant?: ButtonVariant;
  size?: ButtonSize;
  disabled?: boolean;
  loading?: boolean;
  selected?: boolean;
  accessibilityLabel?: string;
  testID?: string;
  class?: string;
  style?: StyleProp<ViewStyle>;
  label?: string;
  children?: JSX.Element;
  onPress?: () => void;
}) {
  const variant = () => props.variant ?? "secondary";
  const size = () => props.size ?? "md";
  const layoutClass = () =>
    variant() === "icon" ? ICON_SIZE_CLASS[size()] : SIZE_CLASS[size()];

  return (
    <BaseButton
      testID={props.testID}
      disabled={props.disabled || props.loading}
      busy={props.loading}
      selected={props.selected}
      style={props.style}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      onPress={props.onPress}
      class={`flex-row items-center justify-center focus-visible:outline-2 focus-visible:outline-ring disabled:opacity-45 ${MOTION_CLASS.button} ${layoutClass()} ${VARIANT_CLASS[variant()]} ${props.class ?? ""}`}
    >
      {props.children}
      <If when={props.label}>
        <Text class={`${TYPE.bodySmall} ${TEXT_CLASS[variant()]}`}>{props.label}</Text>
      </If>
    </BaseButton>
  );
}
