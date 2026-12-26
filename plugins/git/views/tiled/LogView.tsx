import { Button, Icon, MOTION_CLASS, Select, Spinner, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { computed, List, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input, Popover } from "nsh/base";
import { tr } from "../state/i18n";
import { sameCommitTarget, submitGitAction, updateGitPane } from "../state/store";
import {
  EMPTY_GRAPH_FILTER,
  type GitSnapshotDto,
  type GraphFilterDto,
  type GraphRowDto,
} from "../state/types";
import { GitIconButton, InitialsAvatar, RefPill } from "../shared/GitPills";
import { GIT_BREAKPOINTS, GIT_DIM } from "../shared/tokens";
import { CommitGraphCanvas, graphRailWidth } from "./CommitGraphCanvas";

export interface LogViewProps {
  host: HostContext;
  workspaceKey: () => string | null;
  snapshot: () => GitSnapshotDto;
  width: () => number;
  narrow: () => boolean;
  onReload: () => void;
  onLoadMore: () => void;
}

function parseDateSeconds(raw: string, endOfDay: boolean): number | null {
  const trimmed = raw.trim();
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(trimmed);
  if (!match) return null;
  const year = Number(match[1]);
  const month = Number(match[2]) - 1;
  const day = Number(match[3]);
  const ms = endOfDay
    ? Date.UTC(year, month, day + 1, 0, 0, 0)
    : Date.UTC(year, month, day, 0, 0, 0);
  if (Number.isNaN(ms)) return null;
  return Math.floor(ms / 1000);
}

function hasClearableFilter(f: GraphFilterDto): boolean {
  return Boolean(
    f.branch ||
      f.tag ||
      f.search ||
      f.author ||
      f.path ||
      f.since !== null ||
      f.until !== null ||
      f.firstParent,
  );
}

export function LogView(props: LogViewProps) {
  const fromDraft = signal("");
  const toDraft = signal("");
  const pathDraft = signal(props.snapshot().pane.graphFilter.path ?? "");
  let pathTimer: ReturnType<typeof setTimeout> | null = null;
  let dateTimer: ReturnType<typeof setTimeout> | null = null;

  const pane = () => props.snapshot().pane;
  const filter = () => pane().graphFilter;
  const rows = () => props.snapshot().graph.rows;
  const isTable = computed(() => {
    const w = props.width();
    return w === 0 || w >= GIT_BREAKPOINTS.graphTable;
  });
  const showHashColumn = computed(() => {
    const w = props.width();
    return w === 0 || w >= GIT_BREAKPOINTS.graphHashColumn;
  });
  const maxLane = computed(() => {
    let m = 0;
    for (const r of rows()) {
      if (r.lane.lane > m) m = r.lane.lane;
      for (const rail of r.lane.rails) if (rail.lane > m) m = rail.lane;
      for (const p of r.lane.parents) if (p.lane > m) m = p.lane;
    }
    return m;
  });
  const railW = computed(() => graphRailWidth(maxLane()));

  const patchFilter = (partial: Partial<GraphFilterDto>) => {
    updateGitPane(props.workspaceKey(), {
      graphFilter: { ...filter(), ...partial },
    });
  };

  const applyDatePreset = (days: number | null) => {
    fromDraft.set("");
    toDraft.set("");
    if (days === null) {
      patchFilter({ since: null, until: null });
      return;
    }
    const nowSec = Math.floor(Date.now() / 1000);
    const startOfToday = Math.floor(nowSec / 86400) * 86400;
    patchFilter({ since: startOfToday - days * 86400, until: null });
  };

  const scheduleDateFilter = () => {
    if (dateTimer) clearTimeout(dateTimer);
    dateTimer = setTimeout(() => {
      patchFilter({
        since: parseDateSeconds(fromDraft(), false),
        until: parseDateSeconds(toDraft(), true),
      });
    }, 250);
  };

  const schedulePathFilter = (raw: string) => {
    pathDraft.set(raw);
    if (pathTimer) clearTimeout(pathTimer);
    pathTimer = setTimeout(() => {
      const trimmed = raw.trim();
      if (!trimmed) {
        patchFilter({ path: null, pathBytes: null, pathDirectory: false });
      } else {
        const isDir = trimmed.endsWith("/");
        const normalized = trimmed.replace(/\/+$/, "");
        patchFilter({
          path: normalized || null,
          pathBytes: null,
          pathDirectory: isDir,
        });
      }
    }, 250);
  };

  const selectCommit = (row: GraphRowDto, openPreview: boolean) => {
    updateGitPane(props.workspaceKey(), {
      selected: row.target,
      clearStaleHistoryForSelected: true,
      inspectorOpen: props.narrow() ? true : pane().inspectorOpen,
      previewOpen: openPreview ? true : pane().previewOpen,
    });
  };

  const handleKeyDown = (e: { key: string }) => {
    const list = rows();
    if (list.length === 0) return;
    const idx = list.findIndex((r) => sameCommitTarget(r.target, pane().selected));
    if (e.key === "ArrowDown") {
      const next = list[Math.min(list.length - 1, idx + 1)];
      if (next) selectCommit(next, false);
    } else if (e.key === "ArrowUp") {
      const prev = list[Math.max(0, idx <= 0 ? 0 : idx - 1)];
      if (prev) selectCommit(prev, false);
    } else if (e.key === "Enter" && idx >= 0) {
      selectCommit(list[idx]!, true);
    } else if (e.key === "Escape") {
      if (pane().previewMaximized) {
        updateGitPane(props.workspaceKey(), { previewMaximized: false });
      } else if (pane().previewOpen) {
        updateGitPane(props.workspaceKey(), { previewOpen: false });
      } else if (props.narrow() && pane().inspectorOpen) {
        updateGitPane(props.workspaceKey(), { inspectorOpen: false });
      }
    }
  };

  const authorItems = () => [
    { value: "", title: tr(props.host, "git-filter-author-all") },
    ...props.snapshot().graph.authors.map((a) => ({
      value: `${a.name}\u0000${a.email}`,
      title: a.name,
    })),
  ];
  const selectedAuthorValue = () => {
    const a = filter().author;
    return a ? `${a.name}\u0000${a.email}` : "";
  };

  return (
    <View
      testID="git-log-view"
      focusable={true}
      onKeyDown={handleKeyDown}
      class="flex-1 flex-col min-w-0 min-h-0 bg-pane"
    >
      {/* Single-row filter toolbar */}
      <View class="h-[44px] flex-none flex-row items-center gap-1.5 px-2.5 border-b border-border/45">
        <GitIconButton
          testID="git-toggle-branches"
          icon={pane().branchRailCollapsed ? "panel-left-open" : "panel-left-close"}
          label={tr(props.host, "git-branches")}
          selected={!pane().branchRailCollapsed}
          onPress={() =>
            updateGitPane(props.workspaceKey(), {
              branchRailCollapsed: !pane().branchRailCollapsed,
            })
          }
        />

        {/* Search input */}
        <View class="relative flex-1 min-w-[120px] max-w-[260px]">
          <Input
            testID="git-graph-search"
            value={filter().search ?? ""}
            placeholder={tr(props.host, "git-graph-search")}
            onChange={({ value }) =>
              patchFilter({ search: value.slice(0, 256) || null })
            }
            class="h-[28px] w-full rounded-[8px] bg-inset pl-7 pr-6 text-[12px] text-foreground border border-border/45"
          />
          <View class="absolute left-2 top-0 bottom-0 justify-center" style={{ pointerEvents: "none" }}>
            <Icon name="search" size={12} tintColor={token("muted-foreground")} />
          </View>
          <If when={Boolean(filter().search)}>
            <View class="absolute right-1 top-0 bottom-0 justify-center">
              <GitIconButton
                icon="close"
                size={11}
                label={tr(props.host, "git-clear-filters")}
                onPress={() => patchFilter({ search: null })}
              />
            </View>
          </If>
        </View>

        {/* Author dropdown */}
        <If when={!props.narrow() && props.snapshot().graph.authors.length > 0}>
          <Select
            testID="git-filter-author"
            value={selectedAuthorValue()}
            items={authorItems()}
            accessibilityLabel={tr(props.host, "git-filter-author")}
            onChange={(val) => {
              if (!val) {
                patchFilter({ author: null });
              } else {
                const [name, email] = val.split("\u0000");
                patchFilter({ author: { name: name ?? "", email: email ?? "" } });
              }
            }}
          />
        </If>

        {/* Date filter popover */}
        <If when={!props.narrow()}>
          <Popover
            trigger={
              <View
                testID="git-filter-date-trigger"
                class={`h-[26px] px-2 flex-row items-center gap-1 rounded-full ${MOTION_CLASS.button} ${
                  filter().since !== null || filter().until !== null
                    ? "bg-selected-row shadow-sm"
                    : "hover:bg-foreground/6"
                }`}
              >
                <Icon name="calendar" size={13} tintColor={token("muted-foreground")} />
                <Text class={`${TYPE.caption} text-muted-foreground`}>
                  {tr(props.host, "git-filter-date")}
                </Text>
              </View>
            }
            popupClass={`w-[228px] rounded-[12px] border border-border/70 bg-popover p-3 gap-2 shadow-md ${MOTION_CLASS.menuPopup}`}
          >
            <View class="flex-row flex-wrap gap-1">
              <Button variant="ghost" size="sm" onPress={() => applyDatePreset(null)}>
                <Text class={TYPE.caption}>{tr(props.host, "git-filter-date-all")}</Text>
              </Button>
              <Button variant="ghost" size="sm" onPress={() => applyDatePreset(0)}>
                <Text class={TYPE.caption}>{tr(props.host, "git-filter-date-today")}</Text>
              </Button>
              <Button variant="ghost" size="sm" onPress={() => applyDatePreset(7)}>
                <Text class={TYPE.caption}>{tr(props.host, "git-filter-date7d")}</Text>
              </Button>
              <Button variant="ghost" size="sm" onPress={() => applyDatePreset(30)}>
                <Text class={TYPE.caption}>{tr(props.host, "git-filter-date30d")}</Text>
              </Button>
            </View>
            <View class="flex-col gap-1.5">
              <Input
                value={fromDraft()}
                placeholder="YYYY-MM-DD (from)"
                onChange={({ value }) => {
                  fromDraft.set(value);
                  scheduleDateFilter();
                }}
                class="h-[26px] rounded-[7px] bg-inset px-2 text-[12px] text-foreground border border-border/45"
              />
              <Input
                value={toDraft()}
                placeholder="YYYY-MM-DD (to)"
                onChange={({ value }) => {
                  toDraft.set(value);
                  scheduleDateFilter();
                }}
                class="h-[26px] rounded-[7px] bg-inset px-2 text-[12px] text-foreground border border-border/45"
              />
            </View>
          </Popover>
        </If>

        {/* Path filter popover */}
        <If when={!props.narrow()}>
          <Popover
            trigger={
              <View
                testID="git-filter-path-trigger"
                class={`h-[26px] px-2 flex-row items-center gap-1 rounded-full ${MOTION_CLASS.button} ${
                  filter().path ? "bg-selected-row shadow-sm" : "hover:bg-foreground/6"
                }`}
              >
                <Icon name="file" size={13} tintColor={token("muted-foreground")} />
                <Text class={`${TYPE.caption} text-muted-foreground`}>
                  {tr(props.host, "git-filter-path")}
                </Text>
              </View>
            }
            popupClass={`w-[228px] rounded-[12px] border border-border/70 bg-popover p-3 gap-2 shadow-md ${MOTION_CLASS.menuPopup}`}
          >
            <Input
              value={pathDraft()}
              placeholder="src/ or README.md"
              onChange={({ value }) => schedulePathFilter(value)}
              class="h-[26px] rounded-[7px] bg-inset px-2 text-[12px] text-foreground border border-border/45"
            />
            <If when={Boolean(filter().path)}>
              <Button
                variant="ghost"
                size="sm"
                onPress={() => {
                  pathDraft.set("");
                  patchFilter({ path: null, pathBytes: null, pathDirectory: false });
                }}
              >
                <Text class={TYPE.caption}>{tr(props.host, "git-clear-filters")}</Text>
              </Button>
            </If>
          </Popover>
        </If>

        {/* Clear filters */}
        <If when={hasClearableFilter(filter())}>
          <BaseButton
            testID="git-clear-filters"
            onPress={() => {
              pathDraft.set("");
              fromDraft.set("");
              toDraft.set("");
              updateGitPane(props.workspaceKey(), {
                graphFilter: { ...EMPTY_GRAPH_FILTER },
              });
            }}
            class={`h-[26px] px-2 rounded-full bg-inset hover:bg-foreground/8 flex-row items-center gap-1 ${MOTION_CLASS.button}`}
          >
            <Icon name="close" size={11} tintColor={token("muted-foreground")} />
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.host, "git-clear-filters")}
            </Text>
          </BaseButton>
        </If>

        <View class="flex-1" />

        <GitIconButton
          testID="git-linear-toggle"
          icon="git-commit"
          label={tr(props.host, "git-linear-history")}
          selected={filter().firstParent}
          onPress={() => patchFilter({ firstParent: !filter().firstParent })}
        />
        <GitIconButton
          testID="git-log-refresh"
          icon="refresh-cw"
          label={tr(props.host, "git-refresh")}
          spinning={props.snapshot().loading}
          onPress={props.onReload}
        />
        <If when={!props.narrow()}>
          <GitIconButton
            testID="git-toggle-inspector"
            icon="panel-right"
            label={tr(props.host, "git-inspector")}
            selected={!pane().inspectorCollapsed}
            onPress={() =>
              updateGitPane(props.workspaceKey(), {
                inspectorCollapsed: !pane().inspectorCollapsed,
              })
            }
          />
        </If>
      </View>

      {/* Table column header (wide / medium table layout) */}
      <If when={isTable() && rows().length > 0}>
        <View class="h-[26px] flex-none flex-row items-center px-2 border-b border-border/40 bg-inset/45">
          <View style={{ width: railW() }} class="flex-none" />
          <Text class={`flex-1 min-w-0 ${TYPE.caption} font-medium text-muted-foreground`}>
            {tr(props.host, "git-col-subject")}
          </Text>
          <Text class={`w-[128px] flex-none ${TYPE.caption} font-medium text-muted-foreground pl-2`}>
            {tr(props.host, "git-col-author")}
          </Text>
          <Text class={`w-[88px] flex-none ${TYPE.caption} font-medium text-muted-foreground text-right`}>
            {tr(props.host, "git-col-time")}
          </Text>
          <If when={showHashColumn()}>
            <Text class={`w-[72px] flex-none ${TYPE.caption} font-medium text-muted-foreground text-right`}>
              {tr(props.host, "git-col-hash")}
            </Text>
          </If>
        </View>
      </If>

      {/* Graph list */}
      <If
        when={rows().length > 0}
        else={
          <View class="flex-1 items-center justify-center p-8 gap-2">
            <If
              when={props.snapshot().loading}
              else={
                <Text class={`${TYPE.secondary} text-muted-foreground`}>
                  {hasClearableFilter(filter())
                    ? tr(props.host, "git-no-matching-commits")
                    : tr(props.host, "git-unborn")}
                </Text>
              }
            >
              <Spinner size={16} />
              <Text class={`${TYPE.secondary} text-muted-foreground`}>
                {tr(props.host, "git-loading")}
              </Text>
            </If>
          </View>
        }
      >
        <List
          testID="git-graph-list"
          each={rows()}
          keyExtractor={(row) => row.commit.oid}
          estimatedItemSize={isTable() ? GIT_DIM.graphRowHeight : 52}
          loadMoreThreshold={0.5}
          onLoadMore={props.onLoadMore}
          class="flex-1 min-w-0 min-h-0"
          footer={
            <If when={Boolean(props.snapshot().graph.error)}>
              <View class="flex-row items-center justify-center gap-2 py-3">
                <Text class={`${TYPE.caption} text-destructive`}>
                  {props.snapshot().graph.error}
                </Text>
                <Button
                  variant="secondary"
                  size="sm"
                  onPress={() => {
                    if (props.snapshot().graph.nextCursor) props.onLoadMore();
                    else {
                      submitGitAction(
                        props.workspaceKey(),
                        { type: "graph", filter: filter(), topology: false, limit: 100 },
                        props.host,
                      );
                    }
                  }}
                >
                  <Text class={TYPE.caption}>{tr(props.host, "git-retry-page")}</Text>
                </Button>
              </View>
            </If>
          }
        >
          {(row) => {
            const selected = () => sameCommitTarget(row().target, pane().selected);
            const refs = () => row().refs.slice(0, 3);
            return (
              <BaseButton
                testID={`git-commit-row-${row().commit.shortOid}`}
                selected={selected()}
                accessibilityLabel={`${row().commit.subject} · ${row().commit.shortOid}`}
                onPress={() => selectCommit(row(), false)}
                class="flex-row items-center min-w-0 w-full px-2 transition-colors duration-100 ease-out hover:bg-foreground/5 active:bg-foreground/8 selected:bg-selected-row"
                style={{ height: isTable() ? GIT_DIM.graphRowHeight : 52 }}
              >
                <CommitGraphCanvas
                  lane={row().lane}
                  isMerge={row().commit.parents.length > 1}
                  isHead={row().commit.isHead}
                  isSelected={selected()}
                  width={railW()}
                  height={isTable() ? GIT_DIM.graphRowHeight : 52}
                />
                <If
                  when={isTable()}
                  else={
                    <View class="flex-1 flex-col justify-center min-w-0 pl-1.5 gap-0.5">
                      <View class="flex-row items-center gap-2 min-w-0">
                        <Text
                          class={`flex-1 min-w-0 truncate ${TYPE.secondary} text-foreground ${
                            selected() || row().commit.isHead ? "font-semibold" : ""
                          }`}
                          style={{ numberOfLines: 1 }}
                        >
                          {row().commit.subject}
                        </Text>
                        <Text
                          class={`${TYPE.caption} text-muted-foreground flex-none`}
                          style={{ fontFamily: "monospace", fontVariant: ["tabular-nums"] }}
                        >
                          {row().commit.shortOid}
                        </Text>
                      </View>
                      <View class="flex-row items-center gap-1.5 min-w-0">
                        <Text
                          class={`${TYPE.caption} text-muted-foreground truncate`}
                          style={{ numberOfLines: 1 }}
                        >
                          {`${row().commit.author} · ${row().commit.relativeTime}`}
                        </Text>
                        <Each of={refs()} key={(r) => r.fullRef}>
                          {(refItem) => <RefPill item={refItem()} compact={true} />}
                        </Each>
                      </View>
                    </View>
                  }
                >
                  <View class="flex-1 flex-row items-center gap-1.5 min-w-0 pr-2">
                    <Each of={refs()} key={(r) => r.fullRef}>
                      {(refItem) => <RefPill item={refItem()} compact={true} />}
                    </Each>
                    <Text
                      class={`flex-1 min-w-0 truncate ${TYPE.secondary} text-foreground ${
                        selected() || row().commit.isHead ? "font-semibold" : ""
                      }`}
                      style={{ numberOfLines: 1 }}
                    >
                      {row().commit.subject}
                    </Text>
                  </View>
                  <View class="w-[128px] flex-none flex-row items-center gap-1.5 pl-2 min-w-0">
                    <InitialsAvatar name={row().commit.author} size={19} />
                    <Text
                      class={`flex-1 min-w-0 truncate ${TYPE.caption} text-muted-foreground`}
                      style={{ numberOfLines: 1 }}
                    >
                      {row().commit.author}
                    </Text>
                  </View>
                  <Text
                    class={`w-[88px] flex-none ${TYPE.caption} text-muted-foreground text-right truncate`}
                    style={{ numberOfLines: 1 }}
                  >
                    {row().commit.relativeTime}
                  </Text>
                  <If when={showHashColumn()}>
                    <Text
                      class={`w-[72px] flex-none ${TYPE.caption} text-muted-foreground text-right`}
                      style={{ fontFamily: "monospace", fontVariant: ["tabular-nums"] }}
                    >
                      {row().commit.shortOid}
                    </Text>
                  </If>
                </If>
              </BaseButton>
            );
          }}
        </List>
      </If>
    </View>
  );
}
