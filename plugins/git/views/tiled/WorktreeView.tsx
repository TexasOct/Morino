import {
  FileIcon,
  GLASS_CLASS,
  glassShadow,
  Icon,
  MOTION_CLASS,
  TYPE,
  unifiedMonoFontStack,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { diffSideLabelKey, tr, trCount } from "../state/i18n";
import { updateGitPane } from "../state/store";
import type {
  ChangeRowDto,
  GitSnapshotDto,
  StatusGroupDto,
  WorktreeFileDto,
} from "../state/types";
import { ChangeTree } from "../shared/ChangeTree";
import { GitIconButton, LineStats } from "../shared/GitPills";
import { PatchView } from "../shared/PatchView";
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

type ScopeFilter = "all" | "staged" | "unstaged" | "conflicts";

function sameWorktreeFile(
  a: WorktreeFileDto | null | undefined,
  b: WorktreeFileDto | null | undefined,
): boolean {
  if (!a || !b) return false;
  return a.path === b.path && a.side === b.side;
}

function sidePillClass(side: string): string {
  switch (side) {
    case "staged":
      return "bg-git-added/14 text-git-added";
    case "unstaged":
      return "bg-git-modified/14 text-git-modified";
    default:
      return "bg-inset text-muted-foreground";
  }
}

function filterGroupRows(
  group: StatusGroupDto,
  query: string,
  flat: boolean,
): ChangeRowDto[] {
  const q = query.trim().toLowerCase();
  if (!q) return group.rows;
  const matchingFileKeys: string[] = [];
  for (const row of group.rows) {
    if (!row.directory) {
      if (row.key.toLowerCase().includes(q) || row.name.toLowerCase().includes(q)) {
        matchingFileKeys.push(row.key);
      }
    }
  }
  if (flat) {
    return group.rows.filter(
      (row) => !row.directory && matchingFileKeys.includes(row.key),
    );
  }
  return group.rows.filter((row) => {
    if (!row.directory) return matchingFileKeys.includes(row.key);
    const prefix = `${row.key}/`;
    return matchingFileKeys.some((key) => key.startsWith(prefix));
  });
}

/** Right-side (center flex-1) read-only worktree diff panel. */
export function WorktreeContent(props: WorktreeViewProps) {
  const pane = () => props.snapshot().pane;
  const wtDiff = () => props.snapshot().worktreeDiff;
  const ordered = () => wtDiff().orderedFiles;
  const selected = () => pane().worktreeFile;
  const currentIdx = () =>
    ordered().findIndex((f) => sameWorktreeFile(f, selected()));
  const liveSelected = () => {
    const idx = currentIdx();
    return idx >= 0 ? ordered()[idx]! : selected();
  };
  const step = (delta: number) => {
    const next = ordered()[currentIdx() + delta];
    if (next) {
      updateGitPane(props.workspaceKey(), {
        worktreeFile: next,
        worktreeClosed: false,
      });
    }
  };
  const handleKeyDown = (e: { key: string }) => {
    if (ordered().length === 0) return;
    if (e.key === "ArrowDown") step(1);
    else if (e.key === "ArrowUp") step(-1);
  };

  return (
    <View
      testID="git-worktree-view"
      focusable={true}
      onKeyDown={handleKeyDown}
      class="flex-1 flex-col min-w-0 min-h-0"
    >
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
            {/* Grouped Dia-style Diff toolbar */}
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
                  <View
                    class={`h-[18px] px-1.5 rounded-full items-center justify-center flex-none ${sidePillClass(
                      selected()!.side,
                    )}`}
                  >
                    <Text
                      class={`${TYPE.caption} font-medium`}
                      style={{ numberOfLines: 1 }}
                    >
                      {tr(props.host, diffSideLabelKey(selected()!.side))}
                    </Text>
                  </View>
                  <LineStats lines={liveSelected()?.lines} compact={true} />
                  <If when={currentIdx() >= 0 && ordered().length > 0}>
                    <Text
                      class={`${TYPE.caption} text-muted-foreground flex-none`}
                      style={{ fontVariant: ["tabular-nums"], numberOfLines: 1 }}
                    >
                      {`${currentIdx() + 1} / ${ordered().length}`}
                    </Text>
                  </If>
                </If>
              </View>

              <View class="flex-row items-center flex-none">
                <View class="flex-row items-center gap-0.5">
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
                </View>

                <View class="w-px h-3.5 bg-border/60 mx-1 flex-none" />

                <GitIconButton
                  icon="copy"
                  label={tr(props.host, "git-copy-path")}
                  disabled={!selected()}
                  onPress={() => {
                    const p = selected()?.path;
                    if (p) props.host.daemon.copyText(p);
                  }}
                />

                <View class="w-px h-3.5 bg-border/60 mx-1 flex-none" />

                <View
                  class={`flex-row items-center gap-0.5 p-0.5 ${GLASS_CLASS.track}`}
                  style={{ boxShadow: glassShadow() }}
                >
                  <GitIconButton
                    icon="space"
                    size={13}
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
                    size={13}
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
                    size={13}
                    label={tr(props.host, "git-split-diff")}
                    selected={pane().diffSplit}
                    onPress={() =>
                      updateGitPane(props.workspaceKey(), {
                        diffSplit: !pane().diffSplit,
                      })
                    }
                  />
                </View>

                <View class="w-px h-3.5 bg-border/60 mx-1 flex-none" />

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
              loading={() => props.snapshot().loading}
              error={() => props.snapshot().error}
              nativeTestID="git-worktree-diff-native"
              onExpandPatch={props.onExpandPatch}
              onRetry={props.onReload}
            />
          </If>
        </If>
      </If>
    </View>
  );
}

/** Left-column read-only changed files tree with search, scope pills, and compact bottom status strip. */
export function WorktreeFilesRail(props: WorktreeViewProps) {
  const collapsedGroups = signal<Record<string, boolean>>({});
  const scopeFilter = signal<ScopeFilter>("all");
  const fileQuery = signal("");

  const pane = () => props.snapshot().pane;
  const counts = () => props.snapshot().statusCounts;
  const allGroups = () =>
    props.snapshot().statusGroups.filter((g) => g.count > 0);
  const visibleGroups = () => {
    const scope = scopeFilter();
    const q = fileQuery();
    return allGroups()
      .filter((g) => scope === "all" || g.id === scope)
      .map((g) => ({
        group: g,
        rows: filterGroupRows(g, q, props.worktreeFlat()),
      }))
      .filter((item) => !q.trim() || item.rows.length > 0);
  };

  const allDirKeys = () => {
    const keys: string[] = [];
    for (const g of allGroups()) {
      for (const row of g.rows) {
        if (row.directory) keys.push(row.key);
      }
    }
    return keys;
  };
  const anyFolded = () => pane().foldedPaths.length > 0;
  const toggleExpandAll = () => {
    if (anyFolded()) {
      updateGitPane(props.workspaceKey(), { setFoldedPaths: [] });
    } else {
      updateGitPane(props.workspaceKey(), { setFoldedPaths: allDirKeys() });
    }
  };

  const selectedKeyForGroup = (groupId: string) => () => {
    const wf = pane().worktreeFile;
    if (!wf) return null;
    const matchesSide =
      groupId === "staged" ? wf.side === "staged" : wf.side !== "staged";
    return matchesSide ? wf.path : null;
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

  const barTotal = () =>
    Math.max(1, counts().staged + counts().unstaged + counts().conflicts);
  const stagedPct = () => `${(counts().staged / barTotal()) * 100}%`;
  const unstagedPct = () => `${(counts().unstaged / barTotal()) * 100}%`;
  const conflictPct = () => `${(counts().conflicts / barTotal()) * 100}%`;

  const scopePill = (id: ScopeFilter, label: string, count: number) => {
    const active = () => scopeFilter() === id;
    return (
      <BaseButton
        testID={`git-wt-scope-${id}`}
        selected={active()}
        onPress={() => scopeFilter.set(id)}
        class={`h-[22px] px-2 rounded-full flex-row items-center gap-1 flex-none transition-colors duration-100 ease-out ${MOTION_CLASS.button} ${
          active()
            ? "bg-selected-row shadow-sm"
            : "hover:bg-foreground/6"
        }`}
      >
        <Text
          class={`${TYPE.caption} ${
            active() ? "font-semibold text-foreground" : "text-muted-foreground"
          }`}
          style={{ numberOfLines: 1 }}
        >
          {label}
        </Text>
        <Text
          class={`${TYPE.caption} ${
            active() ? "text-foreground/75" : "text-muted-foreground/75"
          }`}
          style={{ fontVariant: ["tabular-nums"], numberOfLines: 1 }}
        >
          {String(count)}
        </Text>
      </BaseButton>
    );
  };

  return (
    <View
      testID="git-worktree-files"
      class="flex-1 flex-col min-w-0 min-h-0 border-r border-border/45"
    >
      {/* Header */}
      <View class="h-[44px] flex-none flex-row items-center justify-between gap-2 px-3 border-b border-border/45">
        <View class="flex-row items-center gap-1.5 min-w-0 flex-1">
          <Text class={`${TYPE.secondary} font-semibold text-foreground truncate`}>
            {tr(props.host, "git-files")}
          </Text>
          <View class="h-[18px] px-1.5 rounded-full bg-inset items-center justify-center flex-none">
            <Text
              class={`${TYPE.caption} text-muted-foreground`}
              style={{ fontVariant: ["tabular-nums"] }}
            >
              {String(counts().total)}
            </Text>
          </View>
          <LineStats lines={counts().totalLines} compact={true} />
        </View>
        <View class="flex-row items-center gap-0.5 flex-none">
          <GitIconButton
            testID="git-wt-toggle-fold-all"
            icon={anyFolded() ? "unfold" : "fold"}
            label={tr(props.host, anyFolded() ? "git-expand-all" : "git-collapse-all")}
            disabled={props.worktreeFlat() || allDirKeys().length === 0}
            onPress={toggleExpandAll}
          />
          <GitIconButton
            testID="git-wt-toggle-flat"
            icon="list"
            label={tr(props.host, "git-flat-list")}
            selected={props.worktreeFlat()}
            onPress={() => props.onSetFlat(!props.worktreeFlat())}
          />
          <GitIconButton
            testID="git-wt-refresh"
            icon="refresh-cw"
            label={tr(props.host, "git-refresh")}
            spinning={props.snapshot().loading}
            onPress={props.onReload}
          />
        </View>
      </View>

      {/* Compact search + scope filter pills */}
      <If when={counts().total > 0}>
        <View class="flex-col gap-1.5 px-2 py-2 border-b border-border/40">
          <View class="relative w-full">
            <Input
              testID="git-wt-search"
              value={fileQuery()}
              placeholder={tr(props.host, "git-filter-files")}
              onChange={({ value }) => fileQuery.set(value)}
              class="h-[26px] w-full rounded-[7px] bg-inset pl-6 pr-6 text-[11.5px] text-foreground placeholder:text-muted-foreground border border-border/45"
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
            />
            <View
              class="absolute left-2 top-0 bottom-0 justify-center"
              style={{ pointerEvents: "none" }}
            >
              <Icon name="search" size={11} tintColor={token("icon")} />
            </View>
            <If when={Boolean(fileQuery())}>
              <View class="absolute right-0.5 top-0 bottom-0 justify-center">
                <GitIconButton
                  icon="close"
                  size={10}
                  label={tr(props.host, "git-clear-filters")}
                  onPress={() => fileQuery.set("")}
                />
              </View>
            </If>
          </View>
          <View
            class={`flex-row flex-wrap items-center gap-0.5 p-0.5 ${GLASS_CLASS.track}`}
            style={{ boxShadow: glassShadow() }}
          >
            {scopePill("all", tr(props.host, "git-all-files"), counts().total)}
            {scopePill("staged", tr(props.host, "git-staged-label"), counts().staged)}
            {scopePill("unstaged", tr(props.host, "git-unstaged-label"), counts().unstaged)}
            <If when={counts().conflicts > 0}>
              {scopePill(
                "conflicts",
                tr(props.host, "git-conflicts-label"),
                counts().conflicts,
              )}
            </If>
          </View>
        </View>
      </If>

      {/* File tree */}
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
          <If
            when={visibleGroups().length > 0}
            else={
              <View class="items-center py-8">
                <Text class={`${TYPE.secondary} text-muted-foreground`}>
                  {tr(props.host, "git-no-matching-commits")}
                </Text>
              </View>
            }
          >
            <Each of={visibleGroups()} key={(item) => item.group.id}>
              {(item) => {
                const group = () => item().group;
                const rows = () => item().rows;
                const showHeader = () =>
                  scopeFilter() === "all" &&
                  (counts().hasDualSide || allGroups().length > 1);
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
                          tintColor={token("icon")}
                        />
                        <Text class={`${TYPE.caption} font-semibold text-muted-foreground`}>
                          {trCount(props.host, group().titleKey, group().count)}
                        </Text>
                      </BaseButton>
                    </If>
                    <If when={expanded()}>
                      <ChangeTree
                        host={props.host}
                        rows={rows}
                        selectedKey={selectedKeyForGroup(group().id)}
                        interactive={true}
                        showStatusCode={true}
                        flat={props.worktreeFlat()}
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
        </If>
      </Scroll>

      {/* Compact fixed bottom status summary strip (~52px) */}
      <If when={!props.narrow() && props.snapshot().displayedRepository}>
        <View
          testID="git-worktree-status"
          class="flex-none flex-col gap-1.5 px-3 py-2 border-t border-border/45 bg-inset/35"
        >
          <View class="h-[3px] flex-row rounded-full overflow-hidden bg-inset w-full">
            <If when={counts().staged > 0}>
              <View
                class="h-full bg-git-added"
                style={{ width: stagedPct() as `${number}%` }}
              />
            </If>
            <If when={counts().unstaged > 0}>
              <View
                class="h-full bg-git-modified"
                style={{ width: unstagedPct() as `${number}%` }}
              />
            </If>
            <If when={counts().conflicts > 0}>
              <View
                class="h-full bg-git-conflict"
                style={{ width: conflictPct() as `${number}%` }}
              />
            </If>
          </View>
          <View class="flex-row items-center justify-between gap-2 min-w-0">
            <View class="flex-row items-center gap-1.5 min-w-0 flex-1">
              <Text
                class={`${TYPE.caption} text-muted-foreground truncate`}
                style={{ fontVariant: ["tabular-nums"], numberOfLines: 1 }}
              >
                {counts().conflicts > 0
                  ? `${tr(props.host, "git-staged-label")} ${counts().staged} · ${tr(props.host, "git-unstaged-label")} ${counts().unstaged} · ${tr(props.host, "git-conflicts-label")} ${counts().conflicts}`
                  : `${tr(props.host, "git-staged-label")} ${counts().staged} · ${tr(props.host, "git-unstaged-label")} ${counts().unstaged}`}
              </Text>
            </View>
            <If when={Boolean(props.snapshot().head?.shortOid)}>
              <BaseButton
                testID="git-wt-copy-head"
                accessibilityLabel={tr(props.host, "git-copy-hash")}
                onPress={() => {
                  const oid = props.snapshot().head?.oid ?? props.snapshot().head?.shortOid;
                  if (oid) props.host.daemon.copyText(oid);
                }}
                class="h-[18px] px-1.5 rounded-[4px] bg-inset hover:bg-foreground/10 items-center justify-center flex-none"
              >
                <Text
                  class={`${TYPE.caption} text-muted-foreground`}
                  style={{ fontFamily: unifiedMonoFontStack(), fontVariant: ["tabular-nums"] }}
                >
                  {`HEAD ${props.snapshot().head!.shortOid}`}
                </Text>
              </BaseButton>
            </If>
          </View>
        </View>
      </If>
    </View>
  );
}

/** Keeps unused GIT_DIM cleanly imported for future density tweaks if needed. */
export const _WORKTREE_ROW_HEIGHT = GIT_DIM.treeRowHeight;
