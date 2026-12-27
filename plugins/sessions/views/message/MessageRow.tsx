import { isTouchCompact, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Text, View } from "nsh";
import { trSession } from "../state/i18n";
import type { TranscriptRowDto } from "../state/types";
import { CopyIconButton, ReplyFooter } from "./CopyButton";
import { DisclosureRow, WorkFooterRow } from "./DisclosureRow";
import { SectionView, UserAttachmentStrip } from "./SectionView";
import { MESSAGE_STYLE } from "./styles";

/** Right-aligned user prompt bubble with optional attachments and timestamp/copy footer. */
export function UserMessageRow(props: {
  sessionKeyJson: () => string;
  row: () => TranscriptRowDto;
  host?: HostContext;
}) {
  const attachments = () => props.row().sections.filter((s) => s.hasImage || s.file !== null);
  const textSections = () => props.row().sections.filter((s) => !s.hasImage && s.file === null);
  const copyText = () =>
    textSections()
      .map((s) => s.text)
      .filter((t) => t.length > 0)
      .join("\n\n");

  return (
    <View
      testID={`session-row-user-${props.row().id}`}
      class={`group/user-message w-full flex-col items-end ${isTouchCompact() ? "gap-[2px]" : "gap-[4px]"}`}
    >
      <View
        class="flex-col items-end gap-1.5"
        style={{
          maxWidth: `${isTouchCompact() ? MESSAGE_STYLE.userMaxWidthMobile : MESSAGE_STYLE.userMaxWidthDesktop}%`,
        }}
      >
        <If when={attachments().length > 0}>
          <UserAttachmentStrip
            sessionKeyJson={props.sessionKeyJson}
            items={attachments}
            host={props.host}
          />
        </If>
        <If when={textSections().length > 0}>
          <View
            class={`bg-user-message border border-border/20 ${
              isTouchCompact()
                ? "rounded-tl-[20px] rounded-tr-[20px] rounded-bl-[20px] rounded-br-[6px] px-[14px] py-[9px]"
                : "rounded-tl-[24px] rounded-tr-[24px] rounded-bl-[24px] rounded-br-[6px] px-[20px] py-[12px]"
            }`}
          >
            <Each of={textSections()} key={(s) => s.key}>
              {(s) => (
                <Text
                  class={
                    isTouchCompact()
                      ? "text-[15.5px] leading-[22px] text-foreground"
                      : "text-[13.5px] leading-[21.6px] text-foreground"
                  }
                  style={{ fontWeight: 480 }}
                >
                  {s().text}
                </Text>
              )}
            </Each>
          </View>
        </If>
      </View>

      <View
        testID={`session-user-meta-${props.row().id}`}
        class={`flex-row items-center justify-end gap-1.5 ${
          isTouchCompact()
            ? "h-[34px] opacity-100"
            : "h-[26px] opacity-0 group-hover/user-message:opacity-100 group-focus-within/user-message:opacity-100 transition-opacity duration-[130ms] ease-out motion-reduce:transition-none"
        }`}
      >
        <If when={Boolean(props.row().sentAtText)}>
          <Text
            class={`${isTouchCompact() ? "text-[12px] leading-[16px] text-muted-foreground/85" : `${TYPE.secondary} text-muted-foreground`}`}
            style={{ fontVariant: ["tabular-nums"] }}
          >
            {props.row().sentAtText ?? ""}
          </Text>
        </If>
        <If when={Boolean(copyText() && props.host)}>
          <CopyIconButton
            testID={`session-user-copy-${props.row().id}`}
            label={trSession("session-copy-reply", undefined, props.host)}
            onCopy={() => props.host?.daemon.copyText(copyText())}
          />
        </If>
      </View>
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

  const renderChild = (child: () => TranscriptRowDto, nextDepth: number) => (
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
