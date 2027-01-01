import {
  Icon,
  isTouchCompact,
  MOTION_CLASS,
  scaleUiFont,
  scaleUiRole,
  Spinner,
  TYPE,
  unifiedUiFontScale,
  unifiedUiFontStack,
  type IconName,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { SmoothText } from "morino-ui-text/native";
import { cleanup, effect, reduceMotion, Scroll, signal, Text, token, untracked, View } from "nsh";
import { Button as BaseButton, Tooltip } from "nsh/base";
import { trSession } from "../state/i18n";
import {
  dispatchSessionCommand,
  isRowExpanded,
  markLocalRowAnimated,
  toggleRowExpanded,
} from "../state/store";
import type { TranscriptRowDto } from "../state/types";
import { CopyIconButton, ReplyFooter } from "./CopyButton";
import { DisclosureRow, WorkFooterRow } from "./DisclosureRow";
import {
  MESSAGE_ENTER_MS,
  MESSAGE_ENTER_SCALE,
  MESSAGE_ENTER_TRANSLATE_Y,
  SENDING_INDICATOR_DELAY_MS,
  TranscriptScrollContext,
} from "./motion";
import { SectionView, UserAttachmentStrip } from "./SectionView";
import {
  MESSAGE_STYLE,
  MOBILE_STREAM_TYPO,
  mobileIconHitSlop,
  mobileTouchRowMinHeight,
} from "./styles";

/** Animated icon-only action button for failed/unknown user message delivery controls. */
function DeliveryIconButton(props: {
  testID: string;
  icon: IconName;
  label: string;
  tone: "primary" | "neutral" | "danger";
  spinOnPress?: boolean;
  onPress: () => void;
}) {
  const spinTurns = signal(0);
  const hovered = signal(false);

  const toneButtonClass = () => {
    switch (props.tone) {
      case "primary":
        return "bg-primary/10 hover:bg-primary/18 active:bg-primary/26";
      case "danger":
        return "hover:bg-destructive/12 active:bg-destructive/20";
      default:
        return "hover:bg-foreground/8 active:bg-foreground/14";
    }
  };

  const iconTint = () => {
    switch (props.tone) {
      case "primary":
        return token("primary");
      case "danger":
        return token("destructive");
      default:
        return token("icon-active");
    }
  };

  const iconOpacityClass = () => {
    if (props.tone === "primary") return "opacity-100";
    if (isTouchCompact()) return props.tone === "danger" ? "opacity-85" : "opacity-90";
    return `${
      props.tone === "danger" ? "opacity-70" : "opacity-75"
    } group-hover/delivery-btn:opacity-100 group-focus-visible/delivery-btn:opacity-100 transition-opacity duration-[130ms] ease-out motion-reduce:transition-none`;
  };

  const handlePress = () => {
    if (props.spinOnPress && !reduceMotion()) {
      spinTurns.update((n) => n + 1);
    }
    props.onPress();
  };

  return (
    <BaseButton
      testID={props.testID}
      accessibilityLabel={props.label}
      hitSlop={mobileIconHitSlop(36)}
      tooltip={
        isTouchCompact() ? undefined : (
          <Tooltip
            class="rounded-[10px] border border-border/70 bg-popover px-2 py-1 shadow-md"
            startingClass="opacity-0 transition-none"
            endingClass="opacity-0 duration-100 ease-in"
          >
            <Text class={`${TYPE.secondary} text-popover-foreground`} style={scaleUiRole("secondary")}>
              {props.label}
            </Text>
          </Tooltip>
        )
      }
      onMouseEnter={props.spinOnPress ? () => hovered.set(true) : undefined}
      onMouseLeave={props.spinOnPress ? () => hovered.set(false) : undefined}
      onPress={handlePress}
      class={`group/delivery-btn flex-none items-center justify-center rounded-full focus-visible:outline-2 focus-visible:outline-ring transition-[background-color,transform,opacity] duration-[150ms] ease-out hover:scale-[1.06] active:scale-[0.92] motion-reduce:transition-none motion-reduce:hover:scale-100 motion-reduce:active:scale-100 ${toneButtonClass()} ${
        isTouchCompact() ? "w-[36px] h-[36px]" : "w-[26px] h-[26px]"
      }`}
    >
      <View
        class="items-center justify-center"
        style={
          props.spinOnPress && !reduceMotion()
            ? {
                transform: [{ rotate: `${spinTurns() * 360 + (hovered() ? 35 : 0)}deg` }],
                transitionProperty: "transform",
                transitionDuration: hovered() && spinTurns() === 0 ? "180ms" : "320ms",
                transitionTimingFunction: "ease-out",
              }
            : undefined
        }
      >
        <Icon
          name={props.icon}
          size={isTouchCompact() ? 16 : 13}
          tintColor={iconTint()}
          class={iconOpacityClass()}
        />
      </View>
    </BaseButton>
  );
}

/** Right-aligned user prompt bubble with optional attachments, optimistic delivery state, and actions. */
export function UserMessageRow(props: {
  sessionKeyJson: () => string;
  row: () => TranscriptRowDto;
  host?: HostContext;
}) {
  const scrollAnchor = TranscriptScrollContext();
  const attachments = () => props.row().sections.filter((s) => s.hasImage || s.file !== null);
  const textSections = () => props.row().sections.filter((s) => !s.hasImage && s.file === null);
  const copyText = () =>
    textSections()
      .map((s) => s.text)
      .filter((t) => t.length > 0)
      .join("\n\n");

  const bubbleMaxWidth = (): `${number}%` =>
    `${isTouchCompact() ? MESSAGE_STYLE.userMaxWidthMobile : MESSAGE_STYLE.userMaxWidthDesktop}%`;
  const bodyMaxHeight = () =>
    isTouchCompact() ? MESSAGE_STYLE.userMaxHeightMobile : MESSAGE_STYLE.userMaxHeightDesktop;
  const textSignature = () => textSections().map((s) => `${s.key}:${s.text.length}`).join("|");
  const measured = signal<{ id: string; sig: string; height: number }>({
    id: "",
    sig: "",
    height: 0,
  });
  const contentHeight = () => {
    const m = measured();
    return m.id === props.row().id && m.sig === textSignature() ? m.height : 0;
  };
  const overlong = () => contentHeight() > bodyMaxHeight() + 1;
  const expanded = () => isRowExpanded(props.sessionKeyJson(), props.row().id);
  const collapsed = () => overlong() && !expanded();
  const toggleLabel = () =>
    trSession(
      expanded() ? "session-user-message-collapse" : "session-user-message-expand",
      undefined,
      props.host,
    );

  const deliveryState = () => props.row().deliveryState ?? "confirmed";
  const clientMessageId = () => props.row().clientMessageId ?? null;
  const isSending = () => deliveryState() === "sending";
  const isFailed = () => deliveryState() === "failed";
  const isUnknown = () => deliveryState() === "unknown";

  const entered = signal(true);
  const showSendingHint = signal(false);

  let enterTimer: ReturnType<typeof setTimeout> | null = null;
  let sendingTimer: ReturnType<typeof setTimeout> | null = null;
  let lastAnimatedId = "";

  const clearTimers = () => {
    if (enterTimer !== null) {
      clearTimeout(enterTimer);
      enterTimer = null;
    }
    if (sendingTimer !== null) {
      clearTimeout(sendingTimer);
      sendingTimer = null;
    }
  };

  cleanup(clearTimers);

  // Play the enter animation once per optimistic local rowId.
  effect(() => {
    const id = props.row().id;
    const key = props.sessionKeyJson();
    const cid = props.row().clientMessageId;
    if (id === lastAnimatedId) return;
    lastAnimatedId = id;
    if (enterTimer !== null) {
      clearTimeout(enterTimer);
      enterTimer = null;
    }
    if (cid && !reduceMotion() && markLocalRowAnimated(key, id)) {
      untracked(() => entered.set(false));
      enterTimer = setTimeout(() => {
        enterTimer = null;
        if (lastAnimatedId === id) {
          entered.set(true);
        }
      }, 16);
    } else {
      untracked(() => entered.set(true));
    }
  });

  // Delay the subtle "Sending…" indicator by 400ms so fast local confirms never flash.
  effect(() => {
    const state = deliveryState();
    const id = props.row().id;
    const createdAt = props.row().localCreatedAtMs ?? Date.now();
    if (sendingTimer !== null) {
      clearTimeout(sendingTimer);
      sendingTimer = null;
    }
    if (state !== "sending") {
      untracked(() => showSendingHint.set(false));
      return;
    }
    const elapsed = Math.max(0, Date.now() - createdAt);
    const remaining = Math.max(0, SENDING_INDICATOR_DELAY_MS - elapsed);
    if (remaining === 0) {
      untracked(() => showSendingHint.set(true));
      return;
    }
    untracked(() => showSendingHint.set(false));
    sendingTimer = setTimeout(() => {
      sendingTimer = null;
      if (props.row().id === id && (props.row().deliveryState ?? "confirmed") === "sending") {
        showSendingHint.set(true);
      }
    }, remaining);
  });

  const retryAction = () => {
    const cid = clientMessageId();
    if (!cid) return;
    dispatchSessionCommand(
      { type: "retryLocalMessage", sessionKeyJson: props.sessionKeyJson(), clientMessageId: cid },
      props.host,
    );
  };

  const editAction = () => {
    const cid = clientMessageId();
    if (!cid) return;
    dispatchSessionCommand(
      { type: "editLocalMessage", sessionKeyJson: props.sessionKeyJson(), clientMessageId: cid },
      props.host,
    );
  };

  const dismissAction = () => {
    const cid = clientMessageId();
    if (!cid) return;
    dispatchSessionCommand(
      { type: "dismissLocalMessage", sessionKeyJson: props.sessionKeyJson(), clientMessageId: cid },
      props.host,
    );
  };

  const renderTextBody = () => (
    <View
      testID={`session-user-content-${props.row().id}`}
      class={`min-w-0 max-w-full flex-col gap-2 ${
        isTouchCompact() ? "px-[13px] py-[8px]" : "px-[20px] py-[12px]"
      }`}
      onLayout={(e) => {
        const id = props.row().id;
        const sig = textSignature();
        const height = e.bounds.size.height;
        const cur = measured();
        if (cur.id === id && cur.sig === sig && Math.abs(cur.height - height) < 0.5) return;
        measured.set({ id, sig, height });
      }}
    >
      <SmoothText
        text={textSections().map((s) => s.text).join("\n\n")}
        textClass={
          isTouchCompact()
            ? "min-w-0 max-w-full text-[14px] leading-[20px] text-foreground"
            : "min-w-0 max-w-full text-[13.5px] leading-[21.6px] text-foreground"
        }
        fontSize={
          (isTouchCompact() ? MOBILE_STREAM_TYPO.userBubble.size : 13.5) *
          unifiedUiFontScale()
        }
        lineHeight={
          (isTouchCompact() ? MOBILE_STREAM_TYPO.userBubble.lineHeight : 21.6) *
          unifiedUiFontScale()
        }
        fontFamily={unifiedUiFontStack()}
        fontWeight={480}
      />
    </View>
  );

  return (
    <View
      testID={`session-row-user-${props.row().id}`}
      class={`group/user-message w-full min-w-0 flex-col items-end ${isTouchCompact() ? "gap-[2px]" : "gap-[4px]"}`}
      style={
        reduceMotion()
          ? undefined
          : {
              opacity: entered() ? 1 : 0,
              transform: [
                { translateY: entered() ? 0 : MESSAGE_ENTER_TRANSLATE_Y },
                { scale: entered() ? 1 : MESSAGE_ENTER_SCALE },
              ],
              transitionProperty: "opacity, transform",
              transitionDuration: `${MESSAGE_ENTER_MS}ms`,
              transitionTimingFunction: "ease-out",
            }
      }
    >
      <View class="w-full min-w-0 flex-col items-end gap-1.5">
        <If when={attachments().length > 0}>
          <View class="min-w-0" style={{ maxWidth: bubbleMaxWidth() }}>
            <UserAttachmentStrip
              sessionKeyJson={props.sessionKeyJson}
              items={attachments}
              host={props.host}
            />
          </View>
        </If>
        <If when={textSections().length > 0}>
          <View
            testID={`session-user-bubble-${props.row().id}`}
            style={{ maxWidth: bubbleMaxWidth() }}
            class={`min-w-0 flex-col overflow-hidden bg-user-message ${
              isFailed()
                ? "border border-status-error/50"
                : isUnknown()
                  ? "border border-status-warning/50"
                  : "border-[0.5px] border-border"
            } ${
              isTouchCompact()
                ? "rounded-tl-[18px] rounded-tr-[18px] rounded-bl-[18px] rounded-br-[6px]"
                : "rounded-tl-[24px] rounded-tr-[24px] rounded-bl-[24px] rounded-br-[6px]"
            }`}
          >
            <If when={collapsed()} else={renderTextBody()}>
              <Scroll
                testID={`session-user-scroll-${props.row().id}`}
                scrollable={false}
                scrollbar={false}
                fadingEdgeLength={{ start: 0, end: isTouchCompact() ? 22 : 28 }}
                class="min-w-0 max-w-full flex-none"
                style={{ maxHeight: bodyMaxHeight() }}
              >
                {renderTextBody()}
              </Scroll>
            </If>
            <If when={overlong()}>
              <BaseButton
                testID={`session-user-toggle-${props.row().id}`}
                accessibilityLabel={toggleLabel()}
                accessibilityState={{ expanded: expanded() }}
                style={{ minHeight: isTouchCompact() ? mobileTouchRowMinHeight() : 30 }}
                onPress={() => {
                  scrollAnchor?.onDisclosureToggle?.();
                  toggleRowExpanded(props.sessionKeyJson(), props.row().id);
                }}
                class={`w-full flex-row items-center justify-center gap-1.5 border-t border-border/25 text-muted-foreground hover:bg-foreground/5 hover:text-foreground active:bg-foreground/10 focus-visible:bg-foreground/8 transition-colors duration-[130ms] ease-out motion-reduce:transition-none px-3 ${MOTION_CLASS.button}`}
              >
                <Icon
                  name={expanded() ? "chevron-up" : "chevron-down"}
                  size={isTouchCompact() ? 16 : 13}
                  tintColor={token("icon")}
                />
                <Text
                  class={`${
                    isTouchCompact() ? "text-[13px] leading-[18px]" : TYPE.secondary
                  } font-medium`}
                >
                  {toggleLabel()}
                </Text>
              </BaseButton>
            </If>
          </View>
        </If>
      </View>

      <If when={isFailed() || isUnknown()}>
        <View
          testID={`session-user-delivery-${props.row().id}`}
          class="flex-row items-center justify-end gap-1.5 pt-0.5"
        >
          <View class="flex-row items-center gap-1 min-w-0">
            <Icon
              name="alert-circle"
              size={isTouchCompact() ? 14 : 13}
              tintColor={token(isFailed() ? "status-error" : "status-warning")}
            />
            <Text
              testID={`session-user-delivery-label-${props.row().id}`}
              class={`${TYPE.secondary} truncate ${isFailed() ? "text-status-error" : "text-status-warning"}`}
              style={{ numberOfLines: 1 }}
            >
              {trSession(
                isFailed() ? "session-message-failed" : "session-message-unknown-outcome",
                undefined,
                props.host,
              )}
            </Text>
          </View>
          <View class={`flex-row items-center flex-none ${isTouchCompact() ? "gap-1.5" : "gap-1"}`}>
            <If when={isFailed() && Boolean(clientMessageId())}>
              <DeliveryIconButton
                testID={`session-local-retry-${props.row().id}`}
                icon="refresh-cw"
                tone="primary"
                spinOnPress
                label={trSession("session-message-retry", undefined, props.host)}
                onPress={retryAction}
              />
              <DeliveryIconButton
                testID={`session-local-edit-${props.row().id}`}
                icon="pencil"
                tone="neutral"
                label={trSession("session-message-edit", undefined, props.host)}
                onPress={editAction}
              />
            </If>
            <If when={isUnknown() && Boolean(clientMessageId())}>
              <DeliveryIconButton
                testID={`session-local-resend-${props.row().id}`}
                icon="refresh-cw"
                tone="primary"
                spinOnPress
                label={trSession("session-message-resend", undefined, props.host)}
                onPress={retryAction}
              />
            </If>
            <If when={Boolean(clientMessageId())}>
              <DeliveryIconButton
                testID={`session-local-dismiss-${props.row().id}`}
                icon="trash"
                tone="danger"
                label={trSession("session-message-dismiss", undefined, props.host)}
                onPress={dismissAction}
              />
            </If>
          </View>
        </View>
      </If>

      <If when={!isFailed() && !isUnknown()}>
        <View
          testID={`session-user-meta-${props.row().id}`}
          class={`flex-row items-center justify-end ${
            isTouchCompact() ? "min-h-[38px] gap-2 opacity-100" : "h-[26px] gap-1.5"
          } ${
            isTouchCompact()
              ? ""
              : isSending() && showSendingHint()
                ? "opacity-100"
                : "opacity-0 group-hover/user-message:opacity-100 group-focus-within/user-message:opacity-100 transition-opacity duration-[130ms] ease-out motion-reduce:transition-none"
          }`}
        >
          <If when={isSending() && showSendingHint()}>
            <View
              testID={`session-user-sending-${props.row().id}`}
              class="flex-row items-center gap-1"
            >
              <Spinner size={12} tintColor={token("muted-foreground")} />
              <Text class={`${TYPE.secondary} text-muted-foreground`}>
                {trSession("session-message-sending", undefined, props.host)}
              </Text>
            </View>
          </If>
          <If when={!isSending() && Boolean(props.row().sentAtText)}>
            <Text
              class={`${isTouchCompact() ? "text-[11.5px] leading-[15px] text-muted-foreground/85" : `${TYPE.secondary} text-muted-foreground`}`}
              style={{ fontVariant: ["tabular-nums"] }}
            >
              {props.row().sentAtText ?? ""}
            </Text>
          </If>
          <If when={Boolean(copyText() && props.host)}>
            <CopyIconButton
              testID={`session-user-copy-${props.row().id}`}
              label={trSession("session-copy-reply", undefined, props.host)}
              host={props.host}
              onCopy={() => props.host?.daemon.copyText(copyText())}
            />
          </If>
        </View>
      </If>
    </View>
  );
}

/**
 * Renders one projected transcript row. Disclosure state is owned externally
 * in `store.ts` so recycled `<List>` cells never keep stale local state.
 */
export function MessageRowItem(props: {
  sessionKeyJson: () => string;
  row: () => TranscriptRowDto;
  depth?: number;
  host?: HostContext;
}) {
  const depth = props.depth ?? 0;
  const isActivity = () =>
    props.row().group ||
    props.row().disclosure ||
    props.row().presentation === "inset" ||
    props.row().presentation === "notice";

  const renderChild = (
    child: () => TranscriptRowDto,
    nextDepth: number,
  ) => (
    <MessageRowItem
      sessionKeyJson={props.sessionKeyJson}
      row={child}
      depth={nextDepth}
      host={props.host}
    />
  );

  return (
    <View
      class="w-full min-w-0 flex-col"
      style={{
        paddingBottom:
          depth > 0
            ? 0
            : props.row().turnBreakAfter
              ? isTouchCompact()
                ? MESSAGE_STYLE.turnGapMobile
                : MESSAGE_STYLE.turnGapDesktop
              : isTouchCompact()
                ? MESSAGE_STYLE.replyGapMobile
                : MESSAGE_STYLE.replyGapDesktop,
      }}
    >
      <If when={props.row().presentation === "user"}>
        <UserMessageRow
          sessionKeyJson={props.sessionKeyJson}
          row={props.row}
          host={props.host}
        />
      </If>
      <If when={props.row().presentation !== "user" && props.row().workFooter}>
        <WorkFooterRow
          sessionKeyJson={props.sessionKeyJson}
          row={props.row}
          host={props.host}
          renderRow={renderChild}
        />
      </If>
      <If when={props.row().presentation !== "user" && !props.row().workFooter && isActivity()}>
        <DisclosureRow
          sessionKeyJson={props.sessionKeyJson}
          row={props.row}
          depth={depth}
          host={props.host}
          renderRow={renderChild}
        />
      </If>
      <If when={props.row().presentation !== "user" && !props.row().workFooter && !isActivity()}>
        <View
          testID={`session-row-assistant-${props.row().id}`}
          class="w-full min-w-0 flex-col gap-2"
        >
          <Each of={props.row().sections} key={(s) => s.key}>
            {(s) => (
              <SectionView
                sessionKeyJson={props.sessionKeyJson}
                section={s}
                compact={false}
                host={props.host}
              />
            )}
          </Each>
        </View>
      </If>
      <If when={depth === 0 && !props.row().workFooter && Boolean(props.row().replyCopyText)}>
        <ReplyFooter
          rowId={() => props.row().id}
          timestamp={() => props.row().replyTimestamp}
          copyText={() => props.row().replyCopyText}
          host={props.host}
        />
      </If>
    </View>
  );
}
