import { Button, Card, Icon, Spinner, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { batch, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { tr } from "../state/i18n";
import { updateGitPane } from "../state/store";
import type { ChangeRowDto, CommitTargetDto, GitSnapshotDto } from "../state/types";
import { ChangeTree } from "../shared/ChangeTree";
import { GitIconButton, InitialsAvatar, LineStats, RefPill } from "../shared/GitPills";
import { ResizeDivider } from "../shared/ResizeDivider";
import { GIT_DIM } from "../shared/tokens";

export interface CommitInspectorProps {
  host: HostContext;
  workspaceKey: () => string | null;
  snapshot: () => GitSnapshotDto;
  narrow: () => boolean;
  inspectorFlat: () => boolean;
  inspectorQuery: () => string;
  onSetFlat: (flat: boolean) => void;
  onSetQuery: (query: string) => void;
  onReload: () => void;
}

export function CommitInspector(props: CommitInspectorProps) {
  const searchOpen = signal(false);
  const measuredHeight = signal(500);
  const dragDetailsH = signal<number | null>(null);
  const sel = () => props.snapshot().selectedCommit;
  const changes = () => sel().changes;
  const pane = () => props.snapshot().pane;
  const selectedFileKey = () => pane().historyFile?.file.path ?? null;

  const detailsHeight = () => {
    const total = measuredHeight();
    const pref = dragDetailsH() ?? pane().detailsHeight;
    const def = total * 0.38;
    const max = Math.max(GIT_DIM.detailsMin, total - 152);
    return Math.max(GIT_DIM.detailsMin, Math.min(max, pref ?? def));
  };

  const selectFile = (row: ChangeRowDto) => {
    const target = pane().selected;
    const list = changes()?.files ?? [];
    const file = row.fileIndex !== null ? list[row.fileIndex] : null;
    if (!target || !file) return;
    updateGitPane(props.workspaceKey(), {
      view: "graph",
      historyFile: { target, file },
      previewOpen: true,
    });
  };

  const graphRows = () => props.snapshot().graph.rows;
  const currentIdx = () => {
    const oid = pane().selected?.commit.oid;
    if (!oid) return -1;
    return graphRows().findIndex((r) => r.commit.oid === oid);
  };
  const stepCommit = (delta: number) => {
    const next = graphRows()[currentIdx() + delta];
    if (!next) return;
    updateGitPane(props.workspaceKey(), {
      selected: next.target,
      clearStaleHistoryForSelected: true,
    });
  };

  const selectParent = (target: CommitTargetDto) => {
    updateGitPane(props.workspaceKey(), {
      selected: target,
      clearStaleHistoryForSelected: true,
    });
  };

  return (
    <View
      testID="git-inspector"
      onLayout={(e) => {
        if (e.bounds.size.height > 0 && Math.abs(e.bounds.size.height - measuredHeight()) > 1) {
          measuredHeight.set(e.bounds.size.height);
        }
      }}
      class="flex-1 flex-col min-w-0 min-h-0 bg-pane"
    >
      {/* Top: Changed Files */}
      <View testID="git-detail-files" class="flex-1 flex-col min-w-0 min-h-0">
        <View class="h-[44px] flex-none flex-row items-center justify-between gap-2 px-3 border-b border-border/45">
          <View class="flex-row items-center gap-1.5 min-w-0 flex-1">
            <If when={props.narrow()}>
              <GitIconButton
                testID="git-inspector-back"
                icon="arrow-left"
                label={tr(props.host, "git-back")}
                onPress={() => updateGitPane(props.workspaceKey(), { inspectorOpen: false })}
              />
            </If>
            <Text class={`${TYPE.secondary} font-semibold text-foreground truncate`}>
              {tr(props.host, "git-files")}
            </Text>
            <If when={Boolean(changes())}>
              <Text
                class={`${TYPE.caption} text-muted-foreground flex-none`}
                style={{ fontVariant: ["tabular-nums"] }}
              >
                {String(changes()!.files.length)}
              </Text>
            </If>
            <LineStats lines={changes()?.totals} compact={true} />
          </View>
          <View class="flex-row items-center gap-0.5 flex-none">
            <GitIconButton
              testID="git-inspector-search-toggle"
              icon="search"
              label={tr(props.host, "git-filter-files")}
              selected={searchOpen()}
              onPress={() => {
                if (searchOpen()) props.onSetQuery("");
                searchOpen.set(!searchOpen());
              }}
            />
            <GitIconButton
              testID="git-inspector-flat-toggle"
              icon="list"
              label={tr(props.host, "git-flat-list")}
              selected={props.inspectorFlat()}
              onPress={() => props.onSetFlat(!props.inspectorFlat())}
            />
            <If when={!props.narrow()}>
              <GitIconButton
                testID="git-inspector-collapse"
                icon="panel-right-close"
                label={tr(props.host, "git-hide-inspector")}
                onPress={() => updateGitPane(props.workspaceKey(), { inspectorCollapsed: true })}
              />
            </If>
          </View>
        </View>

        <If when={searchOpen()}>
          <View class="px-2.5 py-1.5 border-b border-border/40">
            <Input
              value={props.inspectorQuery()}
              placeholder={tr(props.host, "git-filter-files")}
              onChange={({ value }) => props.onSetQuery(value)}
              class="h-[26px] rounded-[7px] bg-inset px-2 text-[12px] text-foreground placeholder:text-muted-foreground border border-border/50"
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary") }}
            />
          </View>
        </If>

        <If
          when={Boolean(sel().target)}
          else={
            <View class="flex-1 items-center justify-center p-6">
              <Text class={`${TYPE.secondary} text-muted-foreground text-center`}>
                {tr(props.host, "git-select-commit-hint")}
              </Text>
            </View>
          }
        >
          <If
            when={sel().validAuthority}
            else={
              <View class="flex-1 items-center justify-center p-4 gap-2">
                <Card surface="inset" class="p-3 border-status-warning/40 gap-2">
                  <Text class={`${TYPE.secondary} text-muted-foreground`}>
                    {tr(props.host, "git-commit-selection-expired")}
                  </Text>
                </Card>
              </View>
            }
          >
            <If
              when={Boolean(changes())}
              else={
                <View class="flex-1 items-center justify-center p-6 gap-2">
                  <If
                    when={sel().error && !sel().loading}
                    else={
                      <View class="flex-row items-center gap-2">
                        <Spinner size={14} />
                        <Text class={`${TYPE.secondary} text-muted-foreground`}>
                          {tr(props.host, "git-loading")}
                        </Text>
                      </View>
                    }
                  >
                    <Text class={`${TYPE.secondary} text-destructive text-center`}>
                      {sel().error}
                    </Text>
                    <Button variant="secondary" size="sm" onPress={props.onReload}>
                      <Text class={`${TYPE.caption} text-foreground`}>{tr(props.host, "git-diff-retry")}</Text>
                    </Button>
                  </If>
                </View>
              }
            >
              <Scroll class="flex-1 min-w-0 min-h-0" scrollbar={false} contentClass="p-1.5">
                <ChangeTree
                  host={props.host}
                  rows={() => changes()!.fileRows}
                  selectedKey={selectedFileKey}
                  interactive={true}
                  showStatusCode={true}
                  testIDPrefix="git-inspector"
                  onToggleFolder={(key) =>
                    updateGitPane(props.workspaceKey(), { toggleFoldPath: key })
                  }
                  onSelectFile={selectFile}
                />
              </Scroll>
            </If>
          </If>
        </If>
      </View>

      {/* Bottom: Commit Details */}
      <If when={!props.narrow() && Boolean(changes())}>
        <ResizeDivider
          axis="y"
          invert={true}
          label={tr(props.host, "workspace-resize-pane")}
          value={detailsHeight}
          min={() => GIT_DIM.detailsMin}
          max={() => Math.max(GIT_DIM.detailsMin, measuredHeight() - 152)}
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
          testID="git-commit-details"
          class="flex-col min-w-0 flex-none bg-pane"
          style={{ height: detailsHeight() }}
        >
          <View class="h-[38px] flex-none flex-row items-center justify-between gap-2 px-3 border-b border-border/45">
            <View class="flex-row items-center gap-2 min-w-0">
              <Text class={`${TYPE.secondary} font-semibold text-foreground`}>
                {tr(props.host, "git-commit-details")}
              </Text>
              <Text
                class={`${TYPE.caption} text-muted-foreground`}
                style={{ fontFamily: "monospace", fontVariant: ["tabular-nums"] }}
              >
                {changes()!.shortOid}
              </Text>
            </View>
            <View class="flex-row items-center gap-0.5 flex-none">
              <GitIconButton
                testID="git-commit-copy-sha"
                icon="copy"
                label={tr(props.host, "git-copy-sha")}
                onPress={() => props.host.daemon.copyText(changes()!.fullOid)}
              />
              <GitIconButton
                icon="arrow-up"
                label={tr(props.host, "git-newer-commit")}
                disabled={currentIdx() <= 0}
                onPress={() => stepCommit(-1)}
              />
              <GitIconButton
                icon="arrow-down"
                label={tr(props.host, "git-older-commit")}
                disabled={currentIdx() < 0 || currentIdx() + 1 >= graphRows().length}
                onPress={() => stepCommit(1)}
              />
            </View>
          </View>
          <Scroll class="flex-1 min-w-0 min-h-0" scrollbar={false} contentClass="p-3 gap-2.5">
            <Text class={`${TYPE.bodySmall} font-semibold text-foreground`}>
              {changes()!.subject}
            </Text>
            <If when={Boolean(changes()!.body.trim())}>
              <Text class={`${TYPE.secondary} text-muted-foreground`}>
                {changes()!.body.trim()}
              </Text>
            </If>
            <View class="flex-row items-center gap-2">
              <InitialsAvatar name={changes()!.author} size={28} />
              <View class="flex-col min-w-0 flex-1">
                <Text class={`${TYPE.secondary} font-medium text-foreground truncate`}>
                  {changes()!.author}
                </Text>
                <Text class={`${TYPE.caption} text-muted-foreground truncate`}>
                  {`${changes()!.authorEmail ? `${changes()!.authorEmail} · ` : ""}${changes()!.relativeTime}`}
                </Text>
              </View>
            </View>
            <If when={changes()!.parents.length > 0}>
              <View class="flex-row items-center flex-wrap gap-1.5">
                <Text class={`${TYPE.caption} text-muted-foreground`}>
                  {tr(props.host, "git-parents")}
                </Text>
                <Each of={changes()!.parents} key={(p) => p.commit.oid}>
                  {(parent) => (
                    <BaseButton
                      onPress={() => selectParent(parent())}
                      class="h-[20px] px-1.5 rounded-[5px] bg-inset hover:bg-foreground/10 items-center justify-center"
                    >
                      <Text
                        class={`${TYPE.caption} text-primary`}
                        style={{ fontFamily: "monospace", fontVariant: ["tabular-nums"] }}
                      >
                        {parent().commit.oid.slice(0, 8)}
                      </Text>
                    </BaseButton>
                  )}
                </Each>
              </View>
            </If>
            <If when={changes()!.refs.length > 0}>
              <View class="flex-row items-center flex-wrap gap-1">
                <Each of={changes()!.refs} key={(r) => r.fullRef}>
                  {(refItem) => <RefPill item={refItem()} compact={true} />}
                </Each>
              </View>
            </If>
          </Scroll>
        </View>
      </If>
    </View>
  );
}
