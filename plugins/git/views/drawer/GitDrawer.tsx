import { GLASS_CLASS, glassShadow, Icon, MOTION_CLASS, TYPE } from "@morino/kit";
import type { DrawerRenderContext } from "@morino/sdk";
import { effect, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { headDetail, headTitle, tr } from "../state/i18n";
import {
  prepareOpenGitTile,
  submitGitAction,
  useGitDemand,
  useGitErrorObserver,
  useGitSnapshot,
} from "../state/store";
import type { CommitDto, CommitTargetDto, GitSetupStep } from "../state/types";
import { GitIconButton } from "../shared/GitPills";
import { DrawerChanges } from "./DrawerChanges";
import { DrawerLog } from "./DrawerLog";

type DrawerTab = "changes" | "log";

export function GitDrawer(props: { ctx: DrawerRenderContext }) {
  useGitDemand("drawer");
  const wsKey = () => props.ctx.workspace()?.key ?? null;
  const snapshot = useGitSnapshot(wsKey, () => ({
    locale: props.ctx.host.i18n.locale(),
  }));
  const activeTab = signal<DrawerTab>("changes");
  const requestedStep = signal<GitSetupStep | null>(null);
  const scrolled = signal(false);
  let lastProbedScope: string | null = null;
  let lastObservedScope: string | null = null;

  useGitErrorObserver(props.ctx.host, () => snapshot().error);
  useGitErrorObserver(props.ctx.host, () => snapshot().setup.refusal);

  // Auto-probe when non-repository, and auto-observe once per workspace scope when repository.
  effect(() => {
    const snap = snapshot();
    const scope = snap.scope;
    if (!scope) return;
    const scopeId = `${scope.workspaceKey}:${scope.request}:${scope.incarnation}`;
    if (snap.presence.kind === "unknown") return;
    if (snap.displayedRepository) {
      if (snap.log.commits.length === 0 && lastObservedScope !== scopeId && !snap.loading) {
        lastObservedScope = scopeId;
        submitGitAction(wsKey(), { type: "observe" }, props.ctx.host);
      }
    } else if (lastProbedScope !== scopeId && !snap.loading) {
      lastProbedScope = scopeId;
      submitGitAction(wsKey(), { type: "probe" }, props.ctx.host);
    }
  });

  const effectiveTab = (): DrawerTab =>
    !snapshot().displayedRepository || requestedStep() !== null ? "changes" : activeTab();

  const openTile = async (target: CommitTargetDto | null, beside: boolean) => {
    const key = wsKey();
    if (!key) return;
    const snap = props.ctx.host.surface.snapshot();
    const activePanel = snap.panels.find((p) => p.id === snap.activePanelId);
    const sourceResource =
      activePanel && activePanel.kind !== "git" ? activePanel.resourceKey : null;
    const outcome = prepareOpenGitTile(key, target, sourceResource);
    if (!outcome.ok) {
      props.ctx.host.events.emit("toast", {
        message: tr(props.ctx.host, outcome.errorKey ?? "git-stale"),
        level: "error",
      });
      return;
    }
    if (outcome.filterCleared) {
      props.ctx.host.events.emit("toast", {
        message: tr(props.ctx.host, "git-filter-cleared-to-locate"),
        level: "info",
      });
    }
    const placement = beside ? "splitRight" : "newStage";
    await props.ctx.host.actions.dispatch({
      type: "OpenPanel",
      kind: "git",
      resource: key,
      placement,
    });
    await props.ctx.host.actions.dispatch({ type: "CloseDrawer" });
  };

  const openCommit = (commit: CommitDto) => {
    const snap = snapshot();
    const repo = snap.repository;
    const scope = snap.scope;
    if (!repo || !scope) return;
    const graphMatch = snap.graph.rows.find((row) => row.commit.oid === commit.oid);
    if (graphMatch) {
      void openTile(graphMatch.target, false);
      return;
    }
    void openTile(null, false);
  };

  const refresh = () => {
    const action = snapshot().displayedRepository
      ? ({ type: "observe" } as const)
      : ({ type: "probe" } as const);
    submitGitAction(wsKey(), action, props.ctx.host);
  };

  const title = () =>
    snapshot().displayedRepository
      ? headTitle(props.ctx.host, snapshot().head) || "Git"
      : tr(props.ctx.host, "git-local-only");
  const subtitle = () =>
    snapshot().displayedRepository ? headDetail(props.ctx.host, snapshot().head) : "";

  return (
    <View testID="git-drawer-host" class="flex-1 flex-col min-w-0 min-h-0">
      {/* Header */}
      <View class="flex-row items-center justify-between gap-2 px-3 pt-2.5 pb-2 border-b border-border/45">
        <View class="flex-row items-center gap-2 min-w-0 flex-1">
          <Icon name="git-branch" size={14} tintColor={token("muted-foreground")} />
          <View class="flex-col min-w-0 flex-1">
            <Text class={`${TYPE.secondary} font-semibold text-foreground truncate`} style={{ numberOfLines: 1 }}>
              {title()}
            </Text>
            <If when={Boolean(subtitle())}>
              <Text class={`${TYPE.caption} text-muted-foreground truncate`} style={{ numberOfLines: 1 }}>
                {subtitle()}
              </Text>
            </If>
          </View>
        </View>
        <View class="flex-row items-center gap-0.5 flex-none">
          <GitIconButton
            testID="git-drawer-worktree-btn"
            icon="worktree"
            label={tr(props.ctx.host, "git-setup-worktree-title")}
            selected={requestedStep() === "worktree"}
            disabled={!snapshot().displayedRepository || snapshot().unborn}
            onPress={() =>
              requestedStep.set(requestedStep() === "worktree" ? null : "worktree")
            }
          />
          <GitIconButton
            testID="git-drawer-remote-btn"
            icon="globe"
            label={tr(props.ctx.host, "git-setup-remote-title")}
            selected={requestedStep() === "remote"}
            disabled={!snapshot().displayedRepository}
            onPress={() =>
              requestedStep.set(requestedStep() === "remote" ? null : "remote")
            }
          />
          <GitIconButton
            testID="git-drawer-open-tile"
            icon="arrows-maximize"
            label={tr(props.ctx.host, "git-open-git-window")}
            disabled={!props.ctx.host.daemon.connected()}
            onPress={() => void openTile(null, false)}
          />
          <GitIconButton
            testID="git-drawer-open-beside"
            icon="columns-2"
            label={tr(props.ctx.host, "git-open-beside")}
            disabled={!props.ctx.host.daemon.connected()}
            onPress={() => void openTile(null, true)}
          />
          <GitIconButton
            testID="git-drawer-refresh"
            icon="refresh-cw"
            label={tr(props.ctx.host, "git-refresh")}
            spinning={snapshot().loading || snapshot().overviewPending}
            onPress={refresh}
          />
        </View>
      </View>

      {/* Segmented Changes / Log tabs */}
      <If when={snapshot().displayedRepository && !requestedStep()}>
        <View class="flex-row items-center justify-between gap-2 px-3 py-2">
          <View
            class={`flex-row items-center rounded-full p-0.5 flex-1 ${GLASS_CLASS.track}`}
            style={{ boxShadow: glassShadow() }}
          >
            <BaseButton
              testID="git-drawer-tab-changes"
              selected={effectiveTab() === "changes"}
              onPress={() => activeTab.set("changes")}
              class={`flex-1 h-[26px] flex-row items-center justify-center gap-1.5 rounded-full ${MOTION_CLASS.button} ${
                effectiveTab() === "changes" ? "bg-selected-row shadow-sm" : "hover:bg-foreground/6"
              }`}
            >
              <Icon
                name="files"
                size={13}
                tintColor={token(effectiveTab() === "changes" ? "foreground" : "muted-foreground")}
              />
              <Text
                class={`${TYPE.caption} ${
                  effectiveTab() === "changes" ? "font-semibold text-foreground" : "text-muted-foreground"
                }`}
              >
                {tr(props.ctx.host, "git-tab-changes")}
              </Text>
            </BaseButton>
            <BaseButton
              testID="git-drawer-tab-log"
              selected={effectiveTab() === "log"}
              onPress={() => activeTab.set("log")}
              class={`flex-1 h-[26px] flex-row items-center justify-center gap-1.5 rounded-full ${MOTION_CLASS.button} ${
                effectiveTab() === "log" ? "bg-selected-row shadow-sm" : "hover:bg-foreground/6"
              }`}
            >
              <Icon
                name="clock"
                size={13}
                tintColor={token(effectiveTab() === "log" ? "foreground" : "muted-foreground")}
              />
              <Text
                class={`${TYPE.caption} ${
                  effectiveTab() === "log" ? "font-semibold text-foreground" : "text-muted-foreground"
                }`}
              >
                {tr(props.ctx.host, "git-tab-log")}
              </Text>
            </BaseButton>
          </View>
          <If when={effectiveTab() === "log" && (scrolled() || snapshot().log.offset > 0)}>
            <BaseButton
              testID="git-drawer-back-to-latest"
              onPress={() => {
                scrolled.set(false);
                submitGitAction(wsKey(), { type: "logLatest", count: 100 }, props.ctx.host);
              }}
              class={`h-[26px] px-2 flex-row items-center gap-1 rounded-full hover:bg-foreground/6 ${MOTION_CLASS.button}`}
            >
              <Icon name="arrow-up" size={12} tintColor={token("muted-foreground")} />
            </BaseButton>
          </If>
        </View>
      </If>

      {/* Body */}
      <If
        when={effectiveTab() === "log" && snapshot().displayedRepository && !requestedStep()}
        else={
          <Scroll class="flex-1 min-w-0 min-h-0" scrollbar={false}>
            <DrawerChanges
              host={props.ctx.host}
              workspaceKey={wsKey}
              snapshot={snapshot}
              requestedStep={requestedStep}
              onClearRequested={() => requestedStep.set(null)}
            />
          </Scroll>
        }
      >
        <DrawerLog
          host={props.ctx.host}
          workspaceKey={wsKey}
          snapshot={snapshot}
          onOpenCommit={openCommit}
          onScrolledChange={(s) => scrolled.set(s)}
        />
      </If>
    </View>
  );
}
