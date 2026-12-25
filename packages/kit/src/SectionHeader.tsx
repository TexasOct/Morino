import { TYPE } from "./tokens";
import type { JSX } from "nsh";
import { Text, token, View } from "nsh";
import { Icon, type IconName } from "./Icon";

/** Section header for Settings pages and Inspector groups. */
export function SectionHeader(props: {
  title: string;
  description?: string;
  trailing?: JSX.Element;
}) {
  return (
    <View class="flex-row items-end justify-between gap-4">
      <View class="gap-0.5 flex-1">
        <Text role="header" class={`${TYPE.ui} font-[550] text-foreground`} style={{ lineHeight: 21 }}>
          {props.title}
        </Text>
        <If when={props.description}>
          <Text class={`${TYPE.small} text-muted-foreground`}>{props.description}</Text>
        </If>
      </View>
      <If when={props.trailing}>{props.trailing}</If>
    </View>
  );
}

/** Calm empty-state card used when no workspace or tab is active. */
export function EmptyState(props: {
  icon: IconName;
  title: string;
  description?: string;
  action?: JSX.Element;
}) {
  return (
    <View class="flex-1 items-center justify-center gap-3 p-8">
      <View class="h-11 w-11 items-center justify-center rounded-[12px] bg-inset border border-border/60">
        <Icon name={props.icon} size={22} tintColor={token("muted-foreground")} />
      </View>
      <View class="items-center gap-1 max-w-[360px]">
        <Text class={`${TYPE.ui} font-semibold text-foreground text-center`}>{props.title}</Text>
        <If when={props.description}>
          <Text class={`${TYPE.small} text-muted-foreground text-center`}>{props.description}</Text>
        </If>
      </View>
      <If when={props.action}>{props.action}</If>
    </View>
  );
}
