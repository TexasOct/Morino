import {
  Badge,
  Icon,
  ICON_SIZE,
  isTouchCompact,
  MOTION_CLASS,
  scaleMonoFont,
  scaleUiFont,
  TYPE,
  WaveDots,
  type IconName,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import {
  batch,
  cleanup,
  effect,
  reduceMotion,
  Scroll,
  signal,
  Text,
  token,
  untracked,
  View,
  type ViewRef,
  type ViewStyle,
} from "nsh";
import { Button as BaseButton } from "nsh/base";
import { trSession } from "../state/i18n";
import { isRowExpanded, toggleRowExpanded } from "../state/store";
import type { TranscriptRowDto } from "../state/types";
import { ActivityDetailContext } from "./ActivityDetailSheet";
import { CopyIconButton } from "./CopyButton";
import { LiveWorkClock } from "./LiveWorkClock";
import {
  DISCLOSURE_COLLAPSE_MS,
  DISCLOSURE_SETTLE_MS,
  DISCLOSURE_SPRING,
  revealIsUpward,
  TranscriptScrollContext,
} from "./motion";
import { SectionView } from "./SectionView";
import {
  disclosureIconName,
  iconToneToken,
  MESSAGE_STYLE,
  MOBILE_STREAM_TYPO,
  mobilePillHitSlop,
  outcomeToneToken,
  resolveRowVisual,
  statusToneClass,
  titleToneClass,
} from "./styles";

function useDisclosureReveal(opts: {
  rowId: () => string;
  disclosable: () => boolean;
  expanded: () => boolean;
  isGroup: () => boolean;
  hasContent: () => boolean;
}) {
  const initialExpanded = untracked(() => !opts.disclosable() || opts.expanded());
  const visited = signal(initialExpanded);
  const animating = signal(false);
  const heldHeight = signal<number | null>(null);

  let revealRef: ViewRef | null = null;
  let headerRef: ViewRef | null = null;
  let lastRowId = untracked(() => opts.rowId());
  let shown = untracked(() => opts.expanded());
  let openHeight = 0;
  let upwardOpen = false;
  let lastRevealHeight = 0;
  let generation = 0;
  let timerId: ReturnType<typeof setTimeout> | null = null;
  let intervalId: ReturnType<typeof setInterval> | null = null;

  const cancelTimers = () => {
    generation += 1;
    if (timerId !== null) {
      clearTimeout(timerId);
      timerId = null;
    }
    if (intervalId !== null) {
      clearInterval(intervalId);
      intervalId = null;
    }
  };

  cleanup(cancelTimers);

  effect(() => {
    const id = opts.rowId();
    const isDisclosable = opts.disclosable();
    const isOpen = opts.expanded();
    const isGroup = opts.isGroup();
    const anchor = TranscriptScrollContext();

    // Cell-recycling guard: reset local animation state cleanly for a different row.
    if (id !== lastRowId) {
      cancelTimers();
      lastRowId = id;
      shown = isOpen;
      openHeight = 0;
      upwardOpen = false;
      lastRevealHeight = 0;
      untracked(() => {
        visited.set(!isDisclosable || isOpen);
        animating.set(false);
        heldHeight.set(null);
      });
      return;
    }

    if (isOpen && !untracked(() => visited())) {
      untracked(() => visited.set(true));
    }

    if (!isDisclosable) {
      shown = isOpen;
      upwardOpen = false;
      lastRevealHeight = 0;
      untracked(() => {
        animating.set(false);
        heldHeight.set(null);
      });
      return;
    }

    if (shown === isOpen) return;
    shown = isOpen;
    cancelTimers();

    if (reduceMotion()) {
      upwardOpen = false;
      lastRevealHeight = 0;
      untracked(() => {
        animating.set(false);
        heldHeight.set(null);
      });
      return;
    }

    const gen = generation;
    anchor?.onDisclosureToggle?.();
    if (isOpen) {
      upwardOpen = false;
      lastRevealHeight = 0;
      if (isGroup && anchor) {
        untracked(() => {
          heldHeight.set(0);
          animating.set(true);
        });
        const list = anchor.listRef();
        void Promise.all([
          headerRef?.measure() ?? Promise.resolve(null),
          list?.measure() ?? Promise.resolve(null),
        ]).then(([headerM, listM]) => {
          if (gen !== generation || !untracked(() => opts.expanded()) || !untracked(() => animating())) {
            return;
          }
          const belowMiddle =
            headerM !== null &&
            listM !== null &&
            revealIsUpward(
              headerM.pagePosition.y + headerM.bounds.size.height,
              listM.pagePosition.y,
              listM.bounds.size.height,
            );
          upwardOpen = belowMiddle;
          lastRevealHeight = 0;
          // Register the spring before lifting the zero-height hold so no frame pops open.
          revealRef?.animateLayout(DISCLOSURE_SPRING);
          heldHeight.set(null);
          timerId = setTimeout(() => {
            if (gen !== generation) return;
            timerId = null;
            upwardOpen = false;
            animating.set(false);
          }, DISCLOSURE_SETTLE_MS);
        });
      } else {
        revealRef?.animateLayout(DISCLOSURE_SPRING);
        untracked(() => {
          heldHeight.set(null);
          animating.set(true);
        });
        timerId = setTimeout(() => {
          if (gen !== generation) return;
          timerId = null;
          animating.set(false);
        }, DISCLOSURE_SETTLE_MS);
      }
      return;
    }

    // Collapsing
    upwardOpen = false;
    lastRevealHeight = 0;
    const h0 = openHeight;
    if (anchor?.atBottomWithSurplus() && h0 > 1) {
      untracked(() => {
        heldHeight.set(h0);
        animating.set(true);
      });
      const started = Date.now();
      intervalId = setInterval(() => {
        if (gen !== generation) {
          cancelTimers();
          return;
        }
        const elapsed = Date.now() - started;
        const t = Math.min(1, Math.max(0, elapsed / DISCLOSURE_COLLAPSE_MS));
        const eased = 1 - (1 - t) ** 3;
        const nextH = Math.max(0, h0 * (1 - eased));
        if (t >= 1) {
          if (intervalId !== null) {
            clearInterval(intervalId);
            intervalId = null;
          }
          batch(() => {
            heldHeight.set(null);
            animating.set(false);
            anchor.scrollToEnd();
          });
          return;
        }
        batch(() => {
          heldHeight.set(nextH);
          anchor.scrollToEnd();
        });
      }, 16);
    } else {
      revealRef?.animateLayout(DISCLOSURE_SPRING);
      untracked(() => {
        heldHeight.set(null);
        animating.set(true);
      });
      timerId = setTimeout(() => {
        if (gen !== generation) return;
        timerId = null;
        animating.set(false);
      }, DISCLOSURE_SETTLE_MS);
    }
  });

  const mountBody = () => !opts.disclosable() || opts.expanded() || visited();

  const onRevealLayout = (height: number) => {
    const anchor = TranscriptScrollContext();
    if (untracked(() => opts.expanded()) && untracked(() => animating()) && upwardOpen) {
      const delta = height - lastRevealHeight;
      lastRevealHeight = height;
      if (delta > 0 && anchor) {
        anchor.scrollBy(delta);
      }
    } else {
      lastRevealHeight = height;
    }
    if (
      untracked(() => opts.expanded()) &&
      untracked(() => heldHeight()) === null &&
      height > 0
    ) {
      openHeight = height;
    }
  };

  const revealContainerStyle = (): ViewStyle => {
    if (!opts.hasContent()) {
      return { display: "none" };
    }
    if (!opts.disclosable()) {
      return {};
    }
    const held = heldHeight();
    if (held !== null) {
      return {
        overflow: "hidden",
        justifyContent: "flex-end",
        height: held,
      };
    }
    if (opts.expanded()) {
      return animating() ? { overflow: "hidden" } : {};
    }
    if (animating()) {
      return { overflow: "hidden", height: 0 };
    }
    return { overflow: "hidden", height: 0, visibility: "hidden" };
  };

  const contentTransitionStyle = (): ViewStyle => {
    const open = !opts.disclosable() || opts.expanded();
    if (reduceMotion()) {
      return { opacity: open ? 1 : 0 };
    }
    return {
      opacity: open ? 1 : 0,
      transform: [{ translateY: open ? 0 : -4 }],
      transitionProperty: "opacity, transform",
      transitionDuration: open ? "200ms" : "140ms",
      transitionTimingFunction: open ? "ease-out" : "ease-in",
    };
  };

  return {
    setRevealRef: (el: ViewRef | null) => {
      revealRef = el;
    },
    setHeaderRef: (el: ViewRef | null) => {
      headerRef = el;
    },
    mountBody,
    onRevealLayout,
    revealContainerStyle,
    contentTransitionStyle,
  };
}

/** Work footer row rendering live `WaveDots` clock, settled duration, and reply copy. */
export function WorkFooterRow(props: {
  sessionKeyJson: () => string;
  row: () => TranscriptRowDto;
  host?: HostContext;
  renderRow: (row: () => TranscriptRowDto, depth: number) => unknown;
}) {
  const hoveredRowId = signal<string | null>(null);
  const hovered = () => hoveredRowId() === props.row().id;
  const disclosable = () =>
    props.row().group || props.row().disclosure || props.row().expandable;
  const expanded = () =>
    disclosable() ? isRowExpanded(props.sessionKeyJson(), props.row().id) : false;
  const hasContent = () =>
    props.row().children.length > 0 || props.row().sections.length > 0;
  const reveal = useDisclosureReveal({
    rowId: () => props.row().id,
    disclosable,
    expanded,
    isGroup: () => props.row().group,
    hasContent,
  });

  return (
    <View testID={`session-row-activity-${props.row().id}`} class="w-full min-w-0 flex-col">
      <View
        ref={reveal.setHeaderRef}
        class="flex-row items-center min-w-0 gap-2"
      >
        <If
          when={disclosable()}
          else={
            <View class="flex-row items-center gap-1.5 py-0.5">
              <If when={props.row().workStartedAtMs !== null}>
                <LiveWorkClock initialMs={() => props.row().workStartedAtMs ?? 0} />
              </If>
              <If when={Boolean(props.row().title) && props.row().workStartedAtMs === null}>
                <Text
                  class={`${isTouchCompact() ? "text-[11.5px] leading-[16px] text-muted-foreground/85" : `${TYPE.secondary} text-muted-foreground`}`}
                  style={scaleUiFont(
                    isTouchCompact() ? MOBILE_STREAM_TYPO.workFooterMuted.size : 11,
                    isTouchCompact() ? MOBILE_STREAM_TYPO.workFooterMuted.lineHeight : 16,
                  )}
                >
                  {props.row().title}
                </Text>
              </If>
            </View>
          }
        >
          <BaseButton
            testID={`session-disclosure-${props.row().id}`}
            role="button"
            hitSlop={mobilePillHitSlop(28)}
            accessibilityLabel={props.row().accessibilityLabel || props.row().title}
            accessibilityState={{ expanded: expanded() }}
            onPress={() => toggleRowExpanded(props.sessionKeyJson(), props.row().id)}
            onMouseEnter={() => hoveredRowId.set(props.row().id)}
            onMouseLeave={() => {
              if (hoveredRowId() === props.row().id) hoveredRowId.set(null);
            }}
            class={`flex-row items-center gap-1.5 hover:bg-foreground/5 focus-visible:bg-foreground/8 ${
              isTouchCompact()
                ? "min-h-[28px] rounded-[8px] px-0.5 py-1"
                : "rounded-[8px] px-1.5 py-1"
            } ${MOTION_CLASS.row}`}
          >
            <Icon
              name={expanded() ? "chevron-down" : "chevron-right"}
              size={13}
              tintColor={token(hovered() || expanded() ? "icon-active" : "icon")}
            />
            <Text
              class={`${isTouchCompact() ? "text-[12.5px] leading-[18px]" : TYPE.secondary} ${
                hovered() || expanded() ? "text-foreground" : "text-muted-foreground"
              }`}
              style={scaleUiFont(
                isTouchCompact() ? MOBILE_STREAM_TYPO.workFooterTitle.size : 11,
                isTouchCompact() ? MOBILE_STREAM_TYPO.workFooterTitle.lineHeight : 16,
              )}
            >
              {props.row().title}
            </Text>
          </BaseButton>
        </If>

        <If when={Boolean(props.row().replyCopyText && props.host)}>
          <CopyIconButton
            testID={`session-reply-copy-${props.row().id}`}
            label={trSession("session-copy-reply", undefined, props.host)}
            host={props.host}
            onCopy={() => {
              const text = props.row().replyCopyText;
              if (text && props.host) props.host.daemon.copyText(text);
            }}
          />
        </If>
      </View>

      <If when={disclosable()}>
        <View
          ref={reveal.setRevealRef}
          onLayout={(e) => reveal.onRevealLayout(e.bounds.size.height)}
          class="w-full min-w-0 flex-col"
          style={reveal.revealContainerStyle()}
        >
          <If when={reveal.mountBody()}>
            <View
              class={
                isTouchCompact()
                  ? "w-full min-w-0 flex-col overflow-hidden gap-2 pt-1.5 px-1.5"
                  : "w-full min-w-0 flex-col overflow-hidden gap-2 pt-1.5 px-2"
              }
              style={reveal.contentTransitionStyle()}
            >
              <Each of={props.row().children} key={(child) => child.id}>
                {(child) => props.renderRow(child, 1) as never}
              </Each>
              <Each of={props.row().sections} key={(s) => s.key}>
                {(s) => (
                  <SectionView
                    sessionKeyJson={props.sessionKeyJson}
                    section={s}
                    compact
                    host={props.host}
                  />
                )}
              </Each>
            </View>
          </If>
        </View>
      </If>
    </View>
  );
}

/** Activity, group, notice, and status-only disclosure row matching Rust `message::view`. */
export function DisclosureRow(props: {
  sessionKeyJson: () => string;
  row: () => TranscriptRowDto;
  depth: number;
  host?: HostContext;
  renderRow: (row: () => TranscriptRowDto, depth: number) => unknown;
}) {
  const detailSheet = ActivityDetailContext();
  const hoveredRowId = signal<string | null>(null);
  const hovered = () => hoveredRowId() === props.row().id;
  const groupedChild = () => props.depth > 0;
  const isGroup = () => props.row().group;
  const visual = () => resolveRowVisual(props.row(), groupedChild());
  const disclosable = () =>
    props.row().group || props.row().disclosure || props.row().expandable;
  const opensDetailSheet = () =>
    isTouchCompact() && groupedChild() && disclosable() && Boolean(detailSheet);
  const inlineDisclosable = () => disclosable() && !opensDetailSheet();
  const expanded = () =>
    opensDetailSheet()
      ? false
      : inlineDisclosable()
        ? isRowExpanded(props.sessionKeyJson(), props.row().id)
        : true;
  const emphasized = () => (expanded() && inlineDisclosable()) || hovered();
  const hasContent = () =>
    props.row().children.length > 0 || props.row().sections.length > 0;
  const reveal = useDisclosureReveal({
    rowId: () => props.row().id,
    disclosable: inlineDisclosable,
    expanded,
    isGroup,
    hasContent,
  });

  const surfaceContainerClass = () => {
    const s = visual().surface;
    if (s === "alertError") {
      return `bg-destructive/12 ${isTouchCompact() ? "rounded-[12px]" : "rounded-[10px]"}`;
    }
    if (s === "alertWarning") {
      return `bg-status-warning/12 ${isTouchCompact() ? "rounded-[12px]" : "rounded-[10px]"}`;
    }
    if (s === "group" && expanded()) {
      return `bg-foreground/4 border border-border/45 hover:border-foreground/15 ${
        isTouchCompact() ? "rounded-[12px]" : "rounded-[10px]"
      }`;
    }
    if (s === "group") {
      return isTouchCompact()
        ? "border border-transparent rounded-[12px]"
        : "border border-transparent rounded-[10px]";
    }
    return "";
  };

  const standaloneCollapsedSurface = () =>
    visual().surface === "inset" && disclosable() && !expanded() && !hovered()
      ? `bg-foreground/4 ${isTouchCompact() ? "rounded-[12px]" : "rounded-[8px]"}`
      : "";

  const rowHasFill = () =>
    visual().surface === "alertError" ||
    visual().surface === "alertWarning" ||
    (visual().surface === "group" && expanded()) ||
    Boolean(standaloneCollapsedSurface());

  const rowGeometryClass = () => {
    if (isTouchCompact()) {
      if (groupedChild()) {
        return "min-h-[38px] px-[8px] py-[6px] gap-[8px]";
      }
      return rowHasFill()
        ? "min-h-[36px] px-[10px] py-[6px] gap-[8px]"
        : "min-h-[30px] px-0 py-[4px] gap-[8px]";
    }
    if (groupedChild()) {
      return "min-h-[28px] px-[6px] py-[4px] gap-[8px]";
    }
    return "min-h-[32px] px-[8px] py-[5px] gap-[8px]";
  };

  const metaTextClass = () =>
    isTouchCompact() ? "text-[11.5px] leading-[15px]" : "text-[11px] leading-[17px]";

  const showVisibleStatus = () =>
    Boolean(visual().visibleStatus) && !(isGroup() && !expanded());

  const renderDisclosureChildren = () => (
    <>
      <Each of={props.row().children} key={(child) => child.id}>
        {(child) => props.renderRow(child, props.depth + 1) as never}
      </Each>
      <Each of={props.row().sections} key={(s) => s.key}>
        {(s) => (
          <SectionView
            sessionKeyJson={props.sessionKeyJson}
            section={s}
            compact
            host={props.host}
          />
        )}
      </Each>
    </>
  );

  return (
    <If
      when={!visual().statusOnly}
      else={
        <View
          testID={`session-row-activity-${props.row().id}`}
          class={`w-full min-w-0 flex-row items-center overflow-hidden gap-2 bg-foreground/4 ${
            isTouchCompact()
              ? "min-h-[40px] rounded-[12px] px-3 py-2"
              : "min-h-[28px] rounded-[8px] px-2 py-1"
          }`}
        >
          <Icon
            name="fold"
            size={isTouchCompact() ? 14 : ICON_SIZE.xs()}
            tintColor={token("icon")}
          />
          <Text
            class={`${isTouchCompact() ? "text-[12px] leading-[17px]" : "text-[12.75px] leading-[19.75px]"} text-muted-foreground flex-1 min-w-0 truncate`}
            style={scaleUiFont(
              isTouchCompact() ? MOBILE_STREAM_TYPO.disclosureTitle.size : 12.75,
              isTouchCompact() ? MOBILE_STREAM_TYPO.disclosureTitle.lineHeight : 19.75,
              { numberOfLines: 1 },
            )}
          >
            {props.row().title}
          </Text>
          <If when={Boolean(props.row().status)}>
            <Text
              class={`${metaTextClass()} text-muted-foreground/75 flex-none`}
              style={{ fontVariant: ["tabular-nums"] }}
            >
              {props.row().status}
            </Text>
          </If>
        </View>
      }
    >
      <View
        testID={`session-row-activity-${props.row().id}`}
        class={`w-full min-w-0 flex-col overflow-hidden transition-colors duration-[180ms] ease-out motion-reduce:transition-none ${surfaceContainerClass()}`}
      >
        <If when={Boolean(props.row().title || props.row().status || props.row().workStartedAtMs !== null)}>
          <View ref={reveal.setHeaderRef} class="w-full min-w-0 flex-col">
            <BaseButton
            testID={`session-disclosure-${props.row().id}`}
            role="button"
            disabled={!disclosable()}
            accessibilityLabel={props.row().accessibilityLabel || props.row().title}
            accessibilityState={{ expanded: inlineDisclosable() ? expanded() : undefined }}
            hitSlop={
              isTouchCompact() && disclosable()
                ? mobilePillHitSlop(groupedChild() ? 38 : rowHasFill() ? 36 : 30)
                : undefined
            }
            onPress={() => {
              if (opensDetailSheet() && detailSheet) {
                detailSheet.openItem(props.row());
                return;
              }
              if (disclosable()) toggleRowExpanded(props.sessionKeyJson(), props.row().id);
            }}
            onMouseEnter={() => hoveredRowId.set(props.row().id)}
            onMouseLeave={() => {
              if (hoveredRowId() === props.row().id) hoveredRowId.set(null);
            }}
            class={`w-full min-w-0 overflow-hidden flex-row items-center ${rowGeometryClass()} ${
              isTouchCompact()
                ? groupedChild() || !rowHasFill()
                  ? "rounded-[8px]"
                  : "rounded-[12px]"
                : "rounded-[8px]"
            } ${standaloneCollapsedSurface()} ${
              disclosable() ? `${MOTION_CLASS.row} hover:bg-foreground/5 active:bg-foreground/8 focus-visible:bg-foreground/8` : ""
            }`}
          >
            <View class="w-[15px] h-[15px] flex-none items-center justify-center">
              <Icon
                name={disclosureIconName(visual(), expanded(), hovered())}
                size={13.5}
                tintColor={token(iconToneToken(visual().iconTone, emphasized()))}
              />
            </View>
            <View class="flex-1 flex-row items-center min-w-0 overflow-hidden gap-[4px]">
              <Text
                class={`${
                  isTouchCompact() ? "text-[12px] leading-[17px]" : "text-[12.75px] leading-[19.75px]"
                } ${titleToneClass(visual().titleTone, emphasized())} ${
                  isGroup()
                    ? "flex-1 min-w-0 truncate"
                    : props.row().summary
                      ? "flex-none max-w-[55%] min-w-0 truncate"
                      : "shrink min-w-0 truncate"
                }`}
                style={scaleUiFont(
                  isTouchCompact() ? MOBILE_STREAM_TYPO.disclosureTitle.size : 12.75,
                  isTouchCompact() ? MOBILE_STREAM_TYPO.disclosureTitle.lineHeight : 19.75,
                  { numberOfLines: 1 },
                )}
              >
                {props.row().title}
              </Text>
              <If when={!isGroup() && Boolean(props.row().summary)}>
                <Text
                  class={
                    visual().summaryMono
                      ? isTouchCompact()
                        ? "font-mono text-[11.5px] leading-[16.5px] text-muted-foreground shrink min-w-0 truncate"
                        : "font-mono text-[12px] leading-[18.6px] text-muted-foreground shrink min-w-0 truncate"
                      : isTouchCompact()
                        ? "text-[12px] leading-[17px] text-muted-foreground/80 shrink min-w-0 truncate"
                        : "text-[12.75px] leading-[19.75px] text-muted-foreground/80 shrink min-w-0 truncate"
                  }
                  style={
                    visual().summaryMono
                      ? scaleMonoFont(
                          isTouchCompact() ? MOBILE_STREAM_TYPO.disclosureSummaryMono.size : 12,
                          isTouchCompact() ? MOBILE_STREAM_TYPO.disclosureSummaryMono.lineHeight : 18.6,
                          { numberOfLines: 1 },
                        )
                      : scaleUiFont(
                          isTouchCompact() ? MOBILE_STREAM_TYPO.disclosureTitle.size : 12.75,
                          isTouchCompact() ? MOBILE_STREAM_TYPO.disclosureTitle.lineHeight : 19.75,
                          { numberOfLines: 1 },
                        )
                  }
                >
                  {props.row().summary}
                </Text>
              </If>
              <If when={props.row().repeatCount > 1}>
                <View class="flex-none">
                  <Badge tone="muted" label={`×${props.row().repeatCount}`} />
                </View>
              </If>
            </View>
            <View class="flex-row items-center gap-[4px] flex-none">
              <If when={props.row().activityVisual === "tool" && Boolean(props.row().sentAtText)}>
                <Text
                  class={`${metaTextClass()} text-muted-foreground/75`}
                  style={{ fontVariant: ["tabular-nums"] }}
                >
                  {props.row().sentAtText ?? ""}
                </Text>
              </If>
              <If when={showVisibleStatus()}>
                <Text
                  class={`${metaTextClass()} max-w-[140px] truncate ${
                    visual().statusTone === "error"
                      ? statusToneClass("error")
                      : "text-muted-foreground/75"
                  }`}
                  style={{ fontVariant: ["tabular-nums"], numberOfLines: 1 }}
                >
                  {visual().visibleStatus}
                </Text>
              </If>
              <If when={Boolean(visual().visibleActivityStatus)}>
                <Text
                  class={`${metaTextClass()} max-w-[140px] truncate ${
                    visual().statusTone === "error"
                      ? statusToneClass("error")
                      : "text-muted-foreground/75"
                  }`}
                  style={{ fontVariant: ["tabular-nums"], numberOfLines: 1 }}
                >
                  {visual().visibleActivityStatus}
                </Text>
              </If>
              <If when={props.row().workStartedAtMs !== null}>
                <LiveWorkClock initialMs={() => props.row().workStartedAtMs ?? 0} pill={false} />
              </If>
              <If when={visual().showDurationSlot}>
                <Text
                  class={`${metaTextClass()} text-right ${
                    visual().statusTone === "error"
                      ? statusToneClass("error")
                      : "text-muted-foreground/75"
                  }`}
                  style={{
                    minWidth: MESSAGE_STYLE.toolDurationMinWidth,
                    fontVariant: ["tabular-nums"],
                  }}
                >
                  {props.row().executionDurationText ?? ""}
                </Text>
              </If>
              <If when={visual().showOutcomeSlot}>
                <View class="w-[15px] h-[15px] flex-none items-center justify-center">
                  <If
                    when={visual().showToolRunningDots}
                    else={
                      <If when={Boolean(visual().outcomeIcon)}>
                        <Icon
                          name={(visual().outcomeIcon ?? "circle-check") as IconName}
                          size={isTouchCompact() ? 15 : 13.5}
                          tintColor={token(outcomeToneToken(visual().outcomeTone))}
                        />
                      </If>
                    }
                  >
                    <WaveDots dotSize={3.2} trackHeight={12} active />
                  </If>
                </View>
              </If>
              <If when={opensDetailSheet()}>
                <View class="opacity-50 flex-none">
                  <Icon name="chevron-right" size={12} tintColor={token("icon")} />
                </View>
              </If>
            </View>
          </BaseButton>
          </View>
        </If>

        <If when={!opensDetailSheet()}>
          <View
            ref={reveal.setRevealRef}
            onLayout={(e) => reveal.onRevealLayout(e.bounds.size.height)}
            class="w-full min-w-0 flex-col"
            style={reveal.revealContainerStyle()}
          >
            <If when={reveal.mountBody()}>
              <View class="w-full min-w-0 flex-col" style={reveal.contentTransitionStyle()}>
                <If
                  when={isGroup()}
                  else={
                    <If
                      when={groupedChild()}
                      else={
                        <View
                          testID={`session-disclosure-body-${props.row().id}`}
                          class={
                            isTouchCompact()
                              ? "w-full min-w-0 flex-col overflow-hidden gap-2 pt-1 pb-1.5 px-1"
                              : "w-full min-w-0 flex-col overflow-hidden gap-2 pt-1 pb-1.5 px-2"
                          }
                        >
                          {renderDisclosureChildren()}
                        </View>
                      }
                    >
                      <View
                        class={
                          isTouchCompact()
                            ? "w-full min-w-0 flex-col pl-[15px] pr-[8px]"
                            : "w-full min-w-0 flex-col pl-[13px] pr-[6px]"
                        }
                      >
                        <View
                          testID={`session-disclosure-body-${props.row().id}`}
                          class="w-full min-w-0 flex-col overflow-hidden border-l border-border/55 pl-[10px] pt-[4px] pb-[6px] gap-[6px]"
                        >
                          {renderDisclosureChildren()}
                        </View>
                      </View>
                    </If>
                  }
                >
                  <Scroll
                    testID={`session-group-scroll-${props.row().id}`}
                    scrollbar
                    class="w-full min-w-0 flex-none"
                    contentClass={
                      isTouchCompact()
                        ? "w-full min-w-0 flex-col gap-[2px] pb-[6px] px-[4px]"
                        : "w-full min-w-0 flex-col gap-[2px] pb-[6px] px-[6px]"
                    }
                    style={{ maxHeight: MESSAGE_STYLE.toolGroupMaxHeight }}
                  >
                    <Each of={props.row().children} key={(child) => child.id}>
                      {(child) =>
                        props.renderRow(child, props.depth + 1) as never
                      }
                    </Each>
                    <If when={props.row().sections.length > 0}>
                      <View
                        class={
                          isTouchCompact()
                            ? "w-full min-w-0 flex-col gap-[6px] px-[8px]"
                            : "w-full min-w-0 flex-col gap-[6px] px-[6px]"
                        }
                      >
                        <Each of={props.row().sections} key={(s) => s.key}>
                          {(s) => (
                            <SectionView
                              sessionKeyJson={props.sessionKeyJson}
                              section={s}
                              compact
                              host={props.host}
                            />
                          )}
                        </Each>
                      </View>
                    </If>
                  </Scroll>
                </If>
              </View>
            </If>
          </View>
        </If>
      </View>
    </If>
  );
}
