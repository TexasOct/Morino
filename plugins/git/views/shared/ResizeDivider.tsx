import { signal, View } from "nsh";

export interface ResizeDividerProps {
  axis: "x" | "y";
  label: string;
  value: () => number;
  min: () => number;
  max: () => number;
  invert?: boolean;
  step?: number;
  disabled?: boolean;
  testID?: string;
  onChange: (next: number) => void;
  onCommit?: (next: number) => void;
  onReset?: () => void;
}

/** 1:1 zero-lag hairline drag divider matching the client ResizeGrip contract. */
export function ResizeDivider(props: ResizeDividerProps) {
  const dragging = signal(false);
  const hovered = signal(false);
  const step = () => props.step ?? 12;
  const disabled = () => Boolean(props.disabled);
  const clamp = (next: number) => {
    const lo = props.min();
    const hi = Math.max(lo, props.max());
    return Math.max(lo, Math.min(hi, next));
  };
  let startCoord = 0;
  let startVal = 0;
  let lastValue = NaN;
  const coord = (e: { pageX: number; pageY: number }) =>
    props.axis === "x" ? e.pageX : e.pageY;
  const posKey = props.axis === "x"
    ? (props.invert ? "ArrowLeft" : "ArrowRight")
    : (props.invert ? "ArrowUp" : "ArrowDown");
  const negKey = props.axis === "x"
    ? (props.invert ? "ArrowRight" : "ArrowLeft")
    : (props.invert ? "ArrowDown" : "ArrowUp");
  const adjust = (delta: number) => {
    if (disabled()) return;
    const next = Math.round(clamp(props.value() + delta));
    props.onChange(next);
    props.onCommit?.(next);
  };
  const endDrag = () => {
    if (!dragging()) return;
    dragging.set(false);
    props.onCommit?.(Number.isFinite(lastValue) ? lastValue : props.value());
    lastValue = NaN;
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
      onMouseEnter={() => hovered.set(true)}
      onMouseLeave={() => hovered.set(false)}
      onStartShouldSetResponder={() => !disabled()}
      onResponderGrant={(e) => {
        if (disabled()) return;
        dragging.set(true);
        startCoord = coord(e);
        startVal = props.value();
        lastValue = Math.round(startVal);
      }}
      onResponderMove={(e) => {
        if (disabled()) return;
        const raw = coord(e) - startCoord;
        const delta = props.invert ? -raw : raw;
        const next = Math.round(clamp(startVal + delta));
        if (next === lastValue) return;
        lastValue = next;
        props.onChange(next);
      }}
      onResponderRelease={endDrag}
      onResponderTerminate={endDrag}
      onPress={(e: { clickCount?: number }) => {
        if (e.clickCount === 2 && !disabled()) props.onReset?.();
      }}
      onKeyDown={(e) => {
        if (disabled()) return;
        if (e.key === posKey) adjust(step());
        else if (e.key === negKey) adjust(-step());
      }}
      onAccessibilityAction={(e) => {
        if (e.actionName === "increment") adjust(step());
        else if (e.actionName === "decrement") adjust(-step());
      }}
      class={`relative flex-none items-center justify-center ${
        props.axis === "x" ? "h-full w-[5px]" : "w-full h-[5px]"
      }`}
      style={{
        cursor: props.axis === "x" ? "col-resize" : "row-resize",
        zIndex: 6,
      }}
    >
      <View
        class={
          props.axis === "x"
            ? `w-px h-full ${dragging() ? "bg-primary/60" : hovered() ? "bg-foreground/30" : "bg-border/65"}`
            : `h-px w-full ${dragging() ? "bg-primary/60" : hovered() ? "bg-foreground/30" : "bg-border/65"}`
        }
      />
    </View>
  );
}
