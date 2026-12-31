import {
  GLASS_CLASS,
  glassOverlayStyle,
  glassPopupMacos,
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
import { Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, HoverCard } from "nsh/base";
import { trSession } from "../state/i18n";
import { resourceKeyToSessionJson, useSessionSubagents } from "../state/store";
import type { SubagentItemDto } from "../state/types";
import {
  archiveSubagentKeys,
  getArchivedSubagentKeys,
  projectVisibleSubagents,
  restoreArchivedSubagents,
} from "./subagents";

function summaryTone(status: string): StatusTone {
  if (status === "running") return "running";
  if (status === "attention") return "warning";
  if (status === "error") return "error";
  if (status === "done") return "done";
  return "idle";
}

function itemTone(state: SubagentItemDto["state"]): StatusTone {
  if (state === "running" || state === "queued") return "running";
  if (state === "paused" || state === "partial") return "warning";
  if (state === "failed" || state === "rejected") return "error";
  if (state === "complete") return "done";
  return "idle";
}

function itemStateTextClass(state: SubagentItemDto["state"]): string {
  if (state === "failed" || state === "rejected") return "text-status-error";
  if (state === "paused" || state === "partial") return "text-status-warning";
  if (state === "complete") return "text-status-done";
  return "text-muted-foreground";
}

function itemMetaText(item: SubagentItemDto, host: PanelRenderContext["host"]): string {
  const parts: string[] = [];
  if (item.currentTool) parts.push(item.currentTool);
  if (item.toolCount != null && item.toolCount > 0) {
    parts.push(trSession("subagents-tools", { count: item.toolCount }, host));
  }
  if (item.turnCount != null && item.turnCount > 0) {
    parts.push(trSession("subagents-turns", { count: item.turnCount }, host));
  }
  if (item.elapsedText) parts.push(item.elapsedText);
  return parts.join(" · ");
}

/**
 * Header-mounted subagent status pill with a hover/press card listing every
 * visible subagent tracked for the current session and archive controls for
 * finished, failed, or paused runs.
 */
export function SubagentStatusPill(props: { ctx: PanelRenderContext }) {
  const sessionKey = () => resourceKeyToSessionJson(props.ctx.instance().resourceKey);
  const rawSummary = useSessionSubagents(sessionKey);
  const host = props.ctx.host;
  const open = signal(false);
  const summary = () => {
    const key = sessionKey();
    const raw = rawSummary();
    if (!raw || !key) return null;
    return projectVisibleSubagents(raw, getArchivedSubagentKeys(key, host));
  };
  const pillCountText = () => {
    const s = summary();
    if (!s) return "";
    if (s.runningCount > 0 && s.runningCount < s.totalCount) {
      return `${s.runningCount}/${s.totalCount}`;
    }
    return String(s.totalCount);
  };
  const archiveAll = () => {
    const s = summary();
    const key = sessionKey();
    if (!s || !key) return;
    const keys = new Set<string>();
    for (const entry of s.entries) {
      if (!entry.canArchive) continue;
      for (const id of entry.archiveKeys) keys.add(id);
    }
    if (keys.size > 0) archiveSubagentKeys(key, Array.from(keys), host);
  };

  return (
    <If when={Boolean(summary())}>
      <HoverCard
        open={open()}
        onOpenChange={(e) => open.set(e.open)}
        openDelay={160}
        closeDelay={180}
        placement="bottom"
        align="end"
        offset={6}
        popupClass={`w-[320px] max-w-[360px] max-h-[340px] rounded-[14px] p-2.5 gap-2 ${MOTION_CLASS.menuPopup}`}
        popupStartingClass={MOTION_CLASS.menuStartingDown}
        popupEndingClass={MOTION_CLASS.menuEndingDown}
        popupStyle={glassOverlayStyle("popover")}
        popupMacos={glassPopupMacos()}
        trigger={
          <BaseButton
            testID="pane-header-subagents-pill"
            accessibilityLabel={trSession(
              "subagents-pill-a11y",
              { total: summary()?.totalCount ?? 0, running: summary()?.runningCount ?? 0 },
              host,
            )}
            hitSlop={isTouchCompact() ? { top: 8, bottom: 8, left: 6, right: 6 } : undefined}
            class={`flex-row items-center gap-1 rounded-full ${GLASS_CLASS.pill} ${MOTION_CLASS.button} ${
              isTouchCompact() ? "h-[24px] px-2.5" : "h-[22px] px-2"
            }`}
            style={{ boxShadow: glassShadow() }}
          >
            <If when={summary()?.status === "running"}>
              <Spinner size={11} tintColor={token("icon-active")} />
            </If>
            <If when={summary()?.status !== "running"}>
              <StatusDot tone={summaryTone(summary()?.status ?? "idle")} size={6} />
            </If>
            <Icon name="bot" size={12} tintColor={token("icon")} />
            <Text
              class={`${isTouchCompact() ? "text-[12px] leading-[16px] font-medium" : TYPE.secondary} font-medium text-foreground tabular-nums`}
              style={{ numberOfLines: 1 }}
            >
              {pillCountText()}
            </Text>
          </BaseButton>
        }
      >
        <View testID="pane-header-subagents-card" class="flex-col gap-2">
          <View class="flex-row items-center justify-between gap-2 px-1">
            <Text class={`${TYPE.secondary} font-semibold text-foreground`}>
              {trSession("subagents-pill-title", undefined, host)}
            </Text>
            <View class="flex-row items-center gap-1.5">
              <If when={summary()?.connected === false}>
                <Text class="text-[11px] leading-[14px] text-muted-foreground">
                  {trSession("subagents-disconnected", undefined, host)}
                </Text>
              </If>
              <If when={(summary()?.archivableCount ?? 0) >= 2}>
                <BaseButton
                  testID="subagents-pill-archive-all"
                  accessibilityLabel={trSession("subagents-archive-all", undefined, host)}
                  hitSlop={isTouchCompact() ? { top: 8, bottom: 8, left: 6, right: 6 } : undefined}
                  onPress={archiveAll}
                  class={`rounded-[6px] px-1.5 py-0.5 hover:bg-foreground/8 active:bg-foreground/12 ${MOTION_CLASS.button}`}
                >
                  <Text class="text-[11px] leading-[14px] font-medium text-muted-foreground">
                    {trSession("subagents-archive-all", undefined, host)}
                  </Text>
                </BaseButton>
              </If>
              <Text class={`${TYPE.secondary} text-muted-foreground tabular-nums`}>
                {pillCountText()}
              </Text>
            </View>
          </View>
          <If when={(summary()?.entries.length ?? 0) > 0}>
            <Scroll class="max-h-[240px]" contentClass="flex-col gap-1">
              <Each of={summary()?.entries ?? []} key={(entry) => entry.item.key}>
                {(entry) => {
                  const item = () => entry().item;
                  const meta = () => itemMetaText(item(), host);
                  const indent = () => Math.min(item().depth, 4) * 12;
                  const showSpinner = () =>
                    (item().state === "running" || item().state === "queued") &&
                    item().freshness !== "disconnected";
                  return (
                    <View
                      testID={`subagent-pill-item-${item().key}`}
                      class="w-full min-w-0 overflow-hidden flex-row items-center gap-1 rounded-[8px] pr-1.5 bg-foreground/4"
                      style={{ paddingLeft: indent() }}
                    >
                      <BaseButton
                        testID={`subagent-pill-open-${item().key}`}
                        accessibilityLabel={trSession(
                          "subagents-open-panel",
                          { name: item().label },
                          host,
                        )}
                        onPress={() => {
                          const resource = item().panelResourceKey;
                          if (!resource) return;
                          open.set(false);
                          void host.actions.dispatch({
                            type: "OpenPanel",
                            kind: "subagent",
                            resource,
                            placement: "appendToStage",
                          });
                        }}
                        class={`flex-1 min-w-0 flex-row items-start gap-2 rounded-[8px] px-2 py-1.5 hover:bg-foreground/8 active:bg-foreground/12 ${MOTION_CLASS.row}`}
                      >
                        <View class="pt-[3px] flex-none">
                          <If when={showSpinner()}>
                            <Spinner size={11} tintColor={token("icon-active")} />
                          </If>
                          <If when={!showSpinner()}>
                            <StatusDot tone={itemTone(item().state)} size={6} />
                          </If>
                        </View>
                        <View class="flex-1 min-w-0 flex-col items-start gap-0.5">
                          <View class="w-full flex-row items-center justify-between gap-2 min-w-0">
                            <Text
                              class={`${TYPE.secondary} font-medium text-foreground flex-1 min-w-0 truncate`}
                              style={{ numberOfLines: 1, textOverflow: "ellipsis" }}
                            >
                              {item().label}
                            </Text>
                            <Text
                              class={`text-[11px] leading-[14px] flex-none ${itemStateTextClass(item().state)}`}
                            >
                              {item().stateLabel}
                            </Text>
                          </View>
                          <If when={Boolean(meta())}>
                            <Text
                              class="text-[11px] leading-[14px] text-muted-foreground tabular-nums truncate"
                              style={{ numberOfLines: 1, textOverflow: "ellipsis" }}
                            >
                              {meta()}
                            </Text>
                          </If>
                        </View>
                      </BaseButton>
                      <If when={entry().canArchive}>
                        <BaseButton
                          testID={`subagent-pill-archive-${item().key}`}
                          accessibilityLabel={trSession(
                            "subagents-archive-item",
                            { name: item().label },
                            host,
                          )}
                          hitSlop={
                            isTouchCompact()
                              ? { top: 8, bottom: 8, left: 6, right: 6 }
                              : undefined
                          }
                          onPress={() => {
                            const key = sessionKey();
                            if (key) archiveSubagentKeys(key, entry().archiveKeys, host);
                          }}
                          class={`flex-none items-center justify-center rounded-[6px] hover:bg-foreground/10 active:bg-foreground/14 ${MOTION_CLASS.iconButton} ${
                            isTouchCompact() ? "w-[26px] h-[26px]" : "w-[20px] h-[20px]"
                          }`}
                        >
                          <Icon name="archive" size={12} tintColor={token("icon")} />
                        </BaseButton>
                      </If>
                    </View>
                  );
                }}
              </Each>
            </Scroll>
          </If>
          <If
            when={
              Boolean(summary()?.error) ||
              (summary()?.omittedCount ?? 0) > 0 ||
              (summary()?.archivedCount ?? 0) > 0
            }
          >
            <View class="border-t border-border/45 pt-1.5 px-1 flex-col gap-1">
              <If when={Boolean(summary()?.error)}>
                <Text class="text-[11px] leading-[14px] text-status-error">
                  {summary()?.error ?? ""}
                </Text>
              </If>
              <If when={(summary()?.omittedCount ?? 0) > 0}>
                <Text class="text-[11px] leading-[14px] text-muted-foreground tabular-nums">
                  {trSession("subagents-pill-omitted", { count: summary()?.omittedCount ?? 0 }, host)}
                </Text>
              </If>
              <If when={(summary()?.archivedCount ?? 0) > 0}>
                <View class="flex-row items-center justify-between gap-2">
                  <Text class="text-[11px] leading-[14px] text-muted-foreground tabular-nums">
                    {trSession(
                      "subagents-archived-summary",
                      { count: summary()?.archivedCount ?? 0 },
                      host,
                    )}
                  </Text>
                  <BaseButton
                    testID="subagents-pill-restore"
                    accessibilityLabel={trSession("subagents-restore-archived", undefined, host)}
                    hitSlop={isTouchCompact() ? { top: 8, bottom: 8, left: 6, right: 6 } : undefined}
                    onPress={() => {
                      const key = sessionKey();
                      if (key) restoreArchivedSubagents(key, host);
                    }}
                    class={`rounded-[6px] px-1.5 py-0.5 hover:bg-foreground/8 active:bg-foreground/12 ${MOTION_CLASS.button}`}
                  >
                    <Text class="text-[11px] leading-[14px] font-medium text-primary">
                      {trSession("subagents-restore-archived", undefined, host)}
                    </Text>
                  </BaseButton>
                </View>
              </If>
            </View>
          </If>
        </View>
      </HoverCard>
    </If>
  );
}
