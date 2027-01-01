import { Button, GLASS_CLASS, glassOverlayStyle, glassPopupMacos, glassShadow, Icon, MOTION_CLASS, Select, Spinner, TYPE, unifiedMonoFontStack } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { computed, effect, List, signal, Text, token, View } from "nsh";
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
  const activeDatePreset = signal<number | null>(null);
  const searchDraft = signal(props.snapshot().pane.graphFilter.search ?? "");
  let lastExternalSearch = props.snapshot().pane.graphFilter.search ?? "";
  const pathDraft = signal(props.snapshot().pane.graphFilter.path ?? "");
  let pathTimer: ReturnType<typeof setTimeout> | null = null;
  let dateTimer: ReturnType<typeof setTimeout> | null = null;

  const pane = () => props.snapshot().pane;
  const filter = () => pane().graphFilter;
  effect(() => {
    const ext = filter().search ?? "";
    if (ext === lastExternalSearch) return;
    lastExternalSearch = ext;
    if (searchDraft() !== ext) searchDraft.set(ext);
  });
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
    activeDatePreset.set(days);
    if (days === null) {
      patchFilter({ since: null, until: null });
      return;
    }
    const nowSec = Math.floor(Date.now() / 1000);
    const startOfToday = Math.floor(nowSec / 86400) * 86400;
    patchFilter({ since: startOfToday - days * 86400, until: null });
  };

  const scheduleDateFilter = () => {
    activeDatePreset.set(null);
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
      class="flex-1 flex-col min-w-0 min-h-0"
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
            value={searchDraft()}
            placeholder={tr(props.host, "git-graph-search")}
            onChange={({ value }) => {
              const clamped = value.slice(0, 256);
              searchDraft.set(clamped);
              lastExternalSearch = clamped;
              patchFilter({ search: clamped || null });
            }}
            class="h-[28px] w-full rounded-full bg-inset pl-7 pr-6 text-[12px] text-foreground placeholder:text-muted-foreground border border-border/55"
            style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
          />
          <View class="absolute left-2.5 top-0 bottom-0 justify-center" style={{ pointerEvents: "none" }}>
            <Icon name="search" size={12} tintColor={token("icon")} />
          </View>
          <If when={Boolean(searchDraft() || filter().search)}>
            <View class="absolute right-1 top-0 bottom-0 justify-center">
              <GitIconButton
                icon="close"
                size={11}
                label={tr(props.host, "git-clear-filters")}
                onPress={() => {
                  searchDraft.set("");
                  lastExternalSearch = "";
                  patchFilter({ search: null });
                }}
              />
            </View>
          </If>
        </View>

        {/* Author dropdown */}
        <If when={!props.narrow() && props.snapshot().graph.authors.length > 0}>
          <Select
            testID="git-filter-author"
            variant="pill"
            size="sm"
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
                class={`h-[28px] px-2.5 flex-row items-center gap-1.5 rounded-full ${MOTION_CLASS.button} ${
                  filter().since !== null || filter().until !== null
                    ? GLASS_CLASS.liftedPill
                    : GLASS_CLASS.pill
                }`}
                style={{ boxShadow: glassShadow() }}
              >
                <Icon
                  name="calendar"
                  size={12}
                  tintColor={token(
                    filter().since !== null || filter().until !== null
                      ? "icon-active"
                      : "icon",
                  )}
                />
                <Text
                  class={`${TYPE.secondary} ${
                    filter().since !== null || filter().until !== null
                      ? "text-foreground font-medium"
                      : "text-muted-foreground"
                  }`}
                >
                  {tr(props.host, "git-filter-date")}
                </Text>
                <If when={filter().since !== null || filter().until !== null}>
                  <View class="w-[5px] h-[5px] rounded-full bg-primary flex-none" />
                </If>
              </View>
            }
            popupClass={`w-[264px] rounded-[14px] p-3.5 gap-3 ${MOTION_CLASS.menuPopup}`}
            popupStyle={glassOverlayStyle("popover")}
            popupMacos={glassPopupMacos()}
            popupStartingClass={MOTION_CLASS.menuStartingDown}
            popupEndingClass={MOTION_CLASS.menuEndingDown}
          >
            <View class="flex-row items-center justify-between">
              <Text class={`${TYPE.secondary} font-semibold text-foreground`}>
                {tr(props.host, "git-filter-date")}
              </Text>
              <If when={filter().since !== null || filter().until !== null}>
                <BaseButton
                  onPress={() => applyDatePreset(null)}
                  class="px-1.5 py-0.5 rounded-full hover:bg-foreground/6"
                >
                  <Text class={`${TYPE.caption} text-primary font-medium`}>
                    {tr(props.host, "git-clear-filters")}
                  </Text>
                </BaseButton>
              </If>
            </View>

            <View class="flex-col gap-1.5">
              <View class="flex-row gap-1.5">
                <BaseButton
                  onPress={() => applyDatePreset(null)}
                  class={`h-[28px] flex-1 rounded-full items-center justify-center px-2 ${MOTION_CLASS.button} ${
                    activeDatePreset() === null && filter().since === null && filter().until === null
                      ? "bg-primary"
                      : GLASS_CLASS.pill
                  }`}
                >
                  <Text
                    class={`${TYPE.caption} ${
                      activeDatePreset() === null && filter().since === null && filter().until === null
                        ? "text-primary-foreground font-medium"
                        : "text-popover-foreground"
                    }`}
                  >
                    {tr(props.host, "git-filter-date-all")}
                  </Text>
                </BaseButton>
                <BaseButton
                  onPress={() => applyDatePreset(0)}
                  class={`h-[28px] flex-1 rounded-full items-center justify-center px-2 ${MOTION_CLASS.button} ${
                    activeDatePreset() === 0 ? "bg-primary" : GLASS_CLASS.pill
                  }`}
                >
                  <Text
                    class={`${TYPE.caption} ${
                      activeDatePreset() === 0
                        ? "text-primary-foreground font-medium"
                        : "text-popover-foreground"
                    }`}
                  >
                    {tr(props.host, "git-filter-date-today")}
                  </Text>
                </BaseButton>
              </View>
              <View class="flex-row gap-1.5">
                <BaseButton
                  onPress={() => applyDatePreset(7)}
                  class={`h-[28px] flex-1 rounded-full items-center justify-center px-2 ${MOTION_CLASS.button} ${
                    activeDatePreset() === 7 ? "bg-primary" : GLASS_CLASS.pill
                  }`}
                >
                  <Text
                    class={`${TYPE.caption} ${
                      activeDatePreset() === 7
                        ? "text-primary-foreground font-medium"
                        : "text-popover-foreground"
                    }`}
                  >
                    {tr(props.host, "git-filter-date7d")}
                  </Text>
                </BaseButton>
                <BaseButton
                  onPress={() => applyDatePreset(30)}
                  class={`h-[28px] flex-1 rounded-full items-center justify-center px-2 ${MOTION_CLASS.button} ${
                    activeDatePreset() === 30 ? "bg-primary" : GLASS_CLASS.pill
                  }`}
                >
                  <Text
                    class={`${TYPE.caption} ${
                      activeDatePreset() === 30
                        ? "text-primary-foreground font-medium"
                        : "text-popover-foreground"
                    }`}
                  >
                    {tr(props.host, "git-filter-date30d")}
                  </Text>
                </BaseButton>
              </View>
            </View>

            <View class="h-px bg-border/45 w-full" />

            <View class="flex-col gap-2">
              <View class="flex-col gap-1">
                <Text class={`${TYPE.caption} text-muted-foreground`}>
                  {tr(props.host, "git-filter-date-from")}
                </Text>
                <Input
                  value={fromDraft()}
                  placeholder="YYYY-MM-DD"
                  onChange={({ value }) => {
                    fromDraft.set(value);
                    scheduleDateFilter();
                  }}
                  class="h-[30px] w-full rounded-[8px] bg-inset px-2.5 text-[12px] text-foreground placeholder:text-muted-foreground border border-border/55"
                  style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
                />
              </View>
              <View class="flex-col gap-1">
                <Text class={`${TYPE.caption} text-muted-foreground`}>
                  {tr(props.host, "git-filter-date-to")}
                </Text>
                <Input
                  value={toDraft()}
                  placeholder="YYYY-MM-DD"
                  onChange={({ value }) => {
                    toDraft.set(value);
                    scheduleDateFilter();
                  }}
                  class="h-[30px] w-full rounded-[8px] bg-inset px-2.5 text-[12px] text-foreground placeholder:text-muted-foreground border border-border/55"
                  style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
                />
              </View>
            </View>
          </Popover>
        </If>

        {/* Path filter popover */}
        <If when={!props.narrow()}>
          <Popover
            trigger={
              <View
                testID="git-filter-path-trigger"
                class={`h-[28px] px-2.5 flex-row items-center gap-1.5 rounded-full ${MOTION_CLASS.button} ${
                  filter().path ? GLASS_CLASS.liftedPill : GLASS_CLASS.pill
                }`}
                style={{ boxShadow: glassShadow() }}
              >
                <Icon
                  name="file"
                  size={12}
                  tintColor={token(filter().path ? "icon-active" : "icon")}
                />
                <Text
                  class={`${TYPE.secondary} truncate ${
                    filter().path ? "text-foreground font-medium" : "text-muted-foreground"
                  }`}
                  style={{ maxWidth: 120, numberOfLines: 1 }}
                >
                  {filter().path ?? tr(props.host, "git-filter-path")}
                </Text>
              </View>
            }
            popupClass={`w-[264px] rounded-[14px] p-3.5 gap-2.5 ${MOTION_CLASS.menuPopup}`}
            popupStyle={glassOverlayStyle("popover")}
            popupMacos={glassPopupMacos()}
            popupStartingClass={MOTION_CLASS.menuStartingDown}
            popupEndingClass={MOTION_CLASS.menuEndingDown}
          >
            <View class="flex-row items-center justify-between">
              <Text class={`${TYPE.secondary} font-semibold text-foreground`}>
                {tr(props.host, "git-filter-path")}
              </Text>
              <If when={Boolean(pathDraft() || filter().path)}>
                <BaseButton
                  onPress={() => {
                    pathDraft.set("");
                    patchFilter({ path: null, pathBytes: null, pathDirectory: false });
                  }}
                  class="px-1.5 py-0.5 rounded-full hover:bg-foreground/6"
                >
                  <Text class={`${TYPE.caption} text-primary font-medium`}>
                    {tr(props.host, "git-clear-filters")}
                  </Text>
                </BaseButton>
              </If>
            </View>
            <View class="relative w-full">
              <Input
                value={pathDraft()}
                placeholder="src/ or README.md"
                onChange={({ value }) => schedulePathFilter(value)}
                class="h-[30px] w-full rounded-[8px] bg-inset pl-7 pr-2.5 text-[12px] text-foreground placeholder:text-muted-foreground border border-border/55"
                style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
              />
              <View
                class="absolute left-2.5 top-0 bottom-0 justify-center"
                style={{ pointerEvents: "none" }}
              >
                <Icon name="file" size={12} tintColor={token("icon")} />
              </View>
            </View>
          </Popover>
        </If>

        {/* Clear filters */}
        <If when={hasClearableFilter(filter())}>
          <BaseButton
            testID="git-clear-filters"
            onPress={() => {
              searchDraft.set("");
              lastExternalSearch = "";
              pathDraft.set("");
              fromDraft.set("");
              toDraft.set("");
              activeDatePreset.set(null);
              updateGitPane(props.workspaceKey(), {
                graphFilter: { ...EMPTY_GRAPH_FILTER },
              });
            }}
            class={`h-[28px] px-2.5 rounded-full flex-row items-center gap-1 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
            style={{ boxShadow: glassShadow() }}
          >
            <Icon name="close" size={11} tintColor={token("icon-active")} />
            <Text class={`${TYPE.caption} text-foreground font-medium`}>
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
              <Spinner size={16} tintColor={token("icon")} />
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
                  <Text class={`${TYPE.caption} text-foreground`}>{tr(props.host, "git-retry-page")}</Text>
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
                          style={{ fontFamily: unifiedMonoFontStack(), fontVariant: ["tabular-nums"] }}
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
                      style={{ fontFamily: unifiedMonoFontStack(), fontVariant: ["tabular-nums"] }}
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
