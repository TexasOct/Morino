import { type JSX, type StyleProp, type ViewStyle } from "nsh";
import { Collapsible as BaseCollapsible } from "nsh/base";

export interface CollapsibleProps {
  open: boolean;
  reveal?: boolean;
  class?: string;
  style?: StyleProp<ViewStyle>;
  content: JSX.Element;
  children: JSX.Element;
}

/** Styled animated collapsible region wrapping `nsh/base`'s `Collapsible`. */
export function Collapsible(props: CollapsibleProps) {
  return (
    <BaseCollapsible
      open={props.open}
      reveal={props.reveal ?? true}
      revealSpring={{ stiffness: 420, damping: 36, mass: 1 }}
      class={props.class}
      style={props.style}
      content={props.content}
    >
      {props.children}
    </BaseCollapsible>
  );
}
