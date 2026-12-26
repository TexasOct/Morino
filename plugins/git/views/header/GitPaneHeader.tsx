import { Icon, MOTION_CLASS, Select, TYPE } from "@morino/kit";
import type { PanelRenderContext } from "@morino/sdk";
import { Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { tr, trCount } from "../state/i18n";
import {
  getPaneWidthSignal,
  updateGitPane,
  useGitSnapshot,
} from "../state/store";
import type { GitPaneView } from "../state/types";
import { BranchChip } from "../shared/GitPills";
import { GIT_BREAKPOINTS } from "../shared/tokens";

const VIEWS: readonly GitPaneView[] = ["graph", "worktree", "topology"];

function viewLabelKey(view: GitPaneView, compact: boolean): string {
  if (compact) {
    if (view === "worktree") return "git-view-worktree-compact";
    if (view === "topology") return "git-view-topology-compact";
    return "git-view-log-compact";
  }
  if (view === "worktree") return "git-view-worktree";
  if (view === "topology") return "git-view-topology";
  return "git-view-log";
}

function resolveWorkspaceKey(ctx: PanelRenderContext): string | null {
  const rk = ctx.instance().resourceKey;
  if (rk.startsWith("git:")) {
    const inner = rk.slice("git:".length);
    if (inner) return inner;
  }
  return ctx.workspace()?.key ?? null;
}

/**
 * Leading pane header switcher: Graph / Worktree / Topology with animated
 * bottom indicator, keyboard arrows, and responsive width breakpoints.
 */
export function GitHeaderLeading(props: { ctx: PanelRenderContext }) {
  const wsKey = () => resolveWorkspaceKey(props.ctx);
  const snapshot = useGitSnapshot(wsKey);
  const paneWidth = () => {
    const key = wsKey();
    return key ? getPaneWidthSignal(key)() : 0;
  };
  const currentView = (): GitPaneView => snapshot().pane.view;
  const compact = () => {
    const w = paneWidth();
    return w > 0 && w < GIT_BREAKPOINTS.headerLabel;
  };
  const tight = () => {
    const w = paneWidth();
    return w > 0 && w < GIT_BREAKPOINTS.headerTight;
  };
  const tiny = () => {
    const w = paneWidth();
    return w > 0 && w < GIT_BREAKPOINTS.headerSelect;
  };
  const changedCount = () => snapshot().statusCounts.total;

  const switchView = (next: GitPaneView) => {
    if (currentView() === next) return;
    updateGitPane(wsKey(), { view: next });
    void props.ctx.dispatch({
      type: "FocusPanel",
      resource: props.ctx.instance().id,
    });
  };

  const handleKeyDown = (e: { key: string }) => {
    const idx = VIEWS.indexOf(currentView());
    if (idx < 0) return;
    if (e.key === "ArrowLeft") {
      switchView(VIEWS[(idx - 1 + VIEWS.length) % VIEWS.length]!);
    } else if (e.key === "ArrowRight") {
      switchView(VIEWS[(idx + 1) % VIEWS.length]!);
    } else if (e.key === "Home") {
      switchView(VIEWS[0]!);
    } else if (e.key === "End") {
      switchView(VIEWS[VIEWS.length - 1]!);
    }
  };

  return (
    <If
      when={tiny()}
      else={
        <View
          testID="git-header-nav"
          focusable={true}
          onKeyDown={handleKeyDown}
          class={`flex-row items-center gap-0.5 ${tight() ? "pl-1" : "pl-2 border-l border-border/55"}`}
        >
          <Each of={VIEWS} key={(v) => v}>
            {(view) => {
              const active = () => currentView() === view();
              const label = () => tr(props.ctx.host, viewLabelKey(view(), compact()));
              const aria = () =>
                view() === "worktree" && changedCount() > 0
                  ? trCount(props.ctx.host, "git-workspace-count", changedCount())
                  : label();
              return (
                <BaseButton
                  testID={`git-view-${view()}`}
                  selected={active()}
                  accessibilityLabel={aria()}
                  accessibilityState={{ selected: active() }}
                  onPress={() => switchView(view())}
                  class={`relative h-[28px] flex-row items-center gap-1 rounded-[6px] ${
                    tight() ? "px-1.5" : compact() ? "px-2" : "px-2.5"
                  } ${MOTION_CLASS.button} ${
                    active() ? "" : "hover:bg-foreground/6"
                  }`}
                >
                  <Text
                    class={`${TYPE.tab} ${
                      active()
                        ? "font-semibold text-primary"
                        : "text-muted-foreground"
                    }`}
                    style={{ numberOfLines: 1 }}
                  >
                    {label()}
                  </Text>
                  <If when={view() === "worktree" && !compact() && changedCount() > 0}>
                    <View class="h-[16px] min-w-[16px] px-1 rounded-full bg-inset items-center justify-center">
                      <Text
                        class={`${TYPE.caption} text-muted-foreground font-medium`}
                        style={{ fontVariant: ["tabular-nums"], numberOfLines: 1 }}
                      >
                        {String(changedCount())}
                      </Text>
                    </View>
                  </If>
                  <If when={active()}>
                    <View
                      testID="git-header-indicator"
                      class="absolute bottom-0 left-1.5 right-1.5 h-[2px] rounded-full bg-primary"
                    />
                  </If>
                </BaseButton>
              );
            }}
          </Each>
        </View>
      }
    >
      <Select
        testID="git-view-select"
        value={currentView()}
        accessibilityLabel={tr(props.ctx.host, "git-view-log")}
        items={VIEWS.map((v) => ({
          value: v,
          title: tr(props.ctx.host, viewLabelKey(v, true)),
        }))}
        onChange={(next) => {
          if (next === "graph" || next === "worktree" || next === "topology") {
            switchView(next);
          }
        }}
      />
    </If>
  );
}

/**
 * Trailing pane header badges: branch chip and linked worktree indicator,
 * stepping down cleanly with the measured pane width.
 */
export function GitHeaderBadge(props: { ctx: PanelRenderContext }) {
  const wsKey = () => resolveWorkspaceKey(props.ctx);
  const snapshot = useGitSnapshot(wsKey);
  const paneWidth = () => {
    const key = wsKey();
    return key ? getPaneWidthSignal(key)() : 0;
  };
  const visible = () => {
    const w = paneWidth();
    return w === 0 || w >= GIT_BREAKPOINTS.headerContextHide;
  };
  const chipMax = () => {
    const w = paneWidth();
    return w > 0 && w < GIT_BREAKPOINTS.headerContextTight ? 156 : 178;
  };
  const showWorktree = () => {
    const w = paneWidth();
    return (
      (w === 0 || w >= GIT_BREAKPOINTS.headerWorktreeShow) &&
      Boolean(snapshot().summary?.linkedWorktree)
    );
  };
  const connected = () => props.ctx.host.daemon.connected();
  const branchLabel = () => {
    if (!connected()) {
      const phase = props.ctx.host.daemon.linkPhase();
      if (phase === "connecting") return tr(props.ctx.host, "navigator-host-connecting");
      if (phase === "reconnecting") return tr(props.ctx.host, "navigator-host-reconnecting");
      return tr(props.ctx.host, "shell-not-connected");
    }
    const head = snapshot().head;
    if (!head) return snapshot().summary?.branch ?? tr(props.ctx.host, "git-detached");
    const name = head.branch ?? tr(props.ctx.host, "git-detached");
    return head.oid ? name : `${name} · ${tr(props.ctx.host, "git-unborn")}`;
  };
  const showNoWorktree = () => connected() && !snapshot().summary;

  return (
    <If when={visible()}>
      <View testID="git-header-context" class="flex-row items-center gap-1.5 pr-1">
        <BranchChip
          testID="git-header-branch"
          label={branchLabel()}
          fullRef={snapshot().head?.branch ? `refs/heads/${snapshot().head!.branch}` : undefined}
          maxWidth={chipMax()}
          muted={!connected()}
        />
        <If when={showNoWorktree()}>
          <BranchChip
            testID="git-header-worktree"
            icon="worktree"
            label={tr(props.ctx.host, "git-no-worktree")}
            maxWidth={140}
            muted={true}
          />
        </If>
        <If when={showWorktree()}>
          <BranchChip
            testID="git-header-worktree"
            icon="worktree"
            label={snapshot().summary?.worktree.split("/").pop() ?? "worktree"}
            maxWidth={140}
          />
        </If>
      </View>
    </If>
  );
}
