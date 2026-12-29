import {
  Button,
  glassShadow,
  Icon,
  isTouchCompact,
  LAYOUT,
  MOTION_CLASS,
  Spinner,
  TYPE,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { effect, List, signal, Text, token, View, type ListRef } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { trSession } from "../state/i18n";
import { dispatchSessionCommand } from "../state/store";
import type { SessionConversationSnapshotDto, TranscriptRowDto } from "../state/types";
import { ImageLightbox } from "./ImageLightbox";
import {
  MESSAGE_STYLE,
  MessageRowItem,
  TranscriptScrollContext,
  type TranscriptScrollAnchor,
} from "../message";

const AT_LATEST_TOLERANCE = 8;
const DISCLOSURE_HOLD_MS = 300;
const USER_INPUT_GRACE_MS = 300;

/**
 * Virtualized session transcript reading lane with history paging feedback,
 * disconnected/loading states, jump-to-latest control, and image lightbox.
 */
export function TranscriptView(props: {
  snapshot: () => SessionConversationSnapshotDto;
  host?: HostContext;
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

  const hasUserScrollInput = (now: number) =>
    dragging || coasting || now < userInputUntil;

  const syncFollow = (follow: boolean) => {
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
  const atLatest = () => scrolledAwayKey() !== sessionKey();
  const hasOverflow = () => overflowKey() === sessionKey();
  const setAtLatest = (next: boolean) => {
    scrolledAwayKey.set(next ? null : sessionKey());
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

  const dispatchOlder = () => {
    const snap = props.snapshot();
    dispatchSessionCommand(
      {
        type: "requestHistory",
        sessionKeyJson: snap.sessionKeyJson,
        direction: "older",
        trigger: "reader",
        generation: snap.history.requestGeneration,
      },
      props.host,
    );
  };

  const requestEarlier = () => {
    const snap = props.snapshot();
    if (!snap.history.hasEarlier || snap.history.load !== "idle") return;
    if (atLatest() && contentHeight > viewportHeight + AT_LATEST_TOLERANCE) return;
    dispatchOlder();
  };

  const retryEarlier = () => {
    const snap = props.snapshot();
    if (!snap.history.hasEarlier || snap.history.load === "loading") return;
    dispatchOlder();
  };

  const jumpToLatest = () => {
    const snap = props.snapshot();
    const isDetachedOrBehind = snap.history.detached || snap.history.hasNewer;
    dragging = false;
    coasting = false;
    userInputUntil = 0;
    setAtLatest(true);
    programmaticUntil = Date.now() + 400;
    dispatchSessionCommand(
      {
        type: "navigateMessages",
        sessionKeyJson: snap.sessionKeyJson,
        action: isDetachedOrBehind ? "jumpLatest" : "follow",
      },
      props.host,
    );
    listRef?.scrollToEnd({ animated: true });
  };

  const showJumpLatest = () =>
    history().detached ||
    history().hasNewer ||
    (!atLatest() && hasOverflow() && rows().length > 0);

  const columnClass = () => "w-full mx-auto px-[16px]";

  const hasHistoryHeader = () =>
    history().load !== "idle" || history().detached || history().stale;

  const historyHeader = () => (
    <View class={`${columnClass()} items-center py-2`} style={{ maxWidth: MESSAGE_STYLE.readingMaxWidth }}>
      <If when={history().load === "loading"}>
        <View testID="session-history-loading" class="flex-row items-center gap-2 py-1">
          <Spinner size={14} />
          <Text class={`${TYPE.secondary} text-muted-foreground`}>
            {trSession("session-reading-loading", undefined, props.host)}
          </Text>
        </View>
      </If>
      <If when={history().load === "failed"}>
        <View
          testID="session-history-failed"
          class="flex-row items-center gap-3 rounded-[10px] border border-border/50 bg-inset px-3 py-2"
        >
          <Icon name="alert-circle" size={14} tintColor={token("status-error")} />
          <Text class={`${TYPE.secondary} text-foreground`}>
            {trSession("session-error-timeout", undefined, props.host)}
          </Text>
          <Button
            testID="session-history-retry"
            size="sm"
            variant="secondary"
            label={trSession("composer-retry-connection", undefined, props.host)}
            onPress={retryEarlier}
          />
        </View>
      </If>
      <If when={history().detached || history().stale}>
        <Text class={`${TYPE.secondary} text-muted-foreground py-1`}>
          {trSession("session-error-state-changed", undefined, props.host)}
        </Text>
      </If>
    </View>
  );

  return (
    <View class="relative flex-1 min-w-0 min-h-0 flex-col">
      <If when={props.snapshot().status === "disconnected"}>
        <View
          testID="session-disconnected-empty"
          class="flex-1 flex-col items-center justify-center gap-3 px-6"
        >
          <Icon name="message-square" size={28} tintColor={token("icon")} />
          <Text class={`${TYPE.heading} font-semibold text-foreground text-center`}>
            {trSession("shell-not-connected", undefined, props.host)}
          </Text>
          <Text class={`${TYPE.bodySmall} text-muted-foreground text-center`} style={{ maxWidth: 340 }}>
            {props.snapshot().statusMessage ||
              trSession("navigator-host-connection-closed", undefined, props.host)}
          </Text>
          <If when={Boolean(props.host)}>
            <Button
              testID="session-connect-host"
              variant="primary"
              label={trSession("navigator-pair-connect-host", undefined, props.host)}
              onPress={() => {
                void props.host?.actions.dispatch({ type: "RequestManageHosts" });
              }}
            />
          </If>
        </View>
      </If>

      <If when={props.snapshot().status === "loading" && rows().length === 0}>
        <View
          testID="session-transcript-loading"
          class="flex-1 flex-row items-center justify-center gap-2"
        >
          <Spinner size={16} />
          <Text class={`${TYPE.bodySmall} text-muted-foreground`}>
            {trSession("session-reading-loading", undefined, props.host)}
          </Text>
        </View>
      </If>

      <If when={props.snapshot().status !== "disconnected" && !(props.snapshot().status === "loading" && rows().length === 0)}>
        <TranscriptScrollContext.Provider value={scrollAnchor}>
          <List<TranscriptRowDto>
            ref={(node) => {
              listRef = node;
            }}
            testID="session-transcript-list"
            class="flex-1 min-w-0 min-h-0"
            contentClass={isTouchCompact() ? "pt-1 pb-3" : "pt-4 pb-4"}
            bounces={false}
            fadingEdgeLength={{
              start: LAYOUT.readingFadeTop,
              end: LAYOUT.readingFadeBottom,
            }}
            each={rows()}
            keyExtractor={(row) => row.id}
            initialScrollAtEnd
            header={hasHistoryHeader() ? historyHeader() : undefined}
            onLoadMoreAtStart={requestEarlier}
            onWheel={(e) => {
              if (contentHeight <= viewportHeight + AT_LATEST_TOLERANCE) return;
              const now = Date.now();
              userInputUntil = now + USER_INPUT_GRACE_MS;
              if (e.delta.y < 0) {
                programmaticUntil = 0;
                if (atLatest()) {
                  setAtLatest(false);
                  syncFollow(false);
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
              contentHeight = e.contentSize.height;
              viewportHeight = e.size.height;

              const scrollable = e.contentSize.height > e.size.height + AT_LATEST_TOLERANCE;
              overflowKey.set(scrollable ? sessionKey() : null);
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
            class={`items-center justify-center rounded-full ${MOTION_CLASS.iconButton} ${
              isTouchCompact() ? "w-[44px] h-[44px]" : "w-[30px] h-[30px]"
            }`}
          >
            <View
              class={`items-center justify-center rounded-full bg-popover border border-border/55 hover:bg-foreground/6 transition-colors duration-[130ms] ease-out motion-reduce:transition-none ${
                isTouchCompact() ? "w-[34px] h-[34px]" : "w-[30px] h-[30px]"
              }`}
              style={{ boxShadow: glassShadow() }}
            >
              <Icon
                name="arrow-down"
                size={isTouchCompact() ? 18 : 15}
                tintColor={token("icon-active")}
              />
            </View>
          </BaseButton>
        </View>
      </If>

      <ImageLightbox host={props.host} />
    </View>
  );
}
