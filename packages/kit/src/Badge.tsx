import type { StatusTone } from "morino-ui-kit/native";
import { TYPE } from "./tokens";
import { Text, View } from "nsh";

export type { StatusTone };

const DOT_CLASS: Record<StatusTone, string> = {
  idle: "bg-muted-foreground/45",
  running: "bg-status-running",
  done: "bg-status-done",
  error: "bg-status-error",
  warning: "bg-status-warning",
  muted: "bg-muted-foreground/35",
};

const PILL_TEXT_CLASS: Record<StatusTone, string> = {
  idle: "text-muted-foreground",
  running: "text-status-running",
  done: "text-status-done",
  error: "text-status-error",
  warning: "text-status-warning",
  muted: "text-muted-foreground",
};

/** Small semantic status dot. */
export function StatusDot(props: { tone: StatusTone; size?: number }) {
  const s = () => props.size ?? 7;
  return (
    <View
      class={`rounded-full ${DOT_CLASS[props.tone]}`}
      style={{ width: s(), height: s() }}
    />
  );
}

/** Compact status pill used in titlebar, sidebar, and inspector headers. */
export function Badge(props: { label: string; tone?: StatusTone; dot?: boolean }) {
  const tone = () => props.tone ?? "muted";
  return (
    <View class="flex-row items-center gap-1.5 rounded-full bg-inset px-2 py-0.5 border border-border/60">
      <If when={props.dot}>
        <StatusDot tone={tone()} size={6} />
      </If>
      <Text class={`${TYPE.secondary} font-medium ${PILL_TEXT_CLASS[tone()]}`}>{props.label}</Text>
    </View>
  );
}
