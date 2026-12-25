import { reduceMotion, token, View, type ColorValue } from "nsh";
import { Icon, type IconName } from "./Icon";

export interface SpinnerProps {
  name?: IconName;
  size?: number;
  tintColor?: ColorValue;
  testID?: string;
  class?: string;
}

/** Smooth native GPU-rotated loading spinner honoring reduced motion. */
export function Spinner(props: SpinnerProps) {
  const size = () => props.size ?? 16;
  return (
    <View
      testID={props.testID}
      class={`items-center justify-center flex-none ${props.class ?? ""}`}
      style={{
        width: size(),
        height: size(),
        animationName: reduceMotion() ? "none" : "spin",
        animationDuration: "900ms",
        animationTimingFunction: "linear",
        animationIterationCount: "infinite",
      }}
    >
      <Icon
        name={props.name ?? "loader-circle"}
        size={size()}
        tintColor={props.tintColor ?? token("muted-foreground")}
      />
    </View>
  );
}
