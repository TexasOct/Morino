import { Icon, TYPE } from "@morino/kit";
import type { PanelRenderContext } from "@morino/sdk";
import { batch, cleanup, computed, effect, signal, Text, token, View } from "nsh";
import { headTitle, tr, trCount } from "../state/i18n";
import {
  getPaneWidthSignal,
  submitGitAction,
  updateGitPane,
  useGitDemand,
  useGitErrorObserver,
  useGitSnapshot,
} from "../state/store";
import {
  EMPTY_GRAPH_FILTER,
  type GitPaneView,
  type GraphFilterDto,
} from "../state/types";
import { GitIconButton, LineStats } from "../shared/GitPills";
import { ResizeDivider } from "../shared/ResizeDivider";
import { GIT_BREAKPOINTS, GIT_DIM } from "../shared/tokens";
import { BranchRail } from "./BranchRail";
import { CommitInspector } from "./CommitInspector";
import { DiffPreview } from "./DiffPreview";
import { LogView } from "./LogView";
import { TopologyView } from "./TopologyView";
import { WorktreeFilesRail, WorktreeContent } from "./WorktreeView";

function resolveWorkspaceKey(ctx: PanelRenderContext): string | null {
  const rk = ctx.instance().resourceKey;
  if (rk.startsWith("git:")) {
    const inner = rk.slice("git:".length);
    if (inner) return inner;
  }
  return ctx.workspace()?.key ?? null;
}

/**
 * Full workspace-scoped tiled Git pane coordinating all three views
 * (`Graph`, `Worktree`, `Topology`), resizable splitters, single-flight read
 * coordination, and the persistent footer bar.
 */
export function GitTiledPane(props: { ctx: PanelRenderContext }) {
  useGitDemand(`tile:${props.ctx.instance().id}`);
  const wsKey = () => resolveWorkspaceKey(props.ctx);

  const inspectorFlat = signal(false);
  const worktreeFlat = signal(false);
  const inspectorQuery = signal("");
  const expandCommitPatch = signal(false);
  const expandWorktreePatch = signal(false);
  const reload = signal(0);
  const measuredW = signal(0);
  const measuredH = signal(0);
  const dragBranchRailW = signal<number | null>(null);
  const dragInspectorW = signal<number | null>(null);
  const dragWorktreeRailW = signal<number | null>(null);
  const dragDiffH = signal<number | null>(null);

  const snapshot = useGitSnapshot(wsKey, () => ({
    locale: props.ctx.host.i18n.locale(),
    inspectorFlat: inspectorFlat(),
    worktreeFlat: worktreeFlat(),
    inspectorQuery: inspectorQuery(),
    expandCommitPatch: expandCommitPatch(),
    expandWorktreePatch: expandWorktreePatch(),
  }));

  useGitErrorObserver(props.ctx.host, () => snapshot().error);
  useGitErrorObserver(props.ctx.host, () => snapshot().graph.error);
  useGitErrorObserver(props.ctx.host, () => snapshot().topology.error);
  useGitErrorObserver(props.ctx.host, () => snapshot().topology.timeline.error);

  const pane = () => snapshot().pane;
  const view = (): GitPaneView => pane().view;
  const narrow = computed(() => measuredW() > 0 && measuredW() < GIT_BREAKPOINTS.narrow);
  const wide = computed(() => measuredW() === 0 || measuredW() >= GIT_BREAKPOINTS.wide);

  // Debounced search text (175ms) matching Rust `tiled.rs`.
  const settledSearch = signal(pane().graphFilter.search ?? "");
  let searchTimer: ReturnType<typeof setTimeout> | null = null;
  cleanup(() => {
    if (searchTimer) clearTimeout(searchTimer);
  });
  effect(() => {
    const raw = pane().graphFilter.search ?? "";
    if (raw === settledSearch()) return;
    if (searchTimer) clearTimeout(searchTimer);
    searchTimer = setTimeout(() => {
      settledSearch.set(raw);
    }, 175);
  });

  const desiredFilter = (): GraphFilterDto => ({
    ...pane().graphFilter,
    search: settledSearch().trim() || null,
  });

  // Single read-coordination effect preventing failed-request loops.
  let lastView: GitPaneView | null = null;
  let lastGraphKey = "";
  let lastTopologyKey = "";
  let lastTimelineKey = "";
  let lastChangesKey = "";
  let lastDiffKey = "";
  let lastWorktreeKey = "";
  let pendingAutoSelectKey = "";

  const scheduleAutoSelect = (key: string, fn: () => void) => {
    if (pendingAutoSelectKey === key) return;
    pendingAutoSelectKey = key;
    queueMicrotask(() => {
      if (pendingAutoSelectKey === key) {
        pendingAutoSelectKey = "";
      }
      fn();
    });
  };

  effect(() => {
    if (!props.ctx.host.daemon.connected()) {
      pendingAutoSelectKey = "";
      return;
    }
    const snap = snapshot();
    const scope = snap.scope;
    const repo = snap.repository;
    const currentView = snap.pane.view;
    const r = reload();

    if (!scope || !repo || !snap.displayedRepository) {
      pendingAutoSelectKey = "";
      return;
    }

    if (lastView !== currentView) {
      lastView = currentView;
      lastGraphKey = "";
      lastTopologyKey = "";
      lastTimelineKey = "";
      lastChangesKey = "";
      lastDiffKey = "";
      lastWorktreeKey = "";
      pendingAutoSelectKey = "";
    }

    const scopeId = `${scope.workspaceKey}:${scope.request}:${scope.incarnation}`;
    if (currentView === "graph") {
      const f = desiredFilter();
      const graphKey = `${scopeId}:${repo.gitDirectory}:${JSON.stringify(f)}:${r}`;
      if (graphKey !== lastGraphKey && !snap.loading) {
        lastGraphKey = graphKey;
        submitGitAction(
          wsKey(),
          { type: "graph", filter: f, topology: false, limit: 100 },
          props.ctx.host,
        );
      }

      // Auto-select first commit when none selected (deferred out of effect).
      if (!snap.pane.selected && snap.graph.rows.length > 0) {
        const target = snap.graph.rows[0]!.target;
        const key = wsKey();
        scheduleAutoSelect(`graph:${scopeId}:${target.commit.oid}`, () => {
          updateGitPane(key, { selected: target });
        });
        return;
      }

      const selTarget = snap.pane.selected;
      if (selTarget && snap.selectedCommit.validAuthority) {
        const changesKey = `${scopeId}:${selTarget.commit.oid}:${selTarget.rangeBase ?? ""}:${r}`;
        if (changesKey !== lastChangesKey && !snap.selectedCommit.changes && !snap.loading) {
          lastChangesKey = changesKey;
          submitGitAction(wsKey(), { type: "changes", target: selTarget }, props.ctx.host);
          return;
        }
      }

      if (snap.pane.previewOpen && snap.pane.historyFile) {
        const hf = snap.pane.historyFile;
        const diffKey = `${scopeId}:${hf.target.commit.oid}:${hf.file.path}:${snap.pane.ignoreWhitespace}:${r}`;
        if (diffKey !== lastDiffKey && !snap.commitDiff.matchesSelection && !snap.loading) {
          lastDiffKey = diffKey;
          submitGitAction(
            wsKey(),
            {
              type: "diff",
              target: hf.target,
              file: hf.file,
              ignoreWhitespace: snap.pane.ignoreWhitespace,
            },
            props.ctx.host,
          );
        }
      }
    } else if (currentView === "worktree") {
      const files = snap.worktreeDiff.orderedFiles;
      if (!snap.pane.worktreeFile && files.length > 0) {
        const first = files[0]!;
        const key = wsKey();
        scheduleAutoSelect(`wt-first:${scopeId}:${first.path}:${first.side}`, () => {
          updateGitPane(key, { worktreeFile: first, worktreeClosed: false });
        });
        return;
      }
      const wf = snap.pane.worktreeFile;
      if (wf && !snap.pane.worktreeClosed) {
        const live = files.find((f) => f.path === wf.path && f.side === wf.side);
        if (live && live.statusVersion !== wf.statusVersion) {
          const key = wsKey();
          scheduleAutoSelect(`wt-ver:${scopeId}:${live.path}:${live.side}:${live.statusVersion}`, () => {
            updateGitPane(key, { worktreeFile: live });
          });
          return;
        }
        const wtKey = `${scopeId}:${wf.path}:${wf.side}:${wf.statusVersion}:${snap.pane.ignoreWhitespace}:${r}`;
        if (wtKey !== lastWorktreeKey && !snap.worktreeDiff.matchesSelection && !snap.loading) {
          lastWorktreeKey = wtKey;
          const res = submitGitAction(
            wsKey(),
            {
              type: "worktreeDiff",
              pathBytes: wf.pathBytes,
              side: wf.side,
              statusVersion: wf.statusVersion,
              ignoreWhitespace: snap.pane.ignoreWhitespace,
            },
            props.ctx.host,
          );
          if (!res.ok) {
            lastWorktreeKey = "";
          }
        }
      }
    } else if (currentView === "topology") {
      const topoKey = `${scopeId}:${repo.gitDirectory}:${r}`;
      if (topoKey !== lastTopologyKey && !snap.loading) {
        lastTopologyKey = topoKey;
        submitGitAction(
          wsKey(),
          { type: "graph", filter: { ...EMPTY_GRAPH_FILTER }, topology: true, limit: 100 },
          props.ctx.host,
        );
        return;
      }
      const branch =
        snap.pane.topologyBranch ??
        snap.topology.baseline ??
        snap.topology.nodes[0]?.branch.reference ??
        null;
      if (branch && snap.topology.available) {
        const tlKey = `${scopeId}:${branch}:${r}`;
        if (tlKey !== lastTimelineKey && snap.topology.timeline.branch !== branch && !snap.loading) {
          lastTimelineKey = tlKey;
          submitGitAction(
            wsKey(),
            {
              type: "timeline",
              filter: { ...EMPTY_GRAPH_FILTER, branch, firstParent: true },
              limit: 50,
            },
            props.ctx.host,
          );
        }
      }
    }
  });

  const triggerReload = () => {
    lastGraphKey = "";
    lastTopologyKey = "";
    lastTimelineKey = "";
    lastChangesKey = "";
    lastDiffKey = "";
    lastWorktreeKey = "";
    reload.update((n) => n + 1);
  };

  const loadMoreGraph = () => {
    const cursor = snapshot().graph.nextCursor;
    if (!cursor || snapshot().loading) return;
    submitGitAction(
      wsKey(),
      { type: "graph", filter: desiredFilter(), cursor, topology: false, limit: 100 },
      props.ctx.host,
    );
  };

  const loadMoreTimeline = (branch: string) => {
    const cursor = snapshot().topology.timeline.nextCursor;
    if (!cursor || snapshot().loading) return;
    submitGitAction(
      wsKey(),
      {
        type: "timeline",
        filter: { ...EMPTY_GRAPH_FILTER, branch, firstParent: true },
        cursor,
        limit: 50,
      },
      props.ctx.host,
    );
  };

  // Resizable extents
  const inspectorWidth = () => {
    const total = measuredW() || 1100;
    const pref = dragInspectorW() ?? pane().inspectorWidth;
    const def = Math.max(310, total * 0.245);
    const max = Math.min(GIT_DIM.inspectorMax, total * 0.4);
    return Math.max(GIT_DIM.inspectorMin, Math.min(Math.max(GIT_DIM.inspectorMin, max), pref ?? def));
  };
  const branchRailWidth = () => {
    const total = measuredW() || 1100;
    const pref = dragBranchRailW() ?? pane().branchRailWidth;
    const def = Math.max(208, total * 0.165);
    const filesW = pane().inspectorCollapsed ? 0 : inspectorWidth();
    const max = Math.min(GIT_DIM.branchRailMax, Math.max(GIT_DIM.branchRailMin, total - filesW - 478));
    return Math.max(GIT_DIM.branchRailMin, Math.min(max, pref ?? def));
  };
  const diffHeight = () => {
    const total = measuredH() || 600;
    const pref = dragDiffH() ?? pane().diffHeight;
    const def = total * GIT_DIM.diffPreviewDefaultRatio;
    return Math.max(GIT_DIM.diffPreviewMin, Math.min(Math.max(GIT_DIM.diffPreviewMin, total - 144), pref ?? def));
  };

  const worktreeRailWidth = () => {
    const total = measuredW() || 1100;
    const pref = dragWorktreeRailW() ?? pane().inspectorWidth;
    const def = Math.max(268, Math.min(340, total * 0.26));
    const max = Math.min(440, Math.max(236, total * 0.42));
    return Math.max(236, Math.min(max, pref ?? def));
  };
  const showBranchRail = () => !pane().branchRailCollapsed && view() === "graph";
  const showWorktreeRail = () => !narrow() && !pane().inspectorCollapsed && view() === "worktree";
  const showInspector = () => !narrow() && !pane().inspectorCollapsed && view() === "graph";
  const footerCountLabel = () =>
    view() === "worktree"
      ? trCount(props.ctx.host, "git-local-count", snapshot().statusCounts.total)
      : trCount(props.ctx.host, "git-history-count", snapshot().graph.rows.length);

  return (
    <View
      testID="workspace-git-tile"
      onLayout={(e) => {
        const nextW = Math.round(e.bounds.size.width);
        if (nextW > 0 && Math.abs(nextW - measuredW()) > 1) {
          measuredW.set(nextW);
          const key = wsKey();
          if (key) getPaneWidthSignal(key).set(nextW);
        }
        const nextH = Math.round(e.bounds.size.height);
        if (nextH > 0 && Math.abs(nextH - measuredH()) > 1) {
          measuredH.set(nextH);
        }
      }}
      class="flex-1 flex-col min-w-0 min-h-0"
    >
      {/* Main body */}
      <View class="relative flex-1 flex-row min-w-0 min-h-0 overflow-hidden">
        {/* Left changed-files rail (worktree view) */}
        <If when={showWorktreeRail()}>
          <View class="h-full flex-none" style={{ width: worktreeRailWidth() }}>
            <WorktreeFilesRail
              host={props.ctx.host}
              workspaceKey={wsKey}
              snapshot={snapshot}
              narrow={narrow}
              worktreeFlat={worktreeFlat}
              expanded={expandWorktreePatch}
              onSetFlat={(f) => worktreeFlat.set(f)}
              onExpandPatch={() => expandWorktreePatch.set(true)}
              onReload={() => {
                submitGitAction(wsKey(), { type: "observe" }, props.ctx.host);
                triggerReload();
              }}
            />
          </View>
          <ResizeDivider
            axis="x"
            invert={false}
            label={tr(props.ctx.host, "workspace-resize-pane")}
            value={worktreeRailWidth}
            min={() => 236}
            max={() => Math.min(440, Math.max(236, (measuredW() || 1100) * 0.42))}
            onChange={(next) => dragWorktreeRailW.set(next)}
            onCommit={(next) =>
              batch(() => {
                updateGitPane(wsKey(), { inspectorWidth: next });
                dragWorktreeRailW.set(null);
              })
            }
            onReset={() =>
              batch(() => {
                dragWorktreeRailW.set(null);
                updateGitPane(wsKey(), { inspectorWidth: null });
              })
            }
          />
        </If>

        {/* Docked branch rail (wide) */}
        <If when={showBranchRail() && wide()}>
          <View class="h-full flex-none" style={{ width: branchRailWidth() }}>
            <BranchRail
              host={props.ctx.host}
              branches={() => snapshot().graph.branches}
              tags={() => snapshot().graph.tags}
              filter={() => pane().graphFilter}
              onSelectBranch={(ref) =>
                updateGitPane(wsKey(), {
                  graphFilter: { ...pane().graphFilter, branch: ref, tag: null },
                })
              }
              onSelectTag={(ref) =>
                updateGitPane(wsKey(), {
                  graphFilter: { ...pane().graphFilter, tag: ref, branch: null },
                })
              }
            />
          </View>
          <ResizeDivider
            axis="x"
            label={tr(props.ctx.host, "workspace-resize-pane")}
            value={branchRailWidth}
            min={() => GIT_DIM.branchRailMin}
            max={() =>
              Math.min(
                GIT_DIM.branchRailMax,
                Math.max(
                  GIT_DIM.branchRailMin,
                  (measuredW() || 1100) - (pane().inspectorCollapsed ? 0 : inspectorWidth()) - 478,
                ),
              )
            }
            onChange={(next) => dragBranchRailW.set(next)}
            onCommit={(next) =>
              batch(() => {
                updateGitPane(wsKey(), { branchRailWidth: next });
                dragBranchRailW.set(null);
              })
            }
            onReset={() =>
              batch(() => {
                dragBranchRailW.set(null);
                updateGitPane(wsKey(), { branchRailWidth: null });
              })
            }
          />
        </If>

        {/* Overlay branch rail (non-wide) */}
        <If when={showBranchRail() && !wide()}>
          <View
            class="absolute top-0 bottom-0 left-0 w-[220px] bg-popover shadow-md"
            style={{ zIndex: 8, backdropFilter: "blur(24px)" }}
          >
            <BranchRail
              host={props.ctx.host}
              branches={() => snapshot().graph.branches}
              tags={() => snapshot().graph.tags}
              filter={() => pane().graphFilter}
              onSelectBranch={(ref) =>
                updateGitPane(wsKey(), {
                  graphFilter: { ...pane().graphFilter, branch: ref, tag: null },
                  branchRailCollapsed: true,
                })
              }
              onSelectTag={(ref) =>
                updateGitPane(wsKey(), {
                  graphFilter: { ...pane().graphFilter, tag: ref, branch: null },
                  branchRailCollapsed: true,
                })
              }
            />
          </View>
        </If>

        {/* Center view */}
        <View class="flex-1 flex-col min-w-0 min-h-0">
          <If when={view() === "graph"}>
            <If
              when={narrow() && pane().previewOpen}
              else={
                <If
                  when={narrow() && pane().inspectorOpen}
                  else={
                    <View class="flex-1 flex-col min-w-0 min-h-0">
                      <If when={!pane().previewMaximized}>
                        <LogView
                          host={props.ctx.host}
                          workspaceKey={wsKey}
                          snapshot={snapshot}
                          width={measuredW}
                          narrow={narrow}
                          onReload={triggerReload}
                          onLoadMore={loadMoreGraph}
                        />
                      </If>
                      <If when={pane().previewOpen}>
                        <If when={!pane().previewMaximized}>
                          <ResizeDivider
                            axis="y"
                            invert={true}
                            label={tr(props.ctx.host, "workspace-resize-pane")}
                            value={diffHeight}
                            min={() => GIT_DIM.diffPreviewMin}
                            max={() => Math.max(GIT_DIM.diffPreviewMin, (measuredH() || 600) - 144)}
                            onChange={(next) => dragDiffH.set(next)}
                            onCommit={(next) =>
                              batch(() => {
                                updateGitPane(wsKey(), { diffHeight: next });
                                dragDiffH.set(null);
                              })
                            }
                            onReset={() =>
                              batch(() => {
                                dragDiffH.set(null);
                                updateGitPane(wsKey(), { diffHeight: null });
                              })
                            }
                          />
                        </If>
                        <View
                          class={pane().previewMaximized ? "flex-1 min-h-0" : "flex-none min-h-0"}
                          style={pane().previewMaximized ? undefined : { height: diffHeight() }}
                        >
                          <DiffPreview
                            host={props.ctx.host}
                            workspaceKey={wsKey}
                            snapshot={snapshot}
                            expanded={expandCommitPatch}
                            onExpandPatch={() => expandCommitPatch.set(true)}
                          />
                        </View>
                      </If>
                    </View>
                  }
                >
                  <CommitInspector
                    host={props.ctx.host}
                    workspaceKey={wsKey}
                    snapshot={snapshot}
                    narrow={narrow}
                    inspectorFlat={inspectorFlat}
                    inspectorQuery={inspectorQuery}
                    onSetFlat={(f) => inspectorFlat.set(f)}
                    onSetQuery={(q) => inspectorQuery.set(q)}
                    onReload={triggerReload}
                  />
                </If>
              }
            >
              <DiffPreview
                host={props.ctx.host}
                workspaceKey={wsKey}
                snapshot={snapshot}
                expanded={expandCommitPatch}
                onExpandPatch={() => expandCommitPatch.set(true)}
              />
            </If>
          </If>

          <If when={view() === "worktree"}>
            <If
              when={narrow() && pane().worktreeClosed}
              else={
                <WorktreeContent
                  host={props.ctx.host}
                  workspaceKey={wsKey}
                  snapshot={snapshot}
                  narrow={narrow}
                  worktreeFlat={worktreeFlat}
                  expanded={expandWorktreePatch}
                  onSetFlat={(f) => worktreeFlat.set(f)}
                  onExpandPatch={() => expandWorktreePatch.set(true)}
                  onReload={() => {
                    submitGitAction(wsKey(), { type: "observe" }, props.ctx.host);
                    triggerReload();
                  }}
                />
              }
            >
              <WorktreeFilesRail
                host={props.ctx.host}
                workspaceKey={wsKey}
                snapshot={snapshot}
                narrow={narrow}
                worktreeFlat={worktreeFlat}
                expanded={expandWorktreePatch}
                onSetFlat={(f) => worktreeFlat.set(f)}
                onExpandPatch={() => expandWorktreePatch.set(true)}
                onReload={() => {
                  submitGitAction(wsKey(), { type: "observe" }, props.ctx.host);
                  triggerReload();
                }}
              />
            </If>
          </If>

          <If when={view() === "topology"}>
            <TopologyView
              host={props.ctx.host}
              workspaceKey={wsKey}
              snapshot={snapshot}
              wide={wide}
              onReload={triggerReload}
              onLoadMoreTimeline={loadMoreTimeline}
            />
          </If>
        </View>

        {/* Right column: Inspector (Graph) */}
        <If when={showInspector()}>
          <ResizeDivider
            axis="x"
            invert={true}
            label={tr(props.ctx.host, "workspace-resize-pane")}
            value={inspectorWidth}
            min={() => GIT_DIM.inspectorMin}
            max={() => Math.min(GIT_DIM.inspectorMax, (measuredW() || 1100) * 0.4)}
            onChange={(next) => dragInspectorW.set(next)}
            onCommit={(next) =>
              batch(() => {
                updateGitPane(wsKey(), { inspectorWidth: next });
                dragInspectorW.set(null);
              })
            }
            onReset={() =>
              batch(() => {
                dragInspectorW.set(null);
                updateGitPane(wsKey(), { inspectorWidth: null });
              })
            }
          />
          <View class="h-full flex-none" style={{ width: inspectorWidth() }}>
            <CommitInspector
              host={props.ctx.host}
              workspaceKey={wsKey}
              snapshot={snapshot}
              narrow={narrow}
              inspectorFlat={inspectorFlat}
              inspectorQuery={inspectorQuery}
              onSetFlat={(f) => inspectorFlat.set(f)}
              onSetQuery={(q) => inspectorQuery.set(q)}
              onReload={triggerReload}
            />
          </View>
        </If>
      </View>

      {/* Bottom footer bar */}
      <View
        class="flex-none flex-row items-center justify-between gap-2 px-3 border-t border-border/45 bg-inset/40"
        style={{ height: GIT_DIM.footerHeight }}
      >
        <If
          when={view() === "worktree"}
          else={
            <View class="flex-row items-center gap-2 min-w-0">
              <Icon name="git-branch" size={12} tintColor={token("icon")} />
              <Text class={`${TYPE.caption} text-muted-foreground truncate`} style={{ numberOfLines: 1 }}>
                {headTitle(props.ctx.host, snapshot().head) || "Git"}
              </Text>
              <Text class={`${TYPE.caption} text-muted-foreground`}>
                {footerCountLabel()}
              </Text>
            </View>
          }
        >
          <View class="flex-row items-center gap-2 min-w-0">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {footerCountLabel()}
            </Text>
            <LineStats lines={snapshot().statusCounts.totalLines} compact={true} />
          </View>
        </If>
        <View class="flex-row items-center gap-2">
          <If when={!narrow() && view() === "graph"}>
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.ctx.host, "git-history-keys")}
            </Text>
          </If>
          <If when={!narrow() && view() === "worktree"}>
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.ctx.host, "git-worktree-keys")}
            </Text>
          </If>
          <If when={view() === "graph"}>
            <GitIconButton
              icon="panel-left"
              size={12}
              label={tr(props.ctx.host, "git-branches")}
              selected={!pane().branchRailCollapsed}
              onPress={() =>
                updateGitPane(wsKey(), {
                  branchRailCollapsed: !pane().branchRailCollapsed,
                })
              }
            />
          </If>
          <If when={!narrow() && view() === "worktree"}>
            <GitIconButton
              icon="panel-left"
              size={12}
              label={tr(props.ctx.host, "git-files")}
              selected={!pane().inspectorCollapsed}
              onPress={() =>
                updateGitPane(wsKey(), {
                  inspectorCollapsed: !pane().inspectorCollapsed,
                })
              }
            />
          </If>
          <If when={!narrow() && view() === "graph"}>
            <GitIconButton
              icon="panel-right"
              size={12}
              label={tr(props.ctx.host, "git-inspector")}
              selected={!pane().inspectorCollapsed}
              onPress={() =>
                updateGitPane(wsKey(), {
                  inspectorCollapsed: !pane().inspectorCollapsed,
                })
              }
            />
          </If>
        </View>
      </View>
    </View>
  );
}
