import {
  GLASS_CLASS,
  glassShadow,
  Icon,
  ICON_SIZE,
  isTouchCompact,
  MOTION_CLASS,
  TYPE,
} from "@morino/kit";
import type { PanelRenderContext } from "@morino/sdk";
import { signal, Text, token, View } from "nsh";
import { Input } from "nsh/base";
import {
  cancelSessionRename,
  commitSessionRename,
  resourceKeyToSessionJson,
  updateSessionRenameValue,
  useSessionHeader,
  useSessionRename,
} from "../state/store";
import { trSession } from "../state/i18n";

/** Renders branch & linked-worktree glass chips in the session pane header. */
export function SessionHeaderBadges(props: { ctx: PanelRenderContext }) {
  const sessionKey = () => resourceKeyToSessionJson(props.ctx.instance().resourceKey);
  const vcs = useSessionHeader(sessionKey);

  return (
    <View class={`flex-row flex-none items-center gap-1 ${isTouchCompact() ? "pr-0" : "pr-0.5"}`}>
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

/** Inline on-tab rename input owned in TSX and backed by Rust rename API tickets. */
export function SessionInlineRenameEditor(props: { ctx: PanelRenderContext }) {
  const renameState = useSessionRename(props.ctx.host);
  const composing = signal(false);
  const sessionKey = () => resourceKeyToSessionJson(props.ctx.instance().resourceKey);
  const rename = () => {
    const r = renameState();
    if (!r) return null;
    return r.sessionKeyJson === sessionKey() ? r : null;
  };

  return (
    <If when={Boolean(rename())}>
      <View testID="session-inline-rename" class="flex-row items-center min-w-[120px] max-w-[260px]">
        <Input
          testID="session-inline-rename-input"
          value={rename()?.value ?? ""}
          placeholder={trSession("sessions-untitled", undefined, props.ctx.host)}
          accessibilityLabel={trSession("navigator-rename-open", undefined, props.ctx.host)}
          autoFocus
          returnKeyType="done"
          onCompositionChange={(e: { composing: boolean }) => composing.set(e.composing)}
          onChange={(e) => updateSessionRenameValue(e.value)}
          onSubmit={() => {
            if (!composing()) commitSessionRename(props.ctx.host);
          }}
          onKeyDown={(e: { key: string }) => {
            if (e.key === "Escape" && !composing()) cancelSessionRename(props.ctx.host);
          }}
          class={`h-[26px] flex-1 rounded-[6px] border border-ring bg-composer px-2 ${TYPE.tab} text-foreground`}
        />
        <If when={Boolean(rename()?.error)}>
          <View class="pl-1">
            <Icon name="alert-circle" size={ICON_SIZE.xs()} tintColor={token("destructive")} />
          </View>
        </If>
      </View>
    </If>
  );
}
