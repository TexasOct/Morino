import type { StatusTone } from "morino-ui-kit/native";
import { TYPE } from "./tokens";
import { reduceMotion, Text, token, View } from "nsh";

export type { StatusTone };

type DotColorToken = "status-done" | "status-running" | "status-error" | "status-warning" | "muted-foreground";

const DOT_TOKEN: Record<StatusTone, { token: DotColorToken; opacity: number }> = {
  idle: { token: "muted-foreground", opacity: 0.45 },
  running: { token: "status-running", opacity: 1 },
  done: { token: "status-done", opacity: 1 },
  error: { token: "status-error", opacity: 1 },
  warning: { token: "status-warning", opacity: 1 },
  muted: { token: "muted-foreground", opacity: 0.35 },
};

const PILL_TEXT_CLASS: Record<StatusTone, string> = {
  idle: "text-muted-foreground",
  running: "text-status-running",
  done: "text-status-done",
  error: "text-status-error",
  warning: "text-status-warning",
  muted: "text-muted-foreground",
};

/** Small semantic status dot with subtle breathing pulse while running. */
export function StatusDot(props: { tone: StatusTone; size?: number; pulse?: boolean }) {
  const s = () => props.size ?? 7;
  const spec = () => DOT_TOKEN[props.tone];
  return (
    <View
      class="relative items-center justify-center flex-none"
      style={{ width: s(), height: s() }}
    >
      <If when={props.tone === "running" && props.pulse !== false}>
        <View
          class="absolute rounded-full bg-status-running/25"
          style={{
            width: s() + 6,
            height: s() + 6,
            pointerEvents: "none",
            animationName: reduceMotion() ? "none" : "pulse",
            animationDuration: "1800ms",
            animationTimingFunction: "ease-in-out",
            animationIterationCount: "infinite",
          }}
        />
      </If>
      <View
        class="rounded-full flex-none"
        style={{
          width: s(),
          height: s(),
          backgroundColor: token(spec().token),
          opacity: spec().opacity,
        }}
      />
    </View>
  );
}

const PILL_SURFACE_CLASS: Record<StatusTone, string> = {
  idle: "bg-inset border-border/55",
  running: "bg-status-running/12 border-status-running/30",
  done: "bg-status-done/12 border-status-done/30",
  error: "bg-status-error/12 border-status-error/30",
  warning: "bg-status-warning/12 border-status-warning/30",
  muted: "bg-inset border-border/55",
};

/** Compact status pill used in titlebar, sidebar, and inspector headers. */
export function Badge(props: { label: string; tone?: StatusTone; dot?: boolean }) {
  const tone = () => props.tone ?? "muted";
  return (
    <View class={`flex-row items-center gap-1.5 rounded-full px-2.5 py-0.5 border ${PILL_SURFACE_CLASS[tone()]}`}>
      <If when={props.dot}>
        <StatusDot tone={tone()} size={6} />
      </If>
      <Text class={`${TYPE.secondary} font-medium ${PILL_TEXT_CLASS[tone()]}`}>{props.label}</Text>
    </View>
  );
}
