import {
  Badge,
  GLASS_CLASS,
  glassOverlayStyle,
  glassShadow,
  Icon,
  MOTION_CLASS,
  RESPONSIVE,
  scaleMonoFont,
  scaleUiFont,
  scaleUiRole,
  TYPE,
  unifiedMonoFontScale,
  unifiedMonoFontStack,
  unifiedUiFontScale,
  unifiedUiFontStack,
  WaveDots,
  type IconName,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { SmoothText } from "morino-ui-text/native";
import { context, safeArea, Scroll, Text, token, View, windowSize } from "nsh";
import { Button as BaseButton, Sheet } from "nsh/base";
import { trSession } from "../state/i18n";
import type { TranscriptRowDto } from "../state/types";
import { CopyIconButton } from "./CopyButton";
import { LiveWorkClock } from "./LiveWorkClock";
import { isInputSection, orderDetailSections } from "./params";
import { SectionView } from "./SectionView";
import {
  iconToneToken,
  mobileIconHitSlop,
  outcomeToneToken,
  resolveRowVisual,
  statusToneClass,
} from "./styles";

export interface ActivityDetailTarget {
  rowId: string;
  fallbackRow: TranscriptRowDto;
}

export interface ActivityDetailController {
  openItem: (row: TranscriptRowDto) => void;
}

/** Provides mobile Model-Sheet inspection for grouped tool/activity items. */
export const ActivityDetailContext = context<ActivityDetailController | null>(null);

function findRowById(
  rows: TranscriptRowDto[],
  targetId: string,
): TranscriptRowDto | null {
  for (const row of rows) {
    if (row.id === targetId) {
      return row;
    }
    if (row.children.length > 0) {
      const found = findRowById(row.children, targetId);
      if (found) return found;
    }
  }
  return null;
}

/** Resolves the live row for an inspected item, falling back to the opened snapshot. */
export function resolveInspectedItem(
  rows: TranscriptRowDto[],
  target: ActivityDetailTarget,
): TranscriptRowDto {
  return findRowById(rows, target.rowId) ?? target.fallbackRow;
}

function localizedActivityState(
  state: TranscriptRowDto["activityState"],
  host?: HostContext,
): string | null {
  switch (state) {
    case "queued":
      return trSession("session-activity-queued", undefined, host);
    case "running":
      return trSession("session-activity-running", undefined, host);
    case "waitingForInput":
      return trSession("session-activity-waiting", undefined, host);
    case "succeeded":
      return trSession("session-activity-done", undefined, host);
    case "failed":
      return trSession("session-activity-failed", undefined, host);
    case "cancelled":
      return trSession("session-activity-cancelled", undefined, host);
    case "interrupted":
      return trSession("session-activity-interrupted", undefined, host);
    default:
      return null;
  }
}

function statePillClasses(
  row: TranscriptRowDto,
  visual: ReturnType<typeof resolveRowVisual>,
): string {
  if (row.activityState === "running") return "bg-primary/12 border border-primary/25";
  if (row.error || row.activityState === "failed") {
    return "bg-status-error/12 border border-status-error/25";
  }
  if (row.activityState === "succeeded") {
    return "bg-status-done/12 border border-status-done/25";
  }
  if (row.activityState === "interrupted" || visual.outcomeTone === "warning") {
    return "bg-status-warning/12 border border-status-warning/25";
  }
  return "bg-foreground/6 border border-border/45";
}

function statePillTextClass(row: TranscriptRowDto): string {
  if (row.activityState === "running") return "text-primary";
  if (row.error || row.activityState === "failed") return "text-status-error";
  if (row.activityState === "succeeded") return "text-status-done";
  if (row.activityState === "interrupted") return "text-status-warning";
  return "text-muted-foreground";
}

/**
 * Mobile Model-Sheet viewer for inspecting a single tool/activity item,
 * presenting its metadata, ordered parameters, and outputs without group context or pagination.
 */
export function ActivityDetailSheet(props: {
  target: () => ActivityDetailTarget | null;
  rows: () => TranscriptRowDto[];
  sessionKeyJson: () => string;
  onClose: () => void;
  host?: HostContext;
}) {
  const currentRow = () => {
    const target = props.target();
    return target ? resolveInspectedItem(props.rows(), target) : null;
  };
  const visual = () => {
    const row = currentRow();
    return row ? resolveRowVisual(row, true) : null;
  };

  const sectionLabels = () => ({
    input: trSession("session-input", undefined, props.host),
    output: trSession("session-output", undefined, props.host),
    raw: trSession("session-raw-record", undefined, props.host),
  });

  const orderedSections = () => {
    const row = currentRow();
    if (!row) return [];
    return orderDetailSections(row.sections, sectionLabels());
  };

  const sheetHeight = () =>
    Math.round(Math.max(360, Math.min(720, windowSize().height * 0.78)));

  const stateLabel = () =>
    localizedActivityState(currentRow()?.activityState ?? null, props.host) ||
    currentRow()?.status ||
    "";

  const hasHeaderMeta = () => {
    const row = currentRow();
    if (!row) return false;
    return Boolean(
      stateLabel() ||
        row.workStartedAtMs != null ||
        row.executionDurationText ||
        row.sentAtText ||
        row.repeatCount > 1,
    );
  };

  const renderNestedItem = (child: TranscriptRowDto) => {
    const childVisual = resolveRowVisual(child, true);
    const hasSections = child.sections.length > 0;
    return (
      <View
        class="w-full min-w-0 flex-col gap-2 rounded-[14px] border-[0.5px] border-glass-edge bg-card/85 p-3"
        style={{ boxShadow: glassShadow() }}
      >
        <View class="flex-row items-center gap-2 min-w-0">
          <Icon
            name={childVisual.icon as IconName}
            size={RESPONSIVE.mobileIconSm}
            tintColor={token(iconToneToken(childVisual.iconTone, false))}
          />
          <Text
            class={`${TYPE.mobileUi} font-medium text-foreground flex-1 min-w-0 truncate`}
            style={scaleUiFont(14, 20, { numberOfLines: 1 })}
          >
            {child.title || child.summary}
          </Text>
          <If when={Boolean(childVisual.outcomeIcon)}>
            <Icon
              name={(childVisual.outcomeIcon ?? "circle-check") as IconName}
              size={RESPONSIVE.mobileIconSm}
              tintColor={token(outcomeToneToken(childVisual.outcomeTone))}
            />
          </If>
        </View>
        <If when={hasSections}>
          <View class="w-full min-w-0 flex-col gap-2">
            <Each of={orderDetailSections(child.sections, sectionLabels())} key={(s) => s.key}>
              {(section) => (
                <SectionView
                  sessionKeyJson={props.sessionKeyJson}
                  section={section}
                  compact={false}
                  inSheet
                  host={props.host}
                />
              )}
            </Each>
          </View>
        </If>
      </View>
    );
  };

  return (
    <Sheet
      open={Boolean(props.target())}
      side="bottom"
      closeOnEscape
      closeOnBackdropPress
      closeOnSwipe
      grabber
      grabberClass="w-full pt-2.5 pb-1.5 items-center justify-center"
      grabberContent={<View class="w-[36px] h-[4px] rounded-full bg-border" />}
      backdropClass="bg-black/40"
      popupClass="flex-col w-full rounded-t-[24px] rounded-b-none overflow-hidden"
      popupStyle={glassOverlayStyle("sheet", {
        height: sheetHeight(),
        maxHeight: Math.round(windowSize().height * 0.88),
      })}
      accessibilityLabel={currentRow()?.title || currentRow()?.accessibilityLabel || "Details"}
      onOpenChange={(e) => {
        if (!e.open) props.onClose();
      }}
    >
      <If when={Boolean(currentRow() && visual())}>
        <View
          testID="session-activity-sheet"
          class="flex-1 flex-col w-full min-h-0"
        >
          {/* Sheet Header */}
          <View class="flex-row flex-none items-center justify-between gap-2.5 px-[16px] pt-[4px] pb-[12px]">
            <View class="flex-row items-center flex-1 min-w-0 gap-2.5">
              <View class="w-[32px] h-[32px] flex-none items-center justify-center rounded-[10px] bg-foreground/6">
                <Icon
                  name={(visual()?.icon ?? "list") as IconName}
                  size={RESPONSIVE.mobileIconMd}
                  tintColor={token(iconToneToken(visual()?.iconTone ?? "quiet", true))}
                />
              </View>
              <View class="flex-1 min-w-0 flex-col gap-[3px]">
                <Text
                  testID="session-activity-sheet-title"
                  class={`${TYPE.mobileBarTitle} w-full min-w-0 font-semibold text-foreground truncate`}
                  style={scaleUiRole("mobileBarTitle", { numberOfLines: 1 })}
                >
                  {currentRow()?.title || trSession("session-kind-tool", undefined, props.host)}
                </Text>
                <If when={hasHeaderMeta()}>
                  <View
                    testID="session-activity-sheet-meta"
                    class="flex-row flex-wrap items-center gap-x-2 gap-y-1"
                  >
                    <If when={Boolean(stateLabel())}>
                      <View
                        class={`flex-row items-center gap-1 rounded-full px-[7px] py-[1px] ${statePillClasses(currentRow()!, visual()!)}`}
                      >
                        <If
                          when={Boolean(visual()?.showToolRunningDots)}
                          else={
                            <If when={Boolean(visual()?.outcomeIcon)}>
                              <Icon
                                name={(visual()?.outcomeIcon ?? "circle-check") as IconName}
                                size={11}
                                tintColor={token(outcomeToneToken(visual()?.outcomeTone ?? null))}
                              />
                            </If>
                          }
                        >
                          <WaveDots dotSize={2.8} trackHeight={11} active />
                        </If>
                        <Text
                          class={`text-[11.5px] leading-[15px] font-medium ${statePillTextClass(currentRow()!)}`}
                          style={scaleUiFont(11.5, 15)}
                        >
                          {stateLabel()}
                        </Text>
                      </View>
                    </If>

                    <If when={currentRow()?.workStartedAtMs != null}>
                      <View class="flex-row items-center gap-1">
                        <Icon name="clock" size={11} tintColor={token("icon")} />
                        <LiveWorkClock
                          initialMs={() => currentRow()?.workStartedAtMs ?? 0}
                          pill={false}
                        />
                      </View>
                    </If>

                    <If when={Boolean(currentRow()?.executionDurationText)}>
                      <View class="flex-row items-center gap-1">
                        <Icon name="clock" size={11} tintColor={token("icon")} />
                        <Text
                          class={`text-[11.5px] leading-[15px] ${
                            visual()?.statusTone === "error"
                              ? statusToneClass("error")
                              : "text-muted-foreground"
                          }`}
                          style={scaleUiFont(11.5, 15, { fontVariant: ["tabular-nums"] })}
                        >
                          {currentRow()?.executionDurationText ?? ""}
                        </Text>
                      </View>
                    </If>

                    <If when={Boolean(currentRow()?.sentAtText)}>
                      <Text
                        class="text-[11.5px] leading-[15px] text-muted-foreground/80"
                        style={scaleUiFont(11.5, 15, { fontVariant: ["tabular-nums"] })}
                      >
                        {currentRow()?.sentAtText ?? ""}
                      </Text>
                    </If>

                    <If when={(currentRow()?.repeatCount ?? 1) > 1}>
                      <Badge tone="muted" label={`×${currentRow()?.repeatCount ?? 1}`} />
                    </If>
                  </View>
                </If>
              </View>
            </View>
            <BaseButton
              testID="session-activity-sheet-close"
              accessibilityLabel={trSession("session-list-close", undefined, props.host)}
              hitSlop={mobileIconHitSlop(36)}
              onPress={props.onClose}
              class={`w-[36px] h-[36px] flex-none items-center justify-center ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
              style={{ boxShadow: glassShadow() }}
            >
              <Icon name="close" size={RESPONSIVE.mobileIconSm} tintColor={token("icon")} />
            </BaseButton>
          </View>

          <View class="w-full h-px bg-border/45 flex-none" />

          {/* Scrollable Body */}
          <Scroll
            class="flex-1 min-h-0"
            contentClass="px-[16px] pt-[14px] pb-[16px] gap-[12px]"
            fadingEdgeLength={{ start: 8, end: 8 }}
          >
            {/* Summary Card (omitted when the item has no summary) */}
            <If when={Boolean(currentRow()?.summary)}>
              <View
                testID="session-activity-sheet-overview"
                class="w-full min-w-0 flex-row items-start gap-2 rounded-[14px] border-[0.5px] border-glass-edge bg-card/90 px-[12px] py-[10px]"
                style={{ boxShadow: glassShadow() }}
              >
                <View class="flex-1 min-w-0 overflow-hidden">
                  <SmoothText
                    testID="session-activity-sheet-summary"
                    text={currentRow()?.summary ?? ""}
                    mono={Boolean(visual()?.summaryMono)}
                    textClass={
                      visual()?.summaryMono
                        ? "w-full min-w-0 font-mono text-[13px] leading-[19.5px] text-foreground"
                        : "w-full min-w-0 text-[14px] leading-[20.5px] text-foreground"
                    }
                    fontSize={
                      visual()?.summaryMono
                        ? 13 * unifiedMonoFontScale()
                        : 14 * unifiedUiFontScale()
                    }
                    lineHeight={
                      visual()?.summaryMono
                        ? 19.5 * unifiedMonoFontScale()
                        : 20.5 * unifiedUiFontScale()
                    }
                    fontFamily={
                      visual()?.summaryMono
                        ? unifiedMonoFontStack()
                        : unifiedUiFontStack()
                    }
                  />
                </View>
                <If when={Boolean(props.host)}>
                  <CopyIconButton
                    testID="session-activity-sheet-copy-summary"
                    label={trSession("session-copy-text", undefined, props.host)}
                    host={props.host}
                    onCopy={() => {
                      const text = currentRow()?.summary;
                      if (text && props.host) props.host.daemon.copyText(text);
                    }}
                  />
                </If>
              </View>
            </If>

            {/* Ordered Parameters, Details, Output, and Raw Sections */}
            <If when={orderedSections().length > 0}>
              <Each of={orderedSections()} key={(s) => s.key}>
                {(section) => (
                  <SectionView
                    sessionKeyJson={props.sessionKeyJson}
                    section={section}
                    compact={false}
                    inSheet
                    defaultStructured={isInputSection(section(), sectionLabels().input)}
                    host={props.host}
                  />
                )}
              </Each>
            </If>

            {/* Nested Children */}
            <If when={(currentRow()?.children.length ?? 0) > 0}>
              <Each of={currentRow()?.children ?? []} key={(c) => c.id}>
                {(child) => renderNestedItem(child())}
              </Each>
            </If>

            {/* Empty Details State */}
            <If
              when={
                orderedSections().length === 0 &&
                (currentRow()?.children.length ?? 0) === 0 &&
                !currentRow()?.summary
              }
            >
              <View class="w-full items-center justify-center py-8">
                <Text
                  class={`${TYPE.mobileMeta} text-muted-foreground text-center`}
                  style={scaleUiRole("mobileMeta")}
                >
                  {trSession("session-activity-detail-empty", undefined, props.host)}
                </Text>
              </View>
            </If>
            <View style={{ height: Math.max(16, safeArea().bottom) }} />
          </Scroll>
        </View>
      </If>
    </Sheet>
  );
}
