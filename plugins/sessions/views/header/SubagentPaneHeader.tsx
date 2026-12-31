import {
  GLASS_CLASS,
  glassShadow,
  Icon,
  isTouchCompact,
  MOTION_CLASS,
  Spinner,
  StatusDot,
  TYPE,
  type StatusTone,
} from "@morino/kit";
import type { PanelRenderContext } from "@morino/sdk";
import { Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { trSession } from "../state/i18n";
import {
  dispatchSessionCommand,
  resourceKeyToSubagentJson,
  useSubagentSnapshot,
} from "../state/store";

function stateTone(state: string): StatusTone {
  if (state === "running" || state === "queued") return "running";
  if (state === "paused" || state === "partial") return "warning";
  if (state === "failed" || state === "rejected") return "error";
  if (state === "complete") return "done";
  return "idle";
}

function stateMeta(
  snap: ReturnType<ReturnType<typeof useSubagentSnapshot>>,
  host: PanelRenderContext["host"],
): string {
  const parts: string[] = [];
  if (snap.toolCount != null && snap.toolCount > 0 && !isTouchCompact()) {
    parts.push(trSession("subagents-tools", { count: snap.toolCount }, host));
  }
  if (snap.elapsedText && !isTouchCompact()) parts.push(snap.elapsedText);
  if (snap.model && !isTouchCompact()) parts.push(snap.model);
  return parts.join(" · ");
}

/**
 * Header badges matching `SessionHeaderBadges` glass pill styling for a
 * dedicated tiling subagent panel: live status, parent session jump chip,
 * and explicit refresh button.
 */
export function SubagentHeaderBadges(props: { ctx: PanelRenderContext }) {
  const subagentKey = () => resourceKeyToSubagentJson(props.ctx.instance().resourceKey);
  const snapshot = useSubagentSnapshot(subagentKey);
  const host = props.ctx.host;

  const isRunning = () => {
    const s = snapshot();
    return (
      (s.state === "running" || s.state === "queued") &&
      s.freshness !== "disconnected" &&
      s.observationConnected
    );
  };
  const meta = () => stateMeta(snapshot(), host);

  const openParent = () => {
    const parentKey = snapshot().parentSessionKeyJson;
    if (!parentKey) return;
    void host.actions.dispatch({
      type: "OpenPanel",
      kind: "session",
      resource: `session:${parentKey}`,
      placement: "appendToStage",
    });
  };

  const refresh = () => {
    const key = subagentKey();
    if (!key || !snapshot().canInspect || snapshot().inspecting) return;
    dispatchSessionCommand({ type: "inspectSubagent", subagentKeyJson: key }, host);
  };

  return (
    <View class={`flex-row min-w-0 shrink items-center gap-1 overflow-hidden ${isTouchCompact() ? "pr-0" : "pr-0.5"}`}>
      <If when={Boolean(snapshot().stateLabel)}>
        <View
          testID="subagent-header-status"
          class={`flex-row min-w-0 shrink overflow-hidden items-center gap-1 rounded-full ${GLASS_CLASS.pill} ${
            isTouchCompact() ? "h-[24px] max-w-[116px] px-2.5" : "h-[22px] max-w-[210px] px-2"
          }`}
          style={{ boxShadow: glassShadow() }}
        >
          <View class="flex-none">
            <If when={isRunning()}>
              <Spinner size={11} tintColor={token("icon-active")} />
            </If>
            <If when={!isRunning()}>
              <StatusDot tone={stateTone(snapshot().state)} size={6} />
            </If>
          </View>
          <Text
            class={`min-w-0 shrink truncate ${isTouchCompact() ? "text-[12px] leading-[16px] font-medium" : TYPE.secondary} text-foreground`}
            style={{ numberOfLines: 1, textOverflow: "ellipsis" }}
          >
            {meta() ? `${snapshot().stateLabel} · ${meta()}` : snapshot().stateLabel}
          </Text>
        </View>
      </If>

      <If when={Boolean(snapshot().parentSessionKeyJson)}>
        <BaseButton
          testID="subagent-header-parent"
          accessibilityLabel={
            snapshot().parentTitle || trSession("subagents-parent-session", undefined, host)
          }
          hitSlop={isTouchCompact() ? { top: 8, bottom: 8, left: 4, right: 4 } : undefined}
          onPress={openParent}
          class={`flex-row min-w-0 shrink overflow-hidden items-center gap-1 rounded-full ${GLASS_CLASS.pill} ${MOTION_CLASS.button} hover:bg-foreground/8 active:bg-foreground/12 ${
            isTouchCompact() ? "h-[24px] max-w-[96px] px-2.5" : "h-[22px] max-w-[128px] px-2"
          }`}
          style={{ boxShadow: glassShadow() }}
        >
          <View class="flex-none">
            <Icon name="message-square" size={11} tintColor={token("icon")} />
          </View>
          <Text
            class={`min-w-0 shrink truncate ${isTouchCompact() ? "text-[12px] leading-[16px] font-medium" : TYPE.secondary} text-muted-foreground`}
            style={{ numberOfLines: 1, textOverflow: "ellipsis" }}
          >
            {snapshot().parentTitle || trSession("subagents-parent-session", undefined, host)}
          </Text>
        </BaseButton>
      </If>

      <BaseButton
        testID="subagent-header-refresh"
        accessibilityLabel={trSession("subagents-refresh", undefined, host)}
        disabled={!snapshot().canInspect || snapshot().inspecting}
        hitSlop={isTouchCompact() ? { top: 8, bottom: 8, left: 4, right: 4 } : undefined}
        onPress={refresh}
        class={`flex-none items-center justify-center rounded-full ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton} ${
          isTouchCompact() ? "w-[24px] h-[24px]" : "w-[22px] h-[22px]"
        } ${!snapshot().canInspect && !snapshot().inspecting ? "opacity-45" : "opacity-100"}`}
        style={{ boxShadow: glassShadow() }}
      >
        <If when={snapshot().inspecting}>
          <Spinner size={11} tintColor={token("icon-active")} />
        </If>
        <If when={!snapshot().inspecting}>
          <Icon name="refresh-cw" size={12} tintColor={token("icon")} />
        </If>
      </BaseButton>
    </View>
  );
}
