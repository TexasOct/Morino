import { Button, Card, Icon, Spinner, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { batch, List, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { tr } from "../state/i18n";
import { updateGitPane } from "../state/store";
import type { GitSnapshotDto, TopologyNodeDto } from "../state/types";
import { BranchChip, GitIconButton, StatusChip } from "../shared/GitPills";
import { ResizeDivider } from "../shared/ResizeDivider";
import { branchLaneToken, colorToken, GIT_DIM } from "../shared/tokens";
import { TopologyMapCanvas } from "./TopologyMapCanvas";

export interface TopologyViewProps {
  host: HostContext;
  workspaceKey: () => string | null;
  snapshot: () => GitSnapshotDto;
  wide: () => boolean;
  onReload: () => void;
  onLoadMoreTimeline: (branch: string) => void;
}

function statusBadge(
  host: HostContext,
  status: string,
): { label: string; tone: "accent" | "success" | "warning" | "muted" } {
  switch (status) {
    case "baselineHead":
      return { label: tr(host, "git-topology-baseline-head"), tone: "accent" };
    case "baseline":
      return { label: tr(host, "git-topology-baseline"), tone: "accent" };
    case "merged":
      return { label: tr(host, "git-topology-merged"), tone: "success" };
    case "diverged":
      return { label: tr(host, "git-topology-diverged"), tone: "warning" };
    case "equal":
      return { label: tr(host, "git-topology-equal"), tone: "success" };
    case "unrelated":
      return { label: tr(host, "git-topology-unrelated"), tone: "muted" };
    default:
      return { label: tr(host, "git-topology-active"), tone: "accent" };
  }
}

function DivergenceMeter(props: { ahead: number; behind: number }) {
  const total = () => Math.max(1, props.ahead + props.behind);
  const aheadPct = () => `${Math.round((props.ahead / total()) * 100)}%`;
  const behindPct = () => `${Math.round((props.behind / total()) * 100)}%`;
  return (
    <View class="h-[4px] flex-row rounded-full overflow-hidden bg-inset w-full">
      <If when={props.ahead > 0}>
        <View class="h-full bg-git-added" style={{ width: aheadPct() as `${number}%` }} />
      </If>
      <If when={props.behind > 0}>
        <View class="h-full bg-git-modified" style={{ width: behindPct() as `${number}%` }} />
      </If>
    </View>
  );
}

export function TopologyView(props: TopologyViewProps) {
  const measuredW = signal(1000);
  const measuredH = signal(600);
  const dragRailRatio = signal<number | null>(null);

  const topo = () => props.snapshot().topology;
  const nodes = () => topo().nodes;
  const pane = () => props.snapshot().pane;
  const selectedRef = () =>
    pane().topologyBranch ?? topo().baseline ?? nodes()[0]?.branch.reference ?? null;
  const selectedNode = (): TopologyNodeDto | null => {
    const ref = selectedRef();
    if (!ref) return null;
    return nodes().find((n) => n.branch.reference === ref) ?? nodes()[0] ?? null;
  };
  const selectBranch = (ref: string) => {
    updateGitPane(props.workspaceKey(), { topologyBranch: ref });
  };

  const ratio = () => dragRailRatio() ?? pane().topologyRailRatio;
  const railHeight = () => {
    const total = measuredH();
    const min = 140;
    const max = Math.max(min, total - 180);
    const activeRatio = ratio();
    if (activeRatio !== null && activeRatio !== undefined) {
      return Math.max(min, Math.min(max, total * activeRatio));
    }
    const contentH = 44 + Math.max(1, nodes().length) * GIT_DIM.topologyMapRowHeight + 12;
    const defaultWideH = Math.min(total * 0.38, Math.max(152, contentH));
    return Math.max(min, Math.min(max, defaultWideH));
  };
  const railWidth = () =>
    Math.max(180, Math.min(measuredW() - 280, measuredW() * (ratio() ?? 0.42)));

  const filterLogByBranch = (reference: string) => {
    updateGitPane(props.workspaceKey(), {
      view: "graph",
      graphFilter: {
        ...pane().graphFilter,
        branch: reference,
        tag: null,
      },
    });
  };

  return (
    <View
      testID="git-topology-view"
      onLayout={(e) => {
        const nextW = Math.round(e.bounds.size.width);
        if (nextW > 0 && Math.abs(nextW - measuredW()) > 1) measuredW.set(nextW);
        const nextH = Math.round(e.bounds.size.height);
        if (nextH > 0 && Math.abs(nextH - measuredH()) > 1) measuredH.set(nextH);
      }}
      class="flex-1 flex-col min-w-0 min-h-0 bg-pane"
    >
      <If
        when={topo().available && nodes().length > 0}
        else={
          <View class="flex-1 items-center justify-center p-8 gap-2">
            <If
              when={props.snapshot().loading}
              else={
                <Text class={`${TYPE.secondary} text-muted-foreground`}>
                  {topo().error ?? tr(props.host, "git-topology-empty")}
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
        <If
          when={props.wide()}
          else={
            /* Non-wide: left ancestry branch rail + right detail */
            <View class="flex-1 flex-row min-w-0 min-h-0">
              <View
                testID="git-topology-rail"
                class="flex-col min-h-0 flex-none border-r border-border/45"
                style={{ width: railWidth() }}
              >
                <View
                  testID="git-topology-rail-heading"
                  class="h-[44px] flex-none flex-row items-center justify-between gap-2 px-3 border-b border-border/45"
                >
                  <View class="flex-row items-center gap-1.5 min-w-0">
                    <Text class={`${TYPE.secondary} font-semibold text-foreground`}>
                      {tr(props.host, "git-topology-title")}
                    </Text>
                    <View class="h-[18px] px-1.5 rounded-full bg-inset items-center justify-center flex-none">
                      <Text
                        class={`${TYPE.caption} text-muted-foreground`}
                        style={{ fontVariant: ["tabular-nums"] }}
                      >
                        {String(nodes().length)}
                      </Text>
                    </View>
                  </View>
                  <GitIconButton
                    icon="refresh-cw"
                    label={tr(props.host, "git-refresh")}
                    spinning={props.snapshot().loading}
                    onPress={props.onReload}
                  />
                </View>
                <If when={topo().limited}>
                  <View class="px-3 py-1.5 bg-status-warning/12 border-b border-border/40">
                    <Text class={`${TYPE.caption} text-muted-foreground`}>
                      {tr(props.host, "git-topology-limited")}
                    </Text>
                  </View>
                </If>
                <Scroll
                  testID="git-topology-branches"
                  class="flex-1 min-w-0 min-h-0"
                  scrollbar={false}
                  contentClass="p-2 gap-1.5"
                >
                  <Each of={nodes()} key={(n) => n.branch.reference}>
                    {(node) => {
                      const active = () => selectedRef() === node().branch.reference;
                      const badge = () => statusBadge(props.host, node().status);
                      const indentPx = () =>
                        Math.min(GIT_DIM.topologyMaxDepth, node().depth) *
                        GIT_DIM.topologyIndent;
                      return (
                        <View class="flex-row min-w-0" style={{ paddingLeft: indentPx() }}>
                          <BaseButton
                            selected={active()}
                            onPress={() => selectBranch(node().branch.reference)}
                            class="flex-1 flex-col gap-1.5 p-2.5 rounded-[10px] border text-left bg-inset/50 border-border/35 transition-colors duration-100 ease-out hover:bg-foreground/5 selected:bg-selected-row selected:border-border/70"
                          >
                            <View class="flex-row items-center justify-between gap-2 min-w-0">
                              <View class="flex-row items-center gap-1.5 min-w-0 flex-1">
                                <View
                                  class="w-[7px] h-[7px] rounded-full flex-none"
                                  style={{
                                    backgroundColor: colorToken(
                                      branchLaneToken(node().branch.reference),
                                    ),
                                  }}
                                />
                                <Text
                                  class={`flex-1 min-w-0 truncate ${TYPE.secondary} font-semibold text-foreground`}
                                  style={{ numberOfLines: 1 }}
                                >
                                  {node().branch.name}
                                </Text>
                              </View>
                              <StatusChip label={badge().label} tone={badge().tone} />
                            </View>
                            <If when={(node().ahead ?? 0) > 0 || (node().behind ?? 0) > 0}>
                              <DivergenceMeter
                                ahead={node().ahead ?? 0}
                                behind={node().behind ?? 0}
                              />
                              <Text
                                class={`${TYPE.caption} text-muted-foreground`}
                                style={{ fontVariant: ["tabular-nums"] }}
                              >
                                {`↑${node().ahead ?? 0} ↓${node().behind ?? 0}`}
                              </Text>
                            </If>
                            <Text
                              class={`${TYPE.caption} text-muted-foreground truncate`}
                              style={{ fontFamily: "monospace", numberOfLines: 1 }}
                            >
                              {node().tip.shortOid}
                            </Text>
                          </BaseButton>
                        </View>
                      );
                    }}
                  </Each>
                </Scroll>
              </View>

              <ResizeDivider
                axis="x"
                label={tr(props.host, "workspace-resize-pane")}
                value={railWidth}
                min={() => 180}
                max={() => Math.max(180, measuredW() - 280)}
                onChange={(next) =>
                  dragRailRatio.set(next / Math.max(1, measuredW()))
                }
                onCommit={(next) =>
                  batch(() => {
                    updateGitPane(props.workspaceKey(), {
                      topologyRailRatio: next / Math.max(1, measuredW()),
                    });
                    dragRailRatio.set(null);
                  })
                }
                onReset={() =>
                  batch(() => {
                    dragRailRatio.set(null);
                    updateGitPane(props.workspaceKey(), { topologyRailRatio: null });
                  })
                }
              />

              {/* Right detail */}
              <Scroll
                testID="git-topology-detail-scroll"
                class="flex-1 min-w-0 min-h-0"
                scrollbar={false}
                contentClass="p-4 gap-3"
              >
                <If when={Boolean(selectedNode())}>
                  <View class="flex-row items-center justify-between gap-2">
                    <BranchChip
                      label={selectedNode()!.branch.name}
                      fullRef={selectedNode()!.branch.reference}
                    />
                    <View class="flex-row items-center gap-1">
                      <GitIconButton
                        icon="copy"
                        label={tr(props.host, "git-copy-branch")}
                        onPress={() =>
                          props.host.daemon.copyText(selectedNode()!.branch.name)
                        }
                      />
                      <Button
                        variant="secondary"
                        size="sm"
                        onPress={() =>
                          filterLogByBranch(selectedNode()!.branch.reference)
                        }
                      >
                        <Text class={`${TYPE.caption} text-foreground`}>
                          {tr(props.host, "git-topology-filter")}
                        </Text>
                      </Button>
                    </View>
                  </View>

                  <If when={Boolean(selectedNode()!.base)}>
                    <Card surface="inset" class="p-3 gap-2">
                      <Text class={`${TYPE.caption} font-semibold text-muted-foreground`}>
                        {tr(props.host, "git-topology-merge-base")}
                      </Text>
                      <Text class={`${TYPE.secondary} text-foreground`}>
                        {`${selectedNode()!.base!.shortOid} · ${selectedNode()!.base!.subject}`}
                      </Text>
                      <DivergenceMeter
                        ahead={selectedNode()!.ahead ?? 0}
                        behind={selectedNode()!.behind ?? 0}
                      />
                      <If when={Boolean(selectedNode()!.compareTarget)}>
                        <Button
                          variant="ghost"
                          size="sm"
                          onPress={() => {
                            const cmp = selectedNode()!.compareTarget;
                            if (cmp) {
                              updateGitPane(props.workspaceKey(), {
                                view: "graph",
                                selected: cmp,
                                clearStaleHistoryForSelected: true,
                              });
                            }
                          }}
                        >
                          <Text class={`${TYPE.caption} text-primary`}>
                            {tr(props.host, "git-topology-compare")}
                          </Text>
                        </Button>
                      </If>
                    </Card>
                  </If>

                  <If when={selectedNode()!.worktrees.length > 0}>
                    <Card surface="inset" class="p-3 gap-2">
                      <Text class={`${TYPE.caption} font-semibold text-muted-foreground`}>
                        {tr(props.host, "git-linked-worktrees")}
                      </Text>
                      <Each of={selectedNode()!.worktrees} key={(w) => w.path}>
                        {(wt) => (
                          <View class="flex-row items-center justify-between gap-2">
                            <Text class={`${TYPE.caption} text-foreground truncate flex-1`}>
                              {wt().path}
                            </Text>
                            <Button
                              variant="secondary"
                              size="sm"
                              onPress={() => void props.host.workspace.select(wt().path)}
                            >
                              <Text class={`${TYPE.caption} text-foreground`}>
                                {tr(props.host, "git-setup-open")}
                              </Text>
                            </Button>
                          </View>
                        )}
                      </Each>
                    </Card>
                  </If>
                </If>
              </Scroll>
            </View>
          }
        >
          {/* Wide mode: top canvas branch map + bottom first-parent timeline */}
          <View class="flex-1 flex-col min-w-0 min-h-0">
            <View
              testID="git-topology-rail"
              class="flex-col min-w-0 flex-none border-b border-border/45"
              style={{ height: railHeight() }}
            >
              <View class="h-[44px] flex-none flex-row items-center justify-between px-3 border-b border-border/45">
                <View class="flex-row items-center gap-1.5 min-w-0">
                  <Text class={`${TYPE.secondary} font-semibold text-foreground`}>
                    {tr(props.host, "git-topology-title")}
                  </Text>
                  <View class="h-[18px] px-1.5 rounded-full bg-inset items-center justify-center flex-none">
                    <Text
                      class={`${TYPE.caption} text-muted-foreground`}
                      style={{ fontVariant: ["tabular-nums"] }}
                    >
                      {String(nodes().length)}
                    </Text>
                  </View>
                </View>
                <GitIconButton
                  icon="refresh-cw"
                  label={tr(props.host, "git-refresh")}
                  spinning={props.snapshot().loading}
                  onPress={props.onReload}
                />
              </View>
              <If when={topo().limited}>
                <View class="px-3 py-1.5 bg-status-warning/12 border-b border-border/40">
                  <Text class={`${TYPE.caption} text-muted-foreground`}>
                    {tr(props.host, "git-topology-limited")}
                  </Text>
                </View>
              </If>
              <TopologyMapCanvas
                host={props.host}
                nodes={nodes}
                selectedBranch={selectedRef}
                onSelectBranch={selectBranch}
              />
            </View>

            <ResizeDivider
              axis="y"
              label={tr(props.host, "workspace-resize-pane")}
              value={railHeight}
              min={() => 140}
              max={() => Math.max(140, measuredH() - 180)}
              onChange={(next) =>
                dragRailRatio.set(next / Math.max(1, measuredH()))
              }
              onCommit={(next) =>
                batch(() => {
                  updateGitPane(props.workspaceKey(), {
                    topologyRailRatio: next / Math.max(1, measuredH()),
                  });
                  dragRailRatio.set(null);
                })
              }
              onReset={() =>
                batch(() => {
                  dragRailRatio.set(null);
                  updateGitPane(props.workspaceKey(), { topologyRailRatio: null });
                })
              }
            />

            {/* Bottom selected branch first-parent timeline */}
            <View
              testID="git-topology-detail-scroll"
              class="flex-1 flex-col min-w-0 min-h-0"
            >
              <If when={Boolean(selectedNode())}>
                <View class="h-[42px] flex-none flex-row items-center justify-between gap-2 px-3 border-b border-border/45">
                  <View class="flex-row items-center gap-2 min-w-0 flex-1">
                    <BranchChip
                      label={selectedNode()!.branch.name}
                      fullRef={selectedNode()!.branch.reference}
                    />
                    <StatusChip
                      label={statusBadge(props.host, selectedNode()!.status).label}
                      tone={statusBadge(props.host, selectedNode()!.status).tone}
                    />
                    <If when={(selectedNode()!.ahead ?? 0) > 0 || (selectedNode()!.behind ?? 0) > 0}>
                      <Text
                        class={`${TYPE.caption} text-muted-foreground flex-none`}
                        style={{ fontVariant: ["tabular-nums"] }}
                      >
                        {`↑${selectedNode()!.ahead ?? 0} ↓${selectedNode()!.behind ?? 0}`}
                      </Text>
                    </If>
                    <Text class={`${TYPE.caption} text-muted-foreground truncate`}>
                      {tr(props.host, "git-linear-history")}
                    </Text>
                  </View>
                  <View class="flex-row items-center gap-1 flex-none">
                    <If when={Boolean(selectedNode()!.compareTarget)}>
                      <Button
                        variant="ghost"
                        size="sm"
                        onPress={() => {
                          const cmp = selectedNode()!.compareTarget;
                          if (cmp) {
                            updateGitPane(props.workspaceKey(), {
                              view: "graph",
                              selected: cmp,
                              clearStaleHistoryForSelected: true,
                            });
                          }
                        }}
                      >
                        <Text class={`${TYPE.caption} text-muted-foreground`}>
                          {tr(props.host, "git-topology-compare")}
                        </Text>
                      </Button>
                    </If>
                    <Button
                      variant="ghost"
                      size="sm"
                      onPress={() =>
                        filterLogByBranch(selectedNode()!.branch.reference)
                      }
                    >
                      <Text class={`${TYPE.caption} text-primary`}>
                        {tr(props.host, "git-view-log")}
                      </Text>
                    </Button>
                  </View>
                </View>

                <List
                  each={topo().timeline.commits}
                  keyExtractor={(c) => c.oid}
                  estimatedItemSize={GIT_DIM.timelineRowHeight}
                  onLoadMore={() => {
                    const ref = selectedRef();
                    if (ref && topo().timeline.hasNext) props.onLoadMoreTimeline(ref);
                  }}
                  class="flex-1 min-w-0 min-h-0"
                >
                  {(commit, idx) => {
                    const branchInk = () =>
                      colorToken(
                        selectedNode()
                          ? branchLaneToken(selectedNode()!.branch.reference)
                          : "muted-foreground",
                      );
                    const isFirst = () => idx() === 0;
                    const isLast = () => idx() + 1 >= topo().timeline.commits.length;
                    const isTip = () =>
                      commit().oid === selectedNode()?.tip.oid || commit().isHead;
                    const isFork = () =>
                      Boolean(selectedNode()?.base && commit().oid === selectedNode()!.base!.oid);
                    return (
                      <BaseButton
                        onPress={() => {
                          const target = topo().timeline.targets[idx()];
                          if (target) {
                            updateGitPane(props.workspaceKey(), {
                              view: "graph",
                              selected: target,
                              clearStaleHistoryForSelected: true,
                            });
                          }
                        }}
                        class="flex-row items-stretch gap-2.5 px-3 border-b border-border/30 transition-colors duration-100 ease-out hover:bg-foreground/5"
                        style={{ height: GIT_DIM.timelineRowHeight }}
                      >
                        <View class="relative w-[18px] flex-none items-center justify-center">
                          <If when={!isFirst()}>
                            <View
                              class="absolute top-0 w-[1.5px]"
                              style={{
                                bottom: "50%",
                                backgroundColor: branchInk(),
                                opacity: 0.45,
                              }}
                            />
                          </If>
                          <If when={!isLast()}>
                            <View
                              class="absolute bottom-0 w-[1.5px]"
                              style={{
                                top: "50%",
                                backgroundColor: branchInk(),
                                opacity: 0.45,
                              }}
                            />
                          </If>
                          <View
                            class="rounded-full"
                            style={{
                              width: isTip() || isFork() ? 10 : 7,
                              height: isTip() || isFork() ? 10 : 7,
                              backgroundColor: isTip()
                                ? branchInk()
                                : colorToken("pane"),
                              borderWidth: 2,
                              borderColor: branchInk(),
                            }}
                          />
                        </View>
                        <View class="flex-1 flex-col justify-center min-w-0 gap-0.5">
                          <View class="flex-row items-center gap-1.5 min-w-0">
                            <If when={isTip()}>
                              <StatusChip label={tr(props.host, "git-topology-tip")} tone="accent" />
                            </If>
                            <If when={isFork() && !isTip()}>
                              <StatusChip label={tr(props.host, "git-topology-fork")} tone="muted" />
                            </If>
                            <Text
                              class={`flex-1 min-w-0 ${TYPE.secondary} text-foreground truncate ${
                                isTip() ? "font-semibold" : ""
                              }`}
                              style={{ numberOfLines: 1 }}
                            >
                              {commit().subject}
                            </Text>
                          </View>
                          <Text class={`${TYPE.caption} text-muted-foreground truncate`}>
                            {`${commit().author} · ${commit().relativeTime}`}
                          </Text>
                        </View>
                        <View class="items-center justify-center flex-none">
                          <Text
                            class={`${TYPE.caption} text-muted-foreground flex-none`}
                            style={{ fontFamily: "monospace", fontVariant: ["tabular-nums"] }}
                          >
                            {commit().shortOid}
                          </Text>
                        </View>
                      </BaseButton>
                    );
                  }}
                </List>
              </If>
            </View>
          </View>
        </If>
      </If>
    </View>
  );
}
