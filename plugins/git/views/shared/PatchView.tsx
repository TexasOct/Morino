import { Button, Icon, Spinner, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { List, Text, token, View } from "nsh";
import { DiffView } from "nsh/base";
import { nonTextDiffMessage, tr } from "../state/i18n";
import type { DiffContentDto, PatchRowDto } from "../state/types";
import { colorToken, GIT_DIM } from "./tokens";

export interface PatchViewProps {
  host: HostContext;
  content: () => DiffContentDto | null;
  path: () => string;
  split: () => boolean;
  wrap: () => boolean;
  ignoreWhitespace: () => boolean;
  expanded: () => boolean;
  loading?: () => boolean;
  error?: () => string | null;
  nativeTestID?: string;
  onExpandPatch: () => void;
  onRetry?: () => void;
}

function formatCodeText(text: string): string {
  return text.replace(/\t/g, "    ");
}

function PatchLine(props: { row: PatchRowDto }) {
  const bgClass = () => {
    switch (props.row.kind) {
      case "add":
        return "bg-git-added/11";
      case "delete":
        return "bg-git-deleted/11";
      case "header":
        return "bg-primary/10";
      default:
        return "";
    }
  };
  const prefix = () => {
    if (props.row.kind === "add") return "+";
    if (props.row.kind === "delete") return "−";
    if (props.row.kind === "context") return " ";
    return "";
  };
  const prefixColor = () => {
    if (props.row.kind === "add") return "git-added" as const;
    if (props.row.kind === "delete") return "git-deleted" as const;
    return "muted-foreground" as const;
  };
  const segments = () => {
    const text = formatCodeText(props.row.text);
    const ranges = props.row.inline;
    if (!ranges || ranges.length === 0) {
      return [{ text, hi: false }];
    }
    // Map byte offsets safely for ASCII/UTF-8 fallback: render inline spans directly when aligned.
    const out: { text: string; hi: boolean }[] = [];
    let cursor = 0;
    for (const range of ranges) {
      const start = Math.max(cursor, Math.min(text.length, range.start));
      const end = Math.max(start, Math.min(text.length, range.end));
      if (start > cursor) out.push({ text: text.slice(cursor, start), hi: false });
      if (end > start) out.push({ text: text.slice(start, end), hi: true });
      cursor = end;
    }
    if (cursor < text.length) out.push({ text: text.slice(cursor), hi: false });
    return out.length > 0 ? out : [{ text, hi: false }];
  };

  return (
    <View
      class={`flex-row items-center min-w-0 w-full ${bgClass()}`}
      style={{ height: GIT_DIM.diffRowHeight }}
    >
      <Text
        class={`${TYPE.caption} text-muted-foreground text-right pr-2 flex-none`}
        style={{
          width: GIT_DIM.diffLineNumberWidth,
          fontVariant: ["tabular-nums"],
        }}
      >
        {props.row.old !== null ? String(props.row.old) : ""}
      </Text>
      <Text
        class={`${TYPE.caption} text-muted-foreground text-right pr-2 flex-none`}
        style={{
          width: GIT_DIM.diffLineNumberWidth,
          fontVariant: ["tabular-nums"],
        }}
      >
        {props.row.new !== null ? String(props.row.new) : ""}
      </Text>
      <Text
        class={`${TYPE.caption} flex-none w-[14px] text-center font-medium`}
        style={{ color: colorToken(prefixColor()) }}
      >
        {prefix()}
      </Text>
      <If
        when={props.row.inline.length > 0 && (props.row.kind === "add" || props.row.kind === "delete")}
        else={
          <Text
            class={`flex-1 min-w-0 pr-3 ${
              props.row.kind === "header"
                ? `${TYPE.caption} text-primary font-medium`
                : props.row.kind === "note"
                  ? `${TYPE.caption} text-muted-foreground`
                  : `${TYPE.small} text-foreground`
            }`}
            style={{ numberOfLines: 1, fontFamily: "monospace" }}
          >
            {formatCodeText(props.row.text)}
          </Text>
        }
      >
        <View class="flex-1 flex-row items-center min-w-0 pr-3 overflow-hidden">
          <Each of={segments()} key={(_s, idx) => String(idx)}>
            {(seg) => (
              <Text
                class={`${TYPE.small} text-foreground flex-none ${
                  seg().hi
                    ? props.row.kind === "add"
                      ? "bg-git-added/24 rounded-[2px]"
                      : "bg-git-deleted/24 rounded-[2px]"
                    : ""
                }`}
                style={{ numberOfLines: 1, fontFamily: "monospace" }}
              >
                {seg().text}
              </Text>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

/**
 * Dual-engine read-only diff renderer:
 * - Native `nsh/base` `<DiffView>` for split/wrapped syntax-highlighted patches
 * - Virtualized `<List>` of unified patch rows for unwrapped or expanded large patches
 * - Explicit status cards for binary, too-large, encoding, submodule, metadata, conflict
 */
export function PatchView(props: PatchViewProps) {
  const isText = () => props.content()?.kind === "text";
  const textContent = () => {
    const c = props.content();
    return c && c.kind === "text" ? c : null;
  };
  const useNative = () => {
    const c = textContent();
    if (!c) return false;
    return (
      (props.split() || props.wrap()) &&
      !props.expanded() &&
      !c.parsed.limited &&
      c.parsed.rows.length > 0
    );
  };
  const needsFallbackNote = () => {
    const c = textContent();
    return Boolean(c && (props.split() || props.wrap()) && props.expanded());
  };

  return (
    <View class="flex-1 flex-col min-w-0 min-h-0">
      <If
        when={Boolean(props.content())}
        else={
          <If
            when={Boolean(props.error?.()) && !props.loading?.()}
            else={
              <View class="flex-1 flex-row items-center justify-center gap-2 p-6">
                <Spinner size={15} />
                <Text class={`${TYPE.secondary} text-muted-foreground`}>
                  {tr(props.host, "git-diff-loading")}
                </Text>
              </View>
            }
          >
            <View class="flex-1 flex-col items-center justify-center gap-3 p-6">
              <Icon name="alert-circle" size={20} tintColor={token("destructive")} />
              <Text class={`${TYPE.secondary} text-muted-foreground text-center`}>
                {props.error?.()}
              </Text>
              <If when={Boolean(props.onRetry)}>
                <Button variant="secondary" size="sm" onPress={() => props.onRetry?.()}>
                  <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                    {tr(props.host, "git-diff-retry")}
                  </Text>
                </Button>
              </If>
            </View>
          </If>
        }
      >
        <If
          when={isText()}
          else={
            <View class="flex-1 items-center justify-center p-6 gap-2">
              <Icon
                name={
                  props.content()?.kind === "conflict"
                    ? "triangle-alert"
                    : "file-text"
                }
                size={22}
                tintColor={token(
                  props.content()?.kind === "conflict"
                    ? "git-conflict"
                    : "muted-foreground",
                )}
              />
              <Text class={`${TYPE.secondary} text-muted-foreground text-center`}>
                {props.content()
                  ? nonTextDiffMessage(props.host, props.content()!)
                  : ""}
              </Text>
            </View>
          }
        >
          <If when={needsFallbackNote()}>
            <View class="px-3 py-1.5 bg-inset border-b border-border/45">
              <Text class={`${TYPE.caption} text-muted-foreground`}>
                {tr(props.host, "git-diff-unified-fallback")}
              </Text>
            </View>
          </If>
          <If
            when={textContent()!.parsed.limited && textContent()!.parsed.rows.length === 0}
            else={
              <If
                when={useNative()}
                else={
                  <View class="flex-1 flex-col min-w-0 min-h-0">
                    <List
                      each={textContent()!.parsed.rows}
                      keyExtractor={(_row, index) => `${props.path()}:${index}`}
                      estimatedItemSize={GIT_DIM.diffRowHeight}
                      class="flex-1 min-w-0 min-h-0"
                    >
                      {(row) => <PatchLine row={row()} />}
                    </List>
                    <If when={textContent()!.parsed.limited}>
                      <View class="px-3 py-2 border-t border-border/45 bg-inset">
                        <Text class={`${TYPE.caption} text-muted-foreground`}>
                          {tr(props.host, "git-diff-truncated")}
                        </Text>
                      </View>
                    </If>
                  </View>
                }
              >
                <DiffView
                  testID={props.nativeTestID ?? "git-diff-native"}
                  patch={textContent()!.patch}
                  layout={props.split() ? "split" : "unified"}
                  language={props.path()}
                  softWrap={props.wrap()}
                  ignoreWhitespace={props.ignoreWhitespace()}
                  lineNumbers={true}
                  class="flex-1 min-w-0 min-h-0"
                />
              </If>
            }
          >
            <View class="flex-1 items-center justify-center p-6 gap-3">
              <Text class={`${TYPE.secondary} text-muted-foreground text-center`}>
                {tr(props.host, "git-diff-large-patch")}
              </Text>
              <Button
                testID="git-tile-patch-reveal"
                variant="secondary"
                size="sm"
                onPress={props.onExpandPatch}
              >
                <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                  {tr(props.host, "git-tile-patch-reveal")}
                </Text>
              </Button>
            </View>
          </If>
        </If>
      </If>
    </View>
  );
}
