import {
  glassShadow,
  Icon,
  ICON_SIZE,
  IconButton,
  isTouchCompact,
  TYPE,
  type IconName,
} from "@morino/kit";
import { Text, View } from "nsh";
import type { LineStatsDto, RefPillDto } from "../state/types";
import { branchLaneToken, colorToken, GIT_DIM, initialsOf, type GitUiColorToken } from "./tokens";

export function RefPill(props: {
  item: RefPillDto;
  compact?: boolean;
}) {
  const iconName = (): IconName => {
    if (props.item.kind === "tag") return "tag";
    if (props.item.kind === "remote") return "cloud";
    return "git-branch";
  };
  const tintToken = (): GitUiColorToken => {
    if (props.item.kind === "head") return "primary";
    if (props.item.kind === "tag") return "git-modified";
    return branchLaneToken(props.item.fullRef);
  };
  const tintBg = () => {
    if (props.item.kind === "head") return "bg-primary/14";
    if (props.item.kind === "tag") return "bg-git-modified/15";
    const lane = branchLaneToken(props.item.fullRef);
    switch (lane) {
      case "git-lane-violet":
        return "bg-git-lane-violet/16";
      case "git-lane-green":
        return "bg-git-lane-green/16";
      case "git-lane-amber":
        return "bg-git-lane-amber/16";
      case "git-lane-cyan":
        return "bg-git-lane-cyan/16";
      case "git-lane-rose":
        return "bg-git-lane-rose/16";
      default:
        return "bg-git-lane-blue/16";
    }
  };

  return (
    <View
      class={`flex-row items-center flex-none rounded-[5px] gap-1 ${
        isTouchCompact()
          ? "h-[24px] px-2"
          : props.compact
            ? "h-[18px] px-1.5"
            : "h-[20px] px-1.5"
      } ${tintBg()}`}
    >
      <Icon name={iconName()} size={ICON_SIZE.xs()} tintColor={colorToken(tintToken())} />
      <Text
        class={`${isTouchCompact() ? TYPE.micro : TYPE.caption} font-semibold truncate`}
        style={{
          color: colorToken(tintToken()),
          fontVariant: ["tabular-nums"],
          numberOfLines: 1,
          maxWidth: props.compact ? 110 : 148,
        }}
      >
        {props.item.label}
      </Text>
    </View>
  );
}

export function BranchChip(props: {
  label: string;
  fullRef?: string;
  icon?: IconName;
  maxWidth?: number;
  testID?: string;
  muted?: boolean;
}) {
  const colorTok = (): GitUiColorToken =>
    props.muted
      ? "muted-foreground"
      : props.fullRef
        ? branchLaneToken(props.fullRef)
        : "foreground";
  const iconColorTok = (): GitUiColorToken =>
    props.muted
      ? "icon"
      : props.fullRef
        ? branchLaneToken(props.fullRef)
        : "icon-active";
  return (
    <View
      testID={props.testID}
      class={`flex-row items-center flex-none gap-1 rounded-full border-[0.5px] border-glass-edge bg-glass-fill ${
        isTouchCompact() ? "h-[30px] px-3" : "h-[24px] px-2.5"
      }`}
      style={{
        boxShadow: glassShadow(),
        ...(props.maxWidth ? { maxWidth: props.maxWidth } : {}),
      }}
    >
      <Icon
        name={props.icon ?? "git-branch"}
        size={ICON_SIZE.xs()}
        tintColor={colorToken(iconColorTok())}
      />
      <Text
        class={`${isTouchCompact() ? TYPE.secondary : TYPE.caption} font-medium truncate`}
        style={{
          color: colorToken(colorTok()),
          numberOfLines: 1,
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

export function StatusChip(props: {
  label: string;
  tone?: "accent" | "success" | "warning" | "muted" | "error";
}) {
  const cls = () => {
    switch (props.tone) {
      case "success":
        return "bg-status-done/15 text-status-done";
      case "warning":
        return "bg-status-warning/15 text-status-warning";
      case "error":
        return "bg-status-error/15 text-status-error";
      case "accent":
        return "bg-primary/14 text-primary";
      default:
        return "bg-inset text-muted-foreground";
    }
  };
  return (
    <View
      class={`flex-row items-center flex-none rounded-full ${
        isTouchCompact() ? "h-[24px] px-2.5" : "h-[20px] px-2"
      } ${cls()}`}
    >
      <Text
        class={`${isTouchCompact() ? `${TYPE.micro} font-semibold` : `${TYPE.caption} font-medium`} truncate`}
        style={{ numberOfLines: 1 }}
      >
        {props.label}
      </Text>
    </View>
  );
}

export function LineStats(props: {
  lines: LineStatsDto | null | undefined;
  compact?: boolean;
}) {
  const hasStats = () =>
    Boolean(props.lines && (props.lines.added > 0 || props.lines.removed > 0));
  return (
    <If when={hasStats()}>
      <View class="flex-row items-center flex-none" style={{ gap: GIT_DIM.statGap }}>
        <If when={(props.lines?.added ?? 0) > 0}>
          <Text
            class={`${isTouchCompact() ? TYPE.secondary : props.compact ? TYPE.caption : TYPE.secondary} text-git-added flex-none`}
            style={{ fontVariant: ["tabular-nums"], numberOfLines: 1 }}
          >
            {`+${props.lines?.added ?? 0}`}
          </Text>
        </If>
        <If when={(props.lines?.removed ?? 0) > 0}>
          <Text
            class={`${isTouchCompact() ? TYPE.secondary : props.compact ? TYPE.caption : TYPE.secondary} text-git-deleted flex-none`}
            style={{ fontVariant: ["tabular-nums"], numberOfLines: 1 }}
          >
            {`−${props.lines?.removed ?? 0}`}
          </Text>
        </If>
      </View>
    </If>
  );
}

export function InitialsAvatar(props: { name: string; size?: number }) {
  const s = () => props.size ?? 19;
  return (
    <View
      class="flex-none items-center justify-center rounded-full bg-inset border border-border/50"
      style={{ width: s(), height: s() }}
    >
      <Text
        class="text-muted-foreground font-semibold"
        style={{ fontSize: s() >= 24 ? 10.5 : 8.5, lineHeight: s() >= 24 ? 12 : 10 }}
      >
        {initialsOf(props.name)}
      </Text>
    </View>
  );
}

export function GitIconButton(props: {
  icon: IconName;
  label: string;
  onPress: () => void;
  disabled?: boolean;
  selected?: boolean;
  testID?: string;
  size?: number;
  spinning?: boolean;
}) {
  return (
    <IconButton
      testID={props.testID}
      icon={props.icon}
      label={props.label}
      size="md"
      iconSize={props.size}
      selected={props.selected}
      disabled={props.disabled}
      spinning={props.spinning}
      tone="muted"
      onPress={props.onPress}
    />
  );
}
