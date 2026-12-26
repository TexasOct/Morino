import { FileIcon, Icon, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { batch, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { diffSideLabelKey, tr, trCount } from "../state/i18n";
import { updateGitPane } from "../state/store";
import type { ChangeRowDto, GitSnapshotDto, WorktreeFileDto } from "../state/types";
import { ChangeTree } from "../shared/ChangeTree";
import { BranchChip, GitIconButton, LineStats } from "../shared/GitPills";
import { PatchView } from "../shared/PatchView";
import { ResizeDivider } from "../shared/ResizeDivider";
import { GIT_DIM } from "../shared/tokens";

export interface WorktreeViewProps {
  host: HostContext;
  workspaceKey: () => string | null;
  snapshot: () => GitSnapshotDto;
  narrow: () => boolean;
  worktreeFlat: () => boolean;
  expanded: () => boolean;
  onSetFlat: (flat: boolean) => void;
  onExpandPatch: () => void;
  onReload: () => void;
}

function sameWorktreeFile(
  a: WorktreeFileDto | null | undefined,
  b: WorktreeFileDto | null | undefined,
): boolean {
  if (!a || !b) return false;
  return a.path === b.path && a.side === b.side;
}

/** Center read-only worktree diff panel. */
export function WorktreeContent(props: WorktreeViewProps) {
  const pane = () => props.snapshot().pane;
  const wtDiff = () => props.snapshot().worktreeDiff;
  const ordered = () => wtDiff().orderedFiles;
  const selected = () => pane().worktreeFile;
  const currentIdx = () =>
    ordered().findIndex((f) => sameWorktreeFile(f, selected()));
  const step = (delta: number) => {
    const next = ordered()[currentIdx() + delta];
    if (next) {
      updateGitPane(props.workspaceKey(), {
        worktreeFile: next,
        worktreeClosed: false,
      });
    }
  };

  return (
    <View testID="git-worktree-view" class="flex-1 flex-col min-w-0 min-h-0 bg-pane">
      <If
        when={props.snapshot().displayedRepository}
        else={
          <View class="flex-1 items-center justify-center p-6">
            <Text class={`${TYPE.secondary} text-muted-foreground`}>
              {tr(props.host, "git-not-repository")}
            </Text>
          </View>
        }
      >
        <If
          when={props.snapshot().statusCounts.total > 0}
          else={
            <View class="flex-1 flex-col items-center justify-center gap-2 p-6">
              <View class="h-[34px] w-[34px] rounded-full bg-status-done/15 items-center justify-center">
                <Icon name="check" size={18} tintColor={token("status-done")} />
              </View>
              <Text class={`${TYPE.secondary} text-muted-foreground`}>
                {tr(props.host, "git-clean")}
              </Text>
            </View>
          }
        >
          <If
            when={Boolean(selected()) && !pane().worktreeClosed}
            else={
              <View class="flex-1 items-center justify-center p-6">
                <Text class={`${TYPE.secondary} text-muted-foreground`}>
                  {tr(props.host, "git-select-file-hint")}
                </Text>
              </View>
            }
          >
            {/* Toolbar */}
            <View
              testID="git-worktree-patch-toolbar"
              class="h-[44px] flex-none flex-row items-center justify-between gap-2 px-3 border-b border-border/45"
            >
              <View class="flex-row items-center gap-2 min-w-0 flex-1">
                <If when={props.narrow()}>
                  <GitIconButton
                    icon="arrow-left"
                    label={tr(props.host, "git-back")}
                    onPress={() =>
                      updateGitPane(props.workspaceKey(), { worktreeClosed: true })
                    }
                  />
                </If>
                <If when={Boolean(selected())}>
                  <FileIcon
                    name={selected()!.path.split("/").pop() ?? selected()!.path}
                    size={14}
                  />
                  <Text
                    class={`${TYPE.secondary} font-medium text-foreground truncate`}
                    style={{ numberOfLines: 1 }}
                  >
                    {selected()!.path}
                  </Text>
                  <Text class={`${TYPE.caption} text-muted-foreground flex-none`}>
                    {tr(props.host, diffSideLabelKey(selected()!.side))}
                  </Text>
                </If>
              </View>
              <View class="flex-row items-center gap-0.5 flex-none">
                <GitIconButton
                  icon="arrow-up"
                  label={tr(props.host, "git-prev-file")}
                  disabled={currentIdx() <= 0}
                  onPress={() => step(-1)}
                />
                <GitIconButton
                  icon="arrow-down"
                  label={tr(props.host, "git-next-file")}
                  disabled={currentIdx() < 0 || currentIdx() + 1 >= ordered().length}
                  onPress={() => step(1)}
                />
                <GitIconButton
                  icon="copy"
                  label={tr(props.host, "git-copy-path")}
                  disabled={!selected()}
                  onPress={() => {
                    const p = selected()?.path;
                    if (p) props.host.daemon.copyText(p);
                  }}
                />
                <GitIconButton
                  icon="space"
                  label={tr(props.host, "git-ignore-whitespace")}
                  selected={pane().ignoreWhitespace}
                  onPress={() =>
                    updateGitPane(props.workspaceKey(), {
                      ignoreWhitespace: !pane().ignoreWhitespace,
                    })
                  }
                />
                <GitIconButton
                  icon="wrap-text"
                  label={tr(props.host, "git-wrap-lines")}
                  selected={pane().diffWrap}
                  onPress={() =>
                    updateGitPane(props.workspaceKey(), {
                      diffWrap: !pane().diffWrap,
                    })
                  }
                />
                <GitIconButton
                  icon="columns-2"
                  label={tr(props.host, "git-split-diff")}
                  selected={pane().diffSplit}
                  onPress={() =>
                    updateGitPane(props.workspaceKey(), {
                      diffSplit: !pane().diffSplit,
                    })
                  }
                />
                <GitIconButton
                  icon="close"
                  label={tr(props.host, "workspace-close-tab")}
                  onPress={() =>
                    updateGitPane(props.workspaceKey(), { worktreeClosed: true })
                  }
                />
              </View>
            </View>

            <PatchView
              host={props.host}
              content={() => (wtDiff().matchesSelection ? wtDiff().content : null)}
              path={() => selected()?.path ?? ""}
              split={() => pane().diffSplit}
              wrap={() => pane().diffWrap}
              ignoreWhitespace={() => pane().ignoreWhitespace}
              expanded={props.expanded}
              nativeTestID="git-worktree-diff-native"
              onExpandPatch={props.onExpandPatch}
            />
          </If>
        </If>
      </If>
    </View>
  );
}

/** Right-column read-only changed files tree and bottom status summary. */
export function WorktreeFilesRail(props: WorktreeViewProps) {
  const collapsedGroups = signal<Record<string, boolean>>({});
  const measuredHeight = signal(500);
  const dragDetailsH = signal<number | null>(null);
  const pane = () => props.snapshot().pane;
  const counts = () => props.snapshot().statusCounts;
  const groups = () =>
    props.snapshot().statusGroups.filter((g) => g.count > 0);
  const selectedKey = () => pane().worktreeFile?.path ?? null;

  const detailsHeight = () => {
    const total = measuredHeight();
    const pref = dragDetailsH() ?? pane().detailsHeight;
    const def = Math.min(220, total * 0.34);
    return Math.max(150, Math.min(total - 140, pref ?? def));
  };

  const selectRow = (groupId: string, row: ChangeRowDto) => {
    const side =
      groupId === "staged"
        ? "staged"
        : row.change === "untracked"
          ? "untracked"
          : "unstaged";
    const match = props
      .snapshot()
      .worktreeDiff.orderedFiles.find((f) => f.path === row.key && f.side === side);
    if (!match) return;
    updateGitPane(props.workspaceKey(), {
      worktreeFile: match,
      worktreeClosed: false,
    });
  };

  return (
    <View
      testID="git-worktree-files"
      onLayout={(e) => {
        if (e.bounds.size.height > 0 && Math.abs(e.bounds.size.height - measuredHeight()) > 1) {
          measuredHeight.set(e.bounds.size.height);
        }
      }}
      class="flex-1 flex-col min-w-0 min-h-0 bg-pane"
    >
      <View class="h-[44px] flex-none flex-row items-center justify-between gap-2 px-3 border-b border-border/45">
        <View class="flex-row items-center gap-1.5 min-w-0 flex-1">
          <Text class={`${TYPE.secondary} font-semibold text-foreground truncate`}>
            {tr(props.host, "git-files")}
          </Text>
          <Text
            class={`${TYPE.caption} text-muted-foreground flex-none`}
            style={{ fontVariant: ["tabular-nums"] }}
          >
            {String(counts().total)}
          </Text>
          <LineStats lines={counts().totalLines} compact={true} />
        </View>
        <View class="flex-row items-center gap-0.5 flex-none">
          <GitIconButton
            icon="list"
            label={tr(props.host, "git-flat-list")}
            selected={props.worktreeFlat()}
            onPress={() => props.onSetFlat(!props.worktreeFlat())}
          />
          <GitIconButton
            icon="refresh-cw"
            label={tr(props.host, "git-refresh")}
            spinning={props.snapshot().loading}
            onPress={props.onReload}
          />
        </View>
      </View>

      <Scroll class="flex-1 min-w-0 min-h-0" scrollbar={false} contentClass="p-1.5 gap-1">
        <If
          when={counts().total > 0}
          else={
            <View class="items-center py-8">
              <Text class={`${TYPE.secondary} text-muted-foreground`}>
                {tr(props.host, "git-clean")}
              </Text>
            </View>
          }
        >
          <Each of={groups()} key={(g) => g.id}>
            {(group) => {
              const showHeader = () => counts().hasDualSide || groups().length > 1;
              const expanded = () => !collapsedGroups()[group().id];
              return (
                <View class="flex-col min-w-0">
                  <If when={showHeader()}>
                    <BaseButton
                      accessibilityState={{ expanded: expanded() }}
                      onPress={() =>
                        collapsedGroups.update((prev) => ({
                          ...prev,
                          [group().id]: !prev[group().id],
                        }))
                      }
                      class="h-[24px] flex-row items-center gap-1 px-1.5 rounded-[5px] hover:bg-foreground/5"
                    >
                      <Icon
                        name={expanded() ? "chevron-down" : "chevron-right"}
                        size={11}
                        tintColor={token("muted-foreground")}
                      />
                      <Text class={`${TYPE.caption} font-semibold text-muted-foreground`}>
                        {trCount(props.host, group().titleKey, group().count)}
                      </Text>
                    </BaseButton>
                  </If>
                  <If when={expanded()}>
                    <ChangeTree
                      host={props.host}
                      rows={() => group().rows}
                      selectedKey={selectedKey}
                      interactive={true}
                      showStatusCode={true}
                      testIDPrefix={`git-wt-${group().id}`}
                      onToggleFolder={(key) =>
                        updateGitPane(props.workspaceKey(), { toggleFoldPath: key })
                      }
                      onSelectFile={(row) => selectRow(group().id, row)}
                    />
                  </If>
                </View>
              );
            }}
          </Each>
        </If>
      </Scroll>

      {/* Bottom worktree status card */}
      <If when={!props.narrow() && props.snapshot().displayedRepository}>
        <ResizeDivider
          axis="y"
          invert={true}
          label={tr(props.host, "workspace-resize-pane")}
          value={detailsHeight}
          min={() => 150}
          max={() => Math.max(150, measuredHeight() - 140)}
          onChange={(next) => dragDetailsH.set(next)}
          onCommit={(next) =>
            batch(() => {
              updateGitPane(props.workspaceKey(), { detailsHeight: next });
              dragDetailsH.set(null);
            })
          }
          onReset={() =>
            batch(() => {
              dragDetailsH.set(null);
              updateGitPane(props.workspaceKey(), { detailsHeight: null });
            })
          }
        />
        <View
          testID="git-worktree-status"
          class="flex-col min-w-0 flex-none p-3 gap-2 bg-pane"
          style={{ height: detailsHeight() }}
        >
          <Text class={`${TYPE.secondary} font-semibold text-foreground`}>
            {tr(props.host, "git-worktree-status")}
          </Text>
          <Text class={`${TYPE.caption} text-muted-foreground`}>
            {trCount(props.host, "git-worktree-summary", counts().total)}
          </Text>
          <View class="flex-row items-center flex-wrap gap-1.5">
            <If when={Boolean(props.snapshot().head?.branch)}>
              <BranchChip
                label={props.snapshot().head!.branch!}
                fullRef={`refs/heads/${props.snapshot().head!.branch!}`}
              />
            </If>
            <If when={Boolean(props.snapshot().head?.shortOid)}>
              <Text
                class={`${TYPE.caption} text-muted-foreground px-2 py-0.5 rounded-full bg-inset`}
                style={{ fontFamily: "monospace", fontVariant: ["tabular-nums"] }}
              >
                {props.snapshot().head!.shortOid}
              </Text>
            </If>
          </View>
          <View class="flex-row items-center justify-between pt-1">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {trCount(props.host, "git-staged", counts().staged)}
            </Text>
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {trCount(props.host, "git-unstaged", counts().unstaged)}
            </Text>
          </View>
        </View>
      </If>
    </View>
  );
}
