import {
  Button,
  glassOverlayShadow,
  Icon,
  isTouchCompact,
  LAYOUT,
  MOTION_CLASS,
  RESPONSIVE,
  Spinner,
  TYPE,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import {
  cleanup,
  effect,
  keyboardFrame,
  List,
  platform,
  signal,
  Text,
  token,
  View,
  type JSX,
  type ListRef,
} from "nsh";
import { Button as BaseButton } from "nsh/base";
import { trSession } from "../state/i18n";
import { dispatchSessionCommand } from "../state/store";
import type { SessionConversationSnapshotDto, TranscriptRowDto } from "../state/types";
import {
  ActivityDetailContext,
  ActivityDetailSheet,
  MESSAGE_STYLE,
  MessageRowItem,
  mobileMinTouchTarget,
  TranscriptScrollContext,
  type ActivityDetailController,
  type ActivityDetailTarget,
  type TranscriptScrollAnchor,
} from "../message";

const AT_LATEST_TOLERANCE = 8;
const DISCLOSURE_HOLD_MS = 300;
const USER_INPUT_GRACE_MS = 300;
const START_LOAD_THRESHOLD = 0.25;
const MANUAL_SCROLL_START_THRESHOLD_MIN = 96;
const MAX_AUTO_VIEWPORT_FILLS = 4;
const UNDERFLOW_FILL_DEBOUNCE_MS = 120;
const MANUAL_LOAD_DEDUP_MS = 400;

/**
 * Virtualized session transcript reading lane with history paging feedback,
 * disconnected/loading states, jump-to-latest control, and image lightbox.
 */
export function TranscriptView(props: {
  snapshot: () => SessionConversationSnapshotDto;
  host?: HostContext;
  readOnlyNavigation?: boolean;
  headerBanner?: () => JSX.Element | null;
  emptyFallback?: () => JSX.Element | null;
}) {
  let listRef: ListRef | null = null;
  let scrollOffsetY = 0;
  let contentHeight = 0;
  let viewportHeight = 0;
  let programmaticUntil = 0;
  let disclosureHoldUntil = 0;
  let dragging = false;
  let coasting = false;
  let userInputUntil = 0;
  let lastSessionKey = "";
  let lastPublication = -1;
  let lastLocalTailId = "";
  let autoFillCount = 0;
  let lastAutoFillScope = "";
  let underflowTimer: ReturnType<typeof setTimeout> | null = null;
  let lastManualRequestScope = "";
  let lastManualRequestAt = 0;

  const clearUnderflowTimer = () => {
    if (underflowTimer !== null) {
      clearTimeout(underflowTimer);
      underflowTimer = null;
    }
  };
  cleanup(clearUnderflowTimer);

  const historyScopeKey = (snap: SessionConversationSnapshotDto) =>
    `${snap.sessionKeyJson}:${snap.history.requestGeneration}:${snap.history.pages}:${snap.rows.length}`;

  const hasUserScrollInput = (now: number) =>
    dragging || coasting || now < userInputUntil;

  const syncFollow = (follow: boolean) => {
    if (props.readOnlyNavigation) return;
    const snap = props.snapshot();
    if (!snap.history.detached && !snap.history.hasNewer) {
      dispatchSessionCommand(
        {
          type: "navigateMessages",
          sessionKeyJson: snap.sessionKeyJson,
          action: follow ? "follow" : "unfollow",
        },
        props.host,
      );
    }
  };
  const sessionKey = () => props.snapshot().sessionKeyJson;
  const history = () => props.snapshot().history;
  const rows = () => props.snapshot().rows;

  const scrolledAwayKey = signal<string | null>(null);
  const overflowKey = signal<string | null>(null);
  const underflowKey = signal<string | null>(null);
  const inspectedEntry = signal<{ sessionKey: string; target: ActivityDetailTarget } | null>(null);
  const inspectedItem = () => {
    const entry = inspectedEntry();
    return entry && entry.sessionKey === sessionKey() ? entry.target : null;
  };
  const atLatest = () => scrolledAwayKey() !== sessionKey();
  const hasOverflow = () => overflowKey() === sessionKey();
  const setAtLatest = (next: boolean) => {
    scrolledAwayKey.set(next ? null : sessionKey());
  };

  const updateGeometry = (nextContentHeight: number, nextViewportHeight: number) => {
    const prevContentHeight = contentHeight;
    const wasScrollable =
      viewportHeight > 0 && contentHeight > viewportHeight + AT_LATEST_TOLERANCE;
    contentHeight = nextContentHeight;
    viewportHeight = nextViewportHeight;
    const key = sessionKey();
    const scrollable = viewportHeight > 0 && contentHeight > viewportHeight + AT_LATEST_TOLERANCE;
    const underflow =
      viewportHeight > 0 &&
      contentHeight > 0 &&
      contentHeight <= viewportHeight + AT_LATEST_TOLERANCE;
    overflowKey.set(scrollable ? key : null);
    underflowKey.set(underflow ? key : null);
    if (scrollable) {
      autoFillCount = 0;
      lastAutoFillScope = "";
      clearUnderflowTimer();
    }
    if (
      Date.now() < disclosureHoldUntil &&
      wasScrollable &&
      atLatest() &&
      scrollable &&
      nextContentHeight > prevContentHeight + AT_LATEST_TOLERANCE &&
      nextContentHeight - (Math.max(0, scrollOffsetY) + nextViewportHeight) > AT_LATEST_TOLERANCE
    ) {
      setAtLatest(false);
      syncFollow(false);
    } else if (!scrollable && !atLatest() && !history().detached && !history().hasNewer) {
      setAtLatest(true);
      syncFollow(true);
    }
  };

  const detailController: ActivityDetailController = {
    openItem: (row) => {
      inspectedEntry.set({
        sessionKey: sessionKey(),
        target: { rowId: row.id, fallbackRow: row },
      });
    },
  };

  const scrollAnchor: TranscriptScrollAnchor = {
    listRef: () => listRef,
    atBottomWithSurplus: () =>
      contentHeight > viewportHeight + 4 &&
      contentHeight - (scrollOffsetY + viewportHeight) <= 24,
    scrollBy: (delta) => {
      if (!listRef || delta <= 0) return;
      const next = Math.max(0, scrollOffsetY + delta);
      scrollOffsetY = next;
      programmaticUntil = Date.now() + 200;
      listRef.scrollToOffset({ offset: next, animated: false });
    },
    scrollToEnd: () => {
      programmaticUntil = Date.now() + 250;
      listRef?.scrollToEnd({ animated: false });
    },
    onDisclosureToggle: () => {
      disclosureHoldUntil = Date.now() + DISCLOSURE_HOLD_MS;
    },
  };

  // Reset non-reactive scroll tracking refs when switching sessions.
  effect(() => {
    const key = sessionKey();
    if (key === lastSessionKey) return;
    lastSessionKey = key;
    scrollOffsetY = 0;
    contentHeight = 0;
    viewportHeight = 0;
    programmaticUntil = 0;
    disclosureHoldUntil = 0;
    dragging = false;
    coasting = false;
    userInputUntil = 0;
    lastPublication = -1;
    lastLocalTailId = "";
    autoFillCount = 0;
    lastAutoFillScope = "";
    lastManualRequestScope = "";
    lastManualRequestAt = 0;
    clearUnderflowTimer();
  });

  // Clear manual request dedup when history state advances so subsequent pulls trigger immediately.
  effect(() => {
    sessionKey();
    history().load;
    history().pages;
    rows().length;
    lastManualRequestScope = "";
  });

  // Pin to tail when live content updates while following (skip initial mount, older paging, user scroll, or disclosure hold).
  // Smoothly scroll to end when the user sends a new optimistic local message.
  effect(() => {
    const snap = props.snapshot();
    const pub = snap.publication;
    const rowCount = snap.rows.length;
    if (pub === lastPublication) return;
    const prevPub = lastPublication;
    lastPublication = pub;
    const tail = rowCount > 0 ? snap.rows[rowCount - 1] : null;
    const isNewLocalSend =
      tail !== null &&
      tail.presentation === "user" &&
      tail.deliveryState === "sending" &&
      tail.id !== lastLocalTailId;
    if (isNewLocalSend && tail) {
      lastLocalTailId = tail.id;
      const now = Date.now();
      dragging = false;
      coasting = false;
      userInputUntil = 0;
      const isDetachedOrBehind = snap.history.detached || snap.history.hasNewer;
      if (!atLatest() || isDetachedOrBehind) {
        setAtLatest(true);
        dispatchSessionCommand(
          {
            type: "navigateMessages",
            sessionKeyJson: snap.sessionKeyJson,
            action: isDetachedOrBehind ? "jumpLatest" : "follow",
          },
          props.host,
        );
      }
      programmaticUntil = now + 450;
      listRef?.scrollToEnd({ animated: true });
      return;
    }
    if (prevPub === -1) return;
    const now = Date.now();
    if (
      atLatest() &&
      !hasUserScrollInput(now) &&
      snap.history.load === "idle" &&
      !snap.history.detached &&
      !snap.history.hasNewer &&
      rowCount > 0 &&
      now >= disclosureHoldUntil
    ) {
      programmaticUntil = now + 250;
      listRef?.scrollToEnd({ animated: false });
    }
  });

  // Keep the latest message visible above the composer when the mobile software keyboard opens.
  effect(() => {
    const kb = keyboardFrame().height;
    if (platform.desktop || kb <= 0) return;
    const snap = props.snapshot();
    if (
      atLatest() &&
      !snap.history.detached &&
      !snap.history.hasNewer &&
      snap.rows.length > 0
    ) {
      programmaticUntil = Date.now() + 350;
      listRef?.scrollToEnd({ animated: false });
    }
  });

  const dispatchOlder = (trigger: "reader" | "viewportFill" = "reader") => {
    if (props.readOnlyNavigation) return;
    const snap = props.snapshot();
    dispatchSessionCommand(
      {
        type: "requestHistory",
        sessionKeyJson: snap.sessionKeyJson,
        direction: "older",
        trigger,
        generation: snap.history.requestGeneration,
      },
      props.host,
    );
  };

  const requestEarlierThrottled = (trigger: "reader" | "viewportFill" = "reader") => {
    if (props.readOnlyNavigation) return;
    const snap = props.snapshot();
    if (!snap.history.hasEarlier || snap.history.load !== "idle") return;
    if (trigger === "reader" && atLatest() && contentHeight > viewportHeight + AT_LATEST_TOLERANCE) {
      return;
    }
    const scope = historyScopeKey(snap);
    const now = Date.now();
    if (scope === lastManualRequestScope && now - lastManualRequestAt < MANUAL_LOAD_DEDUP_MS) {
      return;
    }
    lastManualRequestScope = scope;
    lastManualRequestAt = now;
    dispatchOlder(trigger);
  };

  const requestEarlier = () => {
    const snap = props.snapshot();
    const underflow = contentHeight <= viewportHeight + AT_LATEST_TOLERANCE;
    if (underflow && !hasUserScrollInput(Date.now())) {
      if (
        props.readOnlyNavigation ||
        snap.status !== "ready" ||
        snap.rows.length === 0 ||
        !snap.history.hasEarlier ||
        snap.history.load !== "idle" ||
        snap.history.detached ||
        snap.history.hasNewer ||
        autoFillCount >= MAX_AUTO_VIEWPORT_FILLS
      ) {
        return;
      }
      const scope = historyScopeKey(snap);
      if (scope === lastAutoFillScope) return;
      clearUnderflowTimer();
      autoFillCount += 1;
      lastAutoFillScope = scope;
      requestEarlierThrottled("viewportFill");
      return;
    }
    requestEarlierThrottled("reader");
  };

  const loadEarlierManual = () => {
    if (props.readOnlyNavigation) return;
    const snap = props.snapshot();
    if (!snap.history.hasEarlier || snap.history.load !== "idle") return;
    lastManualRequestScope = historyScopeKey(snap);
    lastManualRequestAt = Date.now();
    dispatchOlder("reader");
  };

  const retryEarlier = () => {
    if (props.readOnlyNavigation) return;
    const snap = props.snapshot();
    if (!snap.history.hasEarlier || snap.history.load === "loading") return;
    dispatchOlder("reader");
  };

  // Automatically backfill earlier pages when collapsed rows leave the viewport underfilled.
  effect(() => {
    const snap = props.snapshot();
    const isUnderflow = underflowKey() === snap.sessionKeyJson;
    const hasEarlier = snap.history.hasEarlier;
    const load = snap.history.load;
    const pages = snap.history.pages;
    const detached = snap.history.detached;
    const hasNewer = snap.history.hasNewer;
    const rowCount = snap.rows.length;
    const reqGen = snap.history.requestGeneration;
    const status = snap.status;

    clearUnderflowTimer();
    if (
      props.readOnlyNavigation ||
      status !== "ready" ||
      rowCount === 0 ||
      !hasEarlier ||
      load !== "idle" ||
      detached ||
      hasNewer ||
      !isUnderflow ||
      autoFillCount >= MAX_AUTO_VIEWPORT_FILLS
    ) {
      return;
    }
    const scope = `${snap.sessionKeyJson}:${reqGen}:${pages}:${rowCount}`;
    if (scope === lastAutoFillScope) return;
    underflowTimer = setTimeout(() => {
      underflowTimer = null;
      const fresh = props.snapshot();
      const stillUnderflow =
        viewportHeight > 0 &&
        contentHeight > 0 &&
        contentHeight <= viewportHeight + AT_LATEST_TOLERANCE;
      if (
        props.readOnlyNavigation ||
        fresh.status !== "ready" ||
        fresh.rows.length === 0 ||
        !fresh.history.hasEarlier ||
        fresh.history.load !== "idle" ||
        fresh.history.detached ||
        fresh.history.hasNewer ||
        !stillUnderflow ||
        autoFillCount >= MAX_AUTO_VIEWPORT_FILLS
      ) {
        return;
      }
      const freshScope = historyScopeKey(fresh);
      if (freshScope === lastAutoFillScope) return;
      if (
        freshScope === lastManualRequestScope &&
        Date.now() - lastManualRequestAt < MANUAL_LOAD_DEDUP_MS
      ) {
        return;
      }
      autoFillCount += 1;
      lastAutoFillScope = freshScope;
      lastManualRequestScope = freshScope;
      lastManualRequestAt = Date.now();
      dispatchOlder("viewportFill");
    }, UNDERFLOW_FILL_DEBOUNCE_MS);
  });

  const jumpToLatest = () => {
    const snap = props.snapshot();
    const isDetachedOrBehind = snap.history.detached || snap.history.hasNewer;
    dragging = false;
    coasting = false;
    userInputUntil = 0;
    setAtLatest(true);
    programmaticUntil = Date.now() + 400;
    if (!props.readOnlyNavigation) {
      dispatchSessionCommand(
        {
          type: "navigateMessages",
          sessionKeyJson: snap.sessionKeyJson,
          action: isDetachedOrBehind ? "jumpLatest" : "follow",
        },
        props.host,
      );
    }
    listRef?.scrollToEnd({ animated: true });
  };

  const showJumpLatest = () =>
    history().detached ||
    history().hasNewer ||
    (!atLatest() && hasOverflow() && rows().length > 0);

  const columnClass = () => "w-full min-w-0 mx-auto px-[16px]";

  const showLoadEarlier = () =>
    !props.readOnlyNavigation &&
    history().hasEarlier &&
    history().load === "idle" &&
    !history().detached &&
    !history().stale;

  const hasHistoryHeader = () =>
    Boolean(props.headerBanner?.()) ||
    showLoadEarlier() ||
    history().load !== "idle" ||
    history().detached ||
    history().stale;

  const historyHeader = () => (
    <View class={`${columnClass()} items-center py-2 gap-1.5`} style={{ maxWidth: MESSAGE_STYLE.readingMaxWidth }}>
      <If when={Boolean(props.headerBanner?.())}>
        {props.headerBanner?.()}
      </If>
      <If when={showLoadEarlier()}>
        <View class="py-0.5">
          <Button
            testID="session-history-load-earlier"
            size="sm"
            variant="ghost"
            label={trSession("session-history-load-earlier", undefined, props.host)}
            onPress={loadEarlierManual}
          />
        </View>
      </If>
      <If when={history().load === "loading"}>
        <View testID="session-history-loading" class="flex-row items-center gap-2 py-1">
          <Spinner size={14} />
          <Text class={`${TYPE.secondary} text-muted-foreground`}>
            {trSession("session-history-loading", undefined, props.host)}
          </Text>
        </View>
      </If>
      <If when={history().load === "failed"}>
        <View
          testID="session-history-failed"
          class={`flex-row items-center gap-3 border border-border/50 bg-inset px-3 py-2 ${
            isTouchCompact() ? "w-full max-w-full rounded-[12px]" : "rounded-[10px]"
          }`}
        >
          <Icon name="alert-circle" size={14} tintColor={token("status-error")} />
          <Text
            class={`${TYPE.secondary} text-foreground ${isTouchCompact() ? "flex-1 min-w-0" : ""}`}
          >
            {trSession("session-error-timeout", undefined, props.host)}
          </Text>
          <View class="flex-none">
            <Button
              testID="session-history-retry"
              size="sm"
              variant="secondary"
              label={trSession("composer-retry-connection", undefined, props.host)}
              onPress={retryEarlier}
            />
          </View>
        </View>
      </If>
      <If when={history().detached || history().stale}>
        <Text class={`${TYPE.secondary} text-muted-foreground py-1`}>
          {trSession("session-error-state-changed", undefined, props.host)}
        </Text>
      </If>
    </View>
  );

  const emptyTranscript = () =>
    props.emptyFallback
      ? rows().length === 0
      : rows().length === 0 &&
        (props.snapshot().status === "loading" || props.snapshot().status === "disconnected");

  const disconnectedIdle = () =>
    props.snapshot().status === "disconnected" ||
    props.host?.daemon.linkPhase() === "disconnected";

  return (
    <View class="relative flex-1 min-w-0 min-h-0 flex-col">
      <If when={emptyTranscript()}>
        <If
          when={Boolean(props.emptyFallback)}
          else={
            <If
              when={disconnectedIdle()}
              else={
                <View
                  testID="session-transcript-loading"
                  class="flex-1 flex-row items-center justify-center gap-2"
                >
                  <Spinner size={16} />
                  <Text class={`${TYPE.bodySmall} text-muted-foreground`}>
                    {trSession("session-reading-loading", undefined, props.host)}
                  </Text>
                </View>
              }
            >
              <View
                testID="session-transcript-empty"
                class="flex-1 flex-row items-center justify-center gap-2 px-6"
              >
                <Icon name="message-square" size={16} tintColor={token("muted-foreground")} />
                <Text class={`${TYPE.bodySmall} text-muted-foreground text-center`}>
                  {trSession("session-error-disconnected", undefined, props.host)}
                </Text>
              </View>
            </If>
          }
        >
          {props.emptyFallback?.()}
        </If>
      </If>

      <If when={!emptyTranscript()}>
        <ActivityDetailContext.Provider value={detailController}>
          <TranscriptScrollContext.Provider value={scrollAnchor}>
            <List<TranscriptRowDto>
              ref={(node) => {
                listRef = node;
              }}
              testID="session-transcript-list"
              class="flex-1 min-w-0 min-h-0"
              contentClass={isTouchCompact() ? "pt-3.5 pb-5" : "pt-4 pb-6"}
            bounces={false}
            keyboardDismissMode={isTouchCompact() ? "interactive" : undefined}
            fadingEdgeLength={{
              start: LAYOUT.readingFadeTop,
              end: LAYOUT.readingFadeBottom,
            }}
            each={rows()}
            keyExtractor={(row) => row.id}
            initialScrollAtEnd
            loadMoreAtStartThreshold={START_LOAD_THRESHOLD}
            header={hasHistoryHeader() ? historyHeader() : undefined}
            onLayout={(e) => {
              updateGeometry(contentHeight, e.bounds.size.height);
            }}
            onContentSizeChange={(e) => {
              updateGeometry(e.size.height, viewportHeight);
            }}
            onLoadMoreAtStart={requestEarlier}
            onWheel={(e) => {
              if (contentHeight <= viewportHeight + AT_LATEST_TOLERANCE) {
                if (e.delta.y < 0) {
                  requestEarlierThrottled("reader");
                }
                return;
              }
              const now = Date.now();
              userInputUntil = now + USER_INPUT_GRACE_MS;
              if (e.delta.y < 0) {
                programmaticUntil = 0;
                if (atLatest()) {
                  setAtLatest(false);
                  syncFollow(false);
                }
                const startThreshold = Math.max(
                  viewportHeight * START_LOAD_THRESHOLD,
                  MANUAL_SCROLL_START_THRESHOLD_MIN,
                );
                if (scrollOffsetY <= startThreshold) {
                  requestEarlierThrottled("reader");
                }
              }
            }}
            onScrollDragStart={() => {
              dragging = true;
              coasting = false;
              userInputUntil = Date.now() + USER_INPUT_GRACE_MS;
              programmaticUntil = 0;
            }}
            onScrollDragEnd={() => {
              dragging = false;
              userInputUntil = Date.now() + USER_INPUT_GRACE_MS;
            }}
            onMomentumStart={() => {
              coasting = true;
              userInputUntil = Date.now() + USER_INPUT_GRACE_MS;
            }}
            onMomentumEnd={() => {
              coasting = false;
            }}
            onScroll={(e) => {
              const prevOffsetY = scrollOffsetY;
              scrollOffsetY = e.offset.y;
              updateGeometry(e.contentSize.height, e.size.height);

              const scrollable = e.contentSize.height > e.size.height + AT_LATEST_TOLERANCE;
              const clampedOffsetY = Math.max(0, e.offset.y);
              const remaining = scrollable
                ? Math.max(0, e.contentSize.height - (clampedOffsetY + e.size.height))
                : 0;
              const nowAtLatest = !scrollable || remaining <= AT_LATEST_TOLERANCE;
              const now = Date.now();

              // Upward movement is always reader intent — never ignore it during programmatic tail-pinning.
              if (e.offset.y < prevOffsetY - 1) {
                programmaticUntil = 0;
              }

              if (now < programmaticUntil && !hasUserScrollInput(now)) {
                if (nowAtLatest) {
                  programmaticUntil = 0;
                } else {
                  return;
                }
              }

              if (nowAtLatest !== atLatest()) {
                setAtLatest(nowAtLatest);
                syncFollow(nowAtLatest);
              }

              const startThreshold = Math.max(
                e.size.height * START_LOAD_THRESHOLD,
                MANUAL_SCROLL_START_THRESHOLD_MIN,
              );
              if (
                scrollable &&
                e.offset.y < prevOffsetY - 1 &&
                !nowAtLatest &&
                clampedOffsetY <= startThreshold
              ) {
                requestEarlierThrottled("reader");
              }
            }}
          >
            {(row) => (
              <View class={columnClass()} style={{ maxWidth: MESSAGE_STYLE.readingMaxWidth }}>
                <MessageRowItem
                  sessionKeyJson={sessionKey}
                  row={row}
                  host={props.host}
                />
              </View>
            )}
          </List>
        </TranscriptScrollContext.Provider>
        </ActivityDetailContext.Provider>
      </If>

      <If when={showJumpLatest()}>
        <View
          class="absolute left-0 right-0 items-center"
          style={{ bottom: 12, pointerEvents: "box-none" }}
        >
          <BaseButton
            testID="session-jump-latest"
            accessibilityLabel={trSession("session-jump-latest", undefined, props.host)}
            onPress={jumpToLatest}
            style={{
              width: isTouchCompact() ? mobileMinTouchTarget() : 32,
              height: isTouchCompact() ? mobileMinTouchTarget() : 32,
            }}
            class={`items-center justify-center rounded-full ${MOTION_CLASS.iconButton}`}
          >
            <View
              class={`items-center justify-center rounded-full bg-popover border-[0.5px] border-glass-edge hover:bg-foreground/6 transition-colors duration-[130ms] ease-out motion-reduce:transition-none ${
                isTouchCompact() ? "w-[38px] h-[38px]" : "w-[32px] h-[32px]"
              }`}
              style={{ boxShadow: glassOverlayShadow("menu") }}
            >
              <Icon
                name="arrow-down"
                size={isTouchCompact() ? RESPONSIVE.mobileIconMd : 15}
                tintColor={token("icon-active")}
              />
            </View>
          </BaseButton>
        </View>
      </If>

      <ActivityDetailSheet
        target={inspectedItem}
        rows={rows}
        sessionKeyJson={sessionKey}
        onClose={() => inspectedEntry.set(null)}
        host={props.host}
      />
    </View>
  );
}
