import { signal, type StyleProp, type ViewStyle, View } from "nsh";

export interface ResizeGripProps {
  testID?: string;
  label: string;
  axis: "x" | "y";
  /** True when dragging toward the leading/top edge increases the value. */
  invert?: boolean;
  value: () => number;
  min: () => number;
  max: () => number;
  step?: number;
  onChange: (next: number) => void;
  onReset?: () => void;
  disabled?: boolean;
  class?: string;
  style?: StyleProp<ViewStyle>;
}

/** Shared accessible resize target matching Rust `style::resize_target`. */
export function ResizeGrip(props: ResizeGripProps) {
  const step = () => props.step ?? 10;
  const dragging = signal(false);
  const disabled = () => props.disabled === true;
  const clamp = (next: number) => {
    const low = props.min();
    const high = Math.max(low, props.max());
    return Math.max(low, Math.min(high, next));
  };
  let startCoordinate = 0;
  let startValue = 0;
  const coordinate = (e: { pageX: number; pageY: number }) =>
    props.axis === "x" ? e.pageX : e.pageY;
  const positiveKey = props.axis === "x"
    ? (props.invert ? "ArrowLeft" : "ArrowRight")
    : "ArrowUp";
  const negativeKey = props.axis === "x"
    ? (props.invert ? "ArrowRight" : "ArrowLeft")
    : "ArrowDown";
  const adjust = (logicalDelta: number) => {
    if (disabled()) return;
    props.onChange(clamp(props.value() + logicalDelta));
  };
  return (
    <View
      testID={props.testID}
      accessibilityLabel={props.label}
      accessibilityValue={{ min: props.min(), max: props.max(), now: props.value() }}
      accessibilityState={{ disabled: disabled() }}
      accessibilityActions={[
        { name: "increment", label: props.label },
        { name: "decrement", label: props.label },
      ]}
      role="adjustable"
      focusable={!disabled()}
      onStartShouldSetResponder={() => !disabled()}
      onResponderGrant={(e) => {
        if (disabled()) return;
        dragging.set(true);
        startCoordinate = coordinate(e);
        startValue = props.value();
      }}
      onResponderMove={(e) => {
        if (disabled()) return;
        const raw = coordinate(e) - startCoordinate;
        const delta = props.invert ? -raw : raw;
        props.onChange(clamp(startValue + delta));
      }}
      onResponderRelease={() => dragging.set(false)}
      onResponderTerminate={() => dragging.set(false)}
      onPress={(e: { clickCount?: number }) => {
        if (e.clickCount === 2 && !disabled()) props.onReset?.();
      }}
      onKeyDown={(e) => {
        if (e.key === positiveKey) adjust(step());
        else if (e.key === negativeKey) adjust(-step());
      }}
      onAccessibilityAction={(e) => {
        if (e.actionName === "increment") adjust(step());
        else if (e.actionName === "decrement") adjust(-step());
      }}
      class={props.class}
      style={[
        {
          cursor: props.axis === "x" ? "col-resize" : "row-resize",
          zIndex: 4,
          opacity: disabled() ? 0.45 : dragging() ? 1 : 1,
        },
        props.style ?? {},
      ]}
    />
  );
}
