import type { CardSurface } from "morino-ui-kit/native";
import type { JSX, StyleProp, ViewRef, ViewStyle } from "nsh";
import { View } from "nsh";

export type { CardSurface };

const SURFACE_CLASS: Record<CardSurface, string> = {
  pane: "bg-pane rounded-[12px]",
  card: "bg-card rounded-[12px]",
  inset: "bg-inset rounded-[12px]",
};

/** Dia surface container matching `ui/kit/src/surface.rs`. */
export function Card(props: {
  testID?: string;
  viewRef?: (node: ViewRef) => void;
  surface?: CardSurface;
  class?: string;
  style?: StyleProp<ViewStyle>;
  children?: JSX.Element;
}) {
  return (
    <View
      ref={props.viewRef}
      testID={props.testID}
      class={`${SURFACE_CLASS[props.surface ?? "card"]} ${props.class ?? ""}`}
      style={props.style}
    >
      {props.children}
    </View>
  );
}
