import type { JSX } from "nsh";
import { View } from "nsh";
import { dispatch } from "@/host/actions";
import { canFocusContent } from "@/surface/guards/gates";

/** Mirrors Rust `frame::focus::boundary`: entering panel content activates its tab and leaf. */
export function FocusBoundary(props: {
  resource: string;
  class?: string;
  children?: JSX.Element;
}) {
  const focus = () => {
    if (!canFocusContent(props.resource)) return;
    void dispatch({ type: "ContentFocus", resource: props.resource });
  };
  return (
    <View
      class={props.class}
      onStartShouldSetResponderCapture={() => {
        focus();
        return false;
      }}
      onFocusIn={() => focus()}
      onPress={() => focus()}
    >
      {props.children}
    </View>
  );
}
