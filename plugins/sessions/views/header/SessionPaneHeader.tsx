import {
  GLASS_CLASS,
  glassShadow,
  Icon,
  isTouchCompact,
  MOTION_CLASS,
  TYPE,
} from "@morino/kit";
import type { PanelRenderContext } from "@morino/sdk";
import { Text, token, View } from "nsh";
import { resourceKeyToSessionJson, useSessionHeader } from "../state/store";
import { SubagentStatusPill } from "./SubagentStatusPill";

/** Renders subagent status pill and branch/worktree glass chips in the session pane header. */
export function SessionHeaderBadges(props: { ctx: PanelRenderContext }) {
  const sessionKey = () => resourceKeyToSessionJson(props.ctx.instance().resourceKey);
  const vcs = useSessionHeader(sessionKey);

  return (
    <View class={`flex-row flex-none items-center gap-1 ${isTouchCompact() ? "pr-0" : "pr-0.5"}`}>
      <SubagentStatusPill ctx={props.ctx} />
      <If when={Boolean(vcs()?.branch)}>
        <View
          testID="pane-header-branch-chip"
          class={`flex-row items-center gap-1 rounded-full ${GLASS_CLASS.pill} ${
            isTouchCompact() ? "h-[24px] max-w-[128px] px-2.5" : "h-[22px] max-w-[160px] px-2"
          }`}
          style={{ boxShadow: glassShadow() }}
        >
          <Icon name="git-branch" size={12} tintColor={token("icon")} />
          <Text
            class={`${isTouchCompact() ? "text-[12px] leading-[16px] font-medium" : TYPE.secondary} text-muted-foreground truncate`}
            style={{ numberOfLines: 1 }}
          >
            {vcs()?.branch ?? ""}
          </Text>
        </View>
      </If>
      <If when={Boolean(vcs()?.linkedWorktree && vcs()?.worktree)}>
        <View
          testID="pane-header-worktree-chip"
          class={`flex-row items-center gap-1 rounded-full border border-border/55 bg-accent ${MOTION_CLASS.button} ${
            isTouchCompact() ? "h-[24px] max-w-[116px] px-2.5" : "h-[22px] max-w-[140px] px-2"
          }`}
        >
          <Icon name="worktree" size={12} tintColor={token("icon-active")} />
          <Text
            class={`${isTouchCompact() ? "text-[12px] leading-[16px] font-medium" : TYPE.secondary} font-medium text-foreground truncate`}
            style={{ numberOfLines: 1 }}
          >
            {vcs()?.worktree ?? ""}
          </Text>
        </View>
      </If>
    </View>
  );
}
