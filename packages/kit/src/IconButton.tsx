import { token } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Icon, type IconName } from "./Icon";
import { isTouchCompact, RESPONSIVE } from "./responsive";
import { MOTION_CLASS } from "./tokens";

export type IconButtonSize = "sm" | "md" | "lg";
export type IconButtonTone = "default" | "muted" | "danger";

export interface IconButtonProps {
  icon: IconName;
  label: string;
  size?: IconButtonSize;
  iconSize?: number;
  selected?: boolean;
  disabled?: boolean;
  spinning?: boolean;
  tone?: IconButtonTone;
  testID?: string;
  class?: string;
  onPress: () => void;
}

function boxSizeFor(size: IconButtonSize, compact: boolean): number {
  switch (size) {
    case "sm":
      return compact ? RESPONSIVE.mobileIconButtonSm : RESPONSIVE.iconButtonSm;
    case "lg":
      return compact ? RESPONSIVE.mobileIconButtonLg : RESPONSIVE.iconButtonLg;
    default:
      return compact ? RESPONSIVE.mobileIconButtonMd : RESPONSIVE.iconButtonMd;
  }
}

function glyphSizeFor(size: IconButtonSize, compact: boolean): number {
  switch (size) {
    case "sm":
      return compact ? RESPONSIVE.mobileIconSm : RESPONSIVE.iconSm;
    case "lg":
      return compact ? RESPONSIVE.mobileIconLg : RESPONSIVE.iconLg;
    default:
      return compact ? RESPONSIVE.mobileIconMd : RESPONSIVE.iconMd;
  }
}

/** Unified responsive icon button wrapping `nsh/base`'s `Button`, backed by Rust `RESPONSIVE`. */
export function IconButton(props: IconButtonProps) {
  const size = () => props.size ?? "md";
  const compact = () => isTouchCompact();
  const box = () => boxSizeFor(size(), compact());
  const glyphSize = () => props.iconSize ?? glyphSizeFor(size(), compact());
  const slop = () => {
    if (!compact()) return undefined;
    const pad = Math.max(0, Math.ceil((RESPONSIVE.touchTarget - box()) / 2));
    return pad > 0 ? { top: pad, right: pad, bottom: pad, left: pad } : undefined;
  };
  const tint = () => {
    if (props.tone === "danger") return token("destructive");
    if (props.selected || props.tone === "default") return token("foreground");
    return token("muted-foreground");
  };

  return (
    <BaseButton
      testID={props.testID}
      accessibilityLabel={props.label}
      accessibilityState={{
        disabled: Boolean(props.disabled),
        selected: Boolean(props.selected),
      }}
      disabled={props.disabled}
      hitSlop={slop()}
      onPress={props.onPress}
      style={{ width: box(), height: box() }}
      class={`flex-none items-center justify-center rounded-full ${MOTION_CLASS.iconButton} ${
        props.selected
          ? "bg-selected-row shadow-sm"
          : "hover:bg-foreground/8 active:bg-foreground/12"
      } ${props.disabled ? "opacity-40" : ""} ${props.class ?? ""}`}
    >
      <Icon
        name={props.icon}
        size={glyphSize()}
        tintColor={tint()}
        class={props.spinning ? "animate-spin" : ""}
      />
    </BaseButton>
  );
}
