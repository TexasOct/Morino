import {
  Button,
  CONTROL_SIZE,
  Icon,
  ICON_SIZE,
  isTouchCompact,
  Spinner,
  TYPE,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { List, platform, safeArea, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { tr } from "../state/i18n";
import { submitGitAction } from "../state/store";
import type { CommitDto, GitSnapshotDto } from "../state/types";
import { StatusChip } from "../shared/GitPills";
import { GIT_DIM } from "../shared/tokens";

export interface DrawerLogProps {
  host: HostContext;
  workspaceKey: () => string | null;
  snapshot: () => GitSnapshotDto;
  onOpenCommit: (commit: CommitDto) => void;
  onScrolledChange: (scrolled: boolean) => void;
}

export function DrawerLog(props: DrawerLogProps) {
  const commits = () => props.snapshot().log.commits;
  const hasOlder = () => props.snapshot().log.hasOlder;
  const offset = () => props.snapshot().log.offset;
  const loading = () => props.snapshot().loading;

  const loadOlder = () => {
    if (loading() || !hasOlder()) return;
    submitGitAction(
      props.workspaceKey(),
      { type: "logOlder", skip: offset() + commits().length, count: 100 },
      props.host,
    );
  };
  const loadNewer = () => {
    if (loading() || offset() === 0) return;
    const nextSkip = Math.max(0, offset() - 100);
    submitGitAction(
      props.workspaceKey(),
      { type: "logNewer", skip: nextSkip, count: 100 },
      props.host,
    );
  };

  const rowHeight = () => CONTROL_SIZE.rowTallHeight();

  return (
    <View class="flex-1 flex-col min-w-0 min-h-0">
      <If
        when={commits().length > 0}
        else={
          <View class="flex-1 items-center justify-center p-6 gap-2">
            <If
              when={loading()}
              else={
                <Text class={`${TYPE.secondary} text-muted-foreground`}>
                  {props.snapshot().unborn
                    ? tr(props.host, "git-unborn")
                    : tr(props.host, "git-no-commits")}
                </Text>
              }
            >
              <Spinner size={14} />
              <Text class={`${TYPE.secondary} text-muted-foreground`}>
                {tr(props.host, "git-loading")}
              </Text>
            </If>
          </View>
        }
      >
        <List
          testID="git-drawer-log-list"
          each={commits()}
          keyExtractor={(item) => item.oid}
          estimatedItemSize={rowHeight()}
          loadMoreThreshold={1.5}
          onLoadMore={loadOlder}
          onLoadMoreAtStart={loadNewer}
          onScroll={(e) => props.onScrolledChange(e.offset.y > rowHeight() * 1.5)}
          class="flex-1 min-w-0 min-h-0 px-1.5"
          contentStyle={!platform.desktop ? { paddingBottom: Math.max(16, safeArea().bottom + 12) } : undefined}
          footer={
            <If when={hasOlder()}>
              <View class="items-center py-3">
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={loading()}
                  onPress={loadOlder}
                >
                  <Text class={`${isTouchCompact() ? TYPE.secondary : TYPE.caption} text-muted-foreground`}>
                    {tr(props.host, "git-load-older")}
                  </Text>
                </Button>
              </View>
            </If>
          }
        >
          {(commit) => (
            <BaseButton
              testID={`git-drawer-commit-${commit().shortOid}`}
              accessibilityLabel={`${commit().subject} · ${commit().shortOid}`}
              onPress={() => props.onOpenCommit(commit())}
              class={`flex-row items-stretch min-w-0 w-full rounded-[8px] transition-colors duration-100 ease-out hover:bg-foreground/6 active:bg-foreground/10 ${
                isTouchCompact() ? "px-3" : "px-2"
              }`}
              style={{ height: rowHeight() }}
            >
              <View
                class="relative flex-none items-center justify-center"
                style={{ width: isTouchCompact() ? 22 : 16 }}
              >
                <View class="absolute top-0 bottom-0 w-px bg-border/65" />
                <View
                  class={`rounded-full ${commit().isHead ? "bg-primary" : "bg-muted-foreground/60"}`}
                  style={{
                    width: isTouchCompact() ? 10 : GIT_DIM.railDot,
                    height: isTouchCompact() ? 10 : GIT_DIM.railDot,
                  }}
                />
              </View>
              <View
                class={`flex-1 flex-col justify-center min-w-0 pl-2 ${
                  isTouchCompact() ? "gap-1" : "gap-0.5"
                }`}
              >
                <View class="flex-row items-center gap-1.5 min-w-0">
                  <Text
                    class={`flex-1 min-w-0 truncate ${
                      isTouchCompact() ? TYPE.mobileUi : TYPE.secondary
                    } text-foreground ${commit().isHead ? "font-semibold" : "font-medium"}`}
                    style={{ numberOfLines: 1 }}
                  >
                    {commit().subject}
                  </Text>
                  <If when={commit().isHead}>
                    <StatusChip label="HEAD" tone="accent" />
                  </If>
                </View>
                <View class="flex-row items-center justify-between gap-2 min-w-0">
                  <Text
                    class={`flex-1 min-w-0 truncate ${
                      isTouchCompact() ? TYPE.secondary : TYPE.caption
                    } text-muted-foreground`}
                    style={{ numberOfLines: 1 }}
                  >
                    {`${commit().author} · ${commit().relativeTime}`}
                  </Text>
                  <Text
                    class={`${
                      isTouchCompact() ? TYPE.secondary : TYPE.caption
                    } text-muted-foreground flex-none`}
                    style={{ fontFamily: "monospace", fontVariant: ["tabular-nums"] }}
                  >
                    {commit().shortOid}
                  </Text>
                </View>
              </View>
            </BaseButton>
          )}
        </List>
      </If>
      <If when={loading() && commits().length > 0}>
        <View class="flex-row items-center justify-center gap-1.5 py-1.5 border-t border-border/45">
          <Icon name="loader-circle" size={ICON_SIZE.xs()} tintColor={token("muted-foreground")} class="animate-spin" />
          <Text class={`${isTouchCompact() ? TYPE.secondary : TYPE.caption} text-muted-foreground`}>
            {tr(props.host, "git-loading")}
          </Text>
        </View>
      </If>
    </View>
  );
}
