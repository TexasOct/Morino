import { Button, Icon, isTouchCompact, Spinner, TYPE } from "@morino/kit";
import type { PanelRenderContext } from "@morino/sdk";
import { cleanup, computed, effect, Scroll, Text, token, View } from "nsh";
import { SubagentSteerComposer } from "./composer/SubagentSteerComposer";
import { MESSAGE_STYLE } from "./message";
import { trSession } from "./state/i18n";
import {
  dispatchSessionCommand,
  resourceKeyToSubagentJson,
  useSessionDemand,
  useSubagentSnapshot,
} from "./state/store";
import type { SessionConversationSnapshotDto } from "./state/types";
import { TranscriptView } from "./transcript/TranscriptView";

const mountedSubagentCounts = new Map<string, number>();

function retainSubagentKey(key: string) {
  mountedSubagentCounts.set(key, (mountedSubagentCounts.get(key) ?? 0) + 1);
}

function releaseSubagentKey(key: string, host?: PanelRenderContext["host"]) {
  const next = (mountedSubagentCounts.get(key) ?? 0) - 1;
  if (next > 0) {
    mountedSubagentCounts.set(key, next);
    return;
  }
  mountedSubagentCounts.delete(key);
  dispatchSessionCommand({ type: "uninspectSubagent", subagentKeyJson: key }, host);
}

function extractParentSessionKeyJson(subagentKeyJson: string | null): string | null {
  if (!subagentKeyJson) return null;
  try {
    const parsed = JSON.parse(subagentKeyJson) as { session?: unknown };
    if (parsed && typeof parsed.session === "object" && parsed.session !== null) {
      return JSON.stringify(parsed.session);
    }
  } catch {
    return null;
  }
  return null;
}

/**
 * Retained tiling subagent panel matching `SessionPane`'s reading structure
 * while gating its simplified steer composer strictly on real child steering
 * capability.
 */
export function SubagentPane(props: { ctx: PanelRenderContext }) {
  const subagentKey = () => resourceKeyToSubagentJson(props.ctx.instance().resourceKey);
  const snapshot = useSubagentSnapshot(subagentKey);
  const host = props.ctx.host;

  // Keep the parent session's reading_details alive while this child panel is mounted.
  useSessionDemand(`tsx:subagent:${props.ctx.instance().id}`, () => {
    const parent = snapshot().parentSessionKeyJson;
    return parent.length > 0 ? parent : extractParentSessionKeyJson(subagentKey());
  });

  // Subscribe once per (subagentKey, targetEpoch) and release on unmount when no
  // sibling pane still watches the same child. Live deltas arrive over push.
  let retainedKey: string | null = null;
  let lastSubscribeSig = "";
  let subscribeTimer: ReturnType<typeof setTimeout> | null = null;

  const clearSubscribeTimer = () => {
    if (subscribeTimer !== null) {
      clearTimeout(subscribeTimer);
      subscribeTimer = null;
    }
  };
  cleanup(() => {
    clearSubscribeTimer();
    if (retainedKey !== null) {
      const key = retainedKey;
      retainedKey = null;
      releaseSubagentKey(key, host);
    }
  });

  effect(() => {
    const key = subagentKey();
    if (key !== retainedKey) {
      clearSubscribeTimer();
      lastSubscribeSig = "";
      if (retainedKey !== null) {
        releaseSubagentKey(retainedKey, host);
      }
      retainedKey = key;
      if (key !== null) {
        retainSubagentKey(key);
      }
    }
    const snap = snapshot();
    if (!key) {
      clearSubscribeTimer();
      return;
    }
    if (!snap.observationConnected) {
      clearSubscribeTimer();
      lastSubscribeSig = "";
      return;
    }
    const subSig = `${key}|${snap.targetEpoch}`;
    if (snap.subscribed || snap.inspecting) {
      clearSubscribeTimer();
      lastSubscribeSig = subSig;
      return;
    }
    if (!snap.canInspect || Boolean(snap.inspectionError)) {
      clearSubscribeTimer();
      return;
    }
    if (lastSubscribeSig === subSig) return;
    lastSubscribeSig = subSig;
    clearSubscribeTimer();
    subscribeTimer = setTimeout(() => {
      subscribeTimer = null;
      const latest = snapshot();
      if (
        subagentKey() === key &&
        latest.observationConnected &&
        latest.canInspect &&
        !latest.subscribed &&
        !latest.inspecting &&
        !latest.inspectionError
      ) {
        dispatchSessionCommand({ type: "inspectSubagent", subagentKeyJson: key }, host);
      }
    }, 0);
  });

  const adaptedSnapshot = computed<SessionConversationSnapshotDto>(() => {
    const snap = snapshot();
    return {
      status:
        snap.status === "loading"
          ? "loading"
          : snap.observationConnected
            ? "ready"
            : "disconnected",
      statusMessage: snap.readingNotice,
      sessionKeyJson: snap.subagentKeyJson,
      title: snap.title,
      runtimeState: snap.state,
      agentMarkKey: null,
      readingNamespace: 0,
      incarnation: null,
      publication: snap.publication,
      vcs: null,
      rows: snap.rows,
      history: {
        load: "idle",
        errorCode: null,
        stale: false,
        hasEarlier: false,
        hasNewer: false,
        detached: false,
        pages: 0,
        requestGeneration: 0,
      },
      navigation: {
        canJumpLatest: false,
        following: true,
      },
      composer: null,
    };
  });

  const requestRefresh = () => {
    const key = subagentKey();
    if (!key || !snapshot().canInspect || snapshot().inspecting) return;
    dispatchSessionCommand({ type: "inspectSubagent", subagentKeyJson: key }, host);
  };

  const renderBanner = () => {
    const snap = snapshot();
    if (!snap.inspectionError && !snap.readingLastGood && !snap.readingNotice) {
      return null;
    }
    if (snap.rows.length === 0 && !snap.inspectionError) return null;
    return (
      <View class="w-full min-w-0 flex-col gap-1.5">
        <If when={Boolean(snap.inspectionError)}>
          <View
            testID="subagent-inspection-error"
            class={`flex-row min-w-0 overflow-hidden items-center gap-2 border border-border/50 bg-inset px-3 py-2 ${
              isTouchCompact() ? "rounded-[12px]" : "rounded-[10px]"
            }`}
          >
            <View class="flex-none">
              <Icon name="alert-circle" size={14} tintColor={token("status-error")} />
            </View>
            <Text class={`${TYPE.secondary} text-foreground flex-1 min-w-0`}>
              {snap.inspectionError ?? ""}
            </Text>
            <If when={snap.canInspect}>
              <View class="flex-none">
                <Button
                  testID="subagent-inspection-retry"
                  size="sm"
                  variant="secondary"
                  label={trSession("subagents-refresh", undefined, host)}
                  onPress={requestRefresh}
                />
              </View>
            </If>
          </View>
        </If>
        <If when={!snap.inspectionError && (snap.readingLastGood || Boolean(snap.readingNotice))}>
          <Text class={`w-full min-w-0 ${TYPE.secondary} text-muted-foreground`}>
            {snap.readingNotice ??
              trSession("subagents-refreshing-reading", undefined, host)}
          </Text>
        </If>
      </View>
    );
  };

  const renderEmptyFallback = () => {
    const snap = snapshot();
    if (snap.inspecting || snap.readingStatus === "loading") {
      return (
        <View
          testID="subagent-transcript-loading"
          class="flex-1 flex-row items-center justify-center gap-2"
        >
          <Spinner size={16} />
          <Text class={`${TYPE.bodySmall} text-muted-foreground`}>
            {trSession("session-reading-loading", undefined, host)}
          </Text>
        </View>
      );
    }

    const ev = snap.evidence;
    if (ev && (ev.task || ev.transcript || ev.output)) {
      return (
        <Scroll
          testID="subagent-evidence-view"
          class="flex-1 min-w-0 min-h-0"
          contentClass="px-[16px] py-4 items-center"
        >
          <View
            class="w-full min-w-0 flex-col gap-3"
            style={{ maxWidth: MESSAGE_STYLE.readingMaxWidth }}
          >
            <If when={Boolean(snap.inspectionError)}>
              <View
                testID="subagent-inspection-error"
                class="flex-row min-w-0 overflow-hidden items-center gap-2 rounded-[10px] border border-border/50 bg-inset px-3 py-2"
              >
                <View class="flex-none">
                  <Icon name="alert-circle" size={14} tintColor={token("status-error")} />
                </View>
                <Text class={`${TYPE.secondary} text-foreground flex-1 min-w-0`}>
                  {snap.inspectionError ?? ""}
                </Text>
                <If when={snap.canInspect}>
                  <View class="flex-none">
                    <Button
                      testID="subagent-inspection-retry"
                      size="sm"
                      variant="secondary"
                      label={trSession("subagents-refresh", undefined, host)}
                      onPress={requestRefresh}
                    />
                  </View>
                </If>
              </View>
            </If>
            <If when={Boolean(ev.task && ev.task !== "Unavailable")}>
              <View class="w-full min-w-0 overflow-hidden flex-col gap-1 rounded-[12px] border border-border/45 bg-card/70 px-3.5 py-2.5">
                <Text class={`${TYPE.secondary} font-semibold text-foreground`}>
                  {trSession("subagents-task", undefined, host)}
                </Text>
                <Text class={`w-full min-w-0 ${TYPE.bodySmall} text-foreground`}>{ev.task}</Text>
              </View>
            </If>
            <If when={Boolean(ev.transcript && ev.transcript !== "Unavailable")}>
              <View class="w-full min-w-0 overflow-hidden flex-col gap-1 rounded-[12px] border border-border/45 bg-card/70 px-3.5 py-2.5">
                <Text class={`${TYPE.secondary} font-semibold text-foreground`}>
                  {trSession("subagents-transcript", undefined, host)}
                </Text>
                <Text class={`w-full min-w-0 ${TYPE.bodySmall} text-foreground`}>{ev.transcript}</Text>
              </View>
            </If>
            <If when={Boolean(ev.output && ev.output !== "Unavailable")}>
              <View class="w-full min-w-0 overflow-hidden flex-col gap-1 rounded-[12px] border border-border/45 bg-card/70 px-3.5 py-2.5">
                <Text class={`${TYPE.secondary} font-semibold text-foreground`}>
                  {trSession("subagents-output", undefined, host)}
                </Text>
                <Text class={`w-full min-w-0 ${TYPE.bodySmall} text-foreground`}>{ev.output}</Text>
              </View>
            </If>
          </View>
        </Scroll>
      );
    }

    return (
      <View
        testID="subagent-transcript-empty"
        class="flex-1 flex-col items-center justify-center gap-2 px-6"
      >
        <Icon name="bot" size={18} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.bodySmall} text-muted-foreground text-center`}>
          {snap.readingNotice ?? trSession("subagents-reading-empty", undefined, host)}
        </Text>
        <If when={snap.canInspect}>
          <Button
            testID="subagent-empty-refresh"
            size="sm"
            variant="secondary"
            label={trSession("subagents-refresh", undefined, host)}
            onPress={requestRefresh}
          />
        </If>
      </View>
    );
  };

  return (
    <View
      testID="subagent-pane"
      class="flex-1 w-full h-full flex-col min-w-0 min-h-0"
    >
      <TranscriptView
        snapshot={adaptedSnapshot}
        host={host}
        readOnlyNavigation
        headerBanner={renderBanner}
        emptyFallback={renderEmptyFallback}
      />
      <If when={Boolean(subagentKey())}>
        <SubagentSteerComposer
          subagentKeyJson={() => subagentKey() ?? ""}
          steer={() => snapshot().steer}
          host={host}
        />
      </If>
    </View>
  );
}
