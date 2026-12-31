import { FileIcon, TYPE, unifiedMonoFontStack } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Text, View } from "nsh";
import { tr } from "../state/i18n";
import { updateGitPane } from "../state/store";
import type { CommitFileDto, GitSnapshotDto } from "../state/types";
import { GitIconButton } from "../shared/GitPills";
import { PatchView } from "../shared/PatchView";

export interface DiffPreviewProps {
  host: HostContext;
  workspaceKey: () => string | null;
  snapshot: () => GitSnapshotDto;
  expanded: () => boolean;
  onExpandPatch: () => void;
}

export function DiffPreview(props: DiffPreviewProps) {
  const pane = () => props.snapshot().pane;
  const diff = () => props.snapshot().commitDiff;
  const files = () => props.snapshot().selectedCommit.changes?.files ?? [];
  const currentIndex = () => {
    const file = diff().file;
    if (!file) return -1;
    return files().findIndex((f) => f.path === file.path);
  };
  const hasPrev = () => currentIndex() > 0;
  const hasNext = () => {
    const idx = currentIndex();
    return idx >= 0 && idx + 1 < files().length;
  };
  const pickFile = (file: CommitFileDto) => {
    const target = pane().selected;
    if (!target) return;
    updateGitPane(props.workspaceKey(), {
      historyFile: { target, file },
      previewOpen: true,
    });
  };
  const step = (delta: number) => {
    const next = files()[currentIndex() + delta];
    if (next) pickFile(next);
  };

  return (
    <View testID="git-diff-preview" class="flex-1 flex-col min-w-0 min-h-0">
      {/* Toolbar */}
      <View
        testID="git-patch-toolbar"
        class="h-[40px] flex-none flex-row items-center justify-between gap-2 px-3 border-b border-border/45"
      >
        <View class="flex-row items-center gap-2 min-w-0 flex-1">
          <If when={Boolean(diff().file)}>
            <FileIcon name={diff().file!.path.split("/").pop() ?? diff().file!.path} size={14} />
          </If>
          <Text class={`${TYPE.secondary} font-medium text-foreground truncate`} style={{ numberOfLines: 1 }}>
            {diff().file?.path ?? tr(props.host, "git-diff-title")}
          </Text>
          <If when={Boolean(diff().comparisonLabel)}>
            <Text
              class={`${TYPE.caption} text-muted-foreground flex-none`}
              style={{ fontFamily: unifiedMonoFontStack(), numberOfLines: 1 }}
            >
              {diff().comparisonLabel}
            </Text>
          </If>
        </View>
        <View class="flex-row items-center gap-0.5 flex-none">
          <GitIconButton
            testID="git-diff-prev-file"
            icon="arrow-up"
            label={tr(props.host, "git-prev-file")}
            disabled={!hasPrev()}
            onPress={() => step(-1)}
          />
          <GitIconButton
            testID="git-diff-next-file"
            icon="arrow-down"
            label={tr(props.host, "git-next-file")}
            disabled={!hasNext()}
            onPress={() => step(1)}
          />
          <GitIconButton
            testID="git-diff-copy-path"
            icon="copy"
            label={tr(props.host, "git-copy-path")}
            disabled={!diff().file}
            onPress={() => {
              const p = diff().file?.path;
              if (p) props.host.daemon.copyText(p);
            }}
          />
          <GitIconButton
            testID="git-diff-ignore-ws"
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
            testID="git-diff-wrap"
            icon="wrap-text"
            label={tr(props.host, "git-wrap-lines")}
            selected={pane().diffWrap}
            onPress={() =>
              updateGitPane(props.workspaceKey(), { diffWrap: !pane().diffWrap })
            }
          />
          <GitIconButton
            testID="git-diff-split"
            icon="columns-2"
            label={tr(props.host, "git-split-diff")}
            selected={pane().diffSplit}
            onPress={() =>
              updateGitPane(props.workspaceKey(), { diffSplit: !pane().diffSplit })
            }
          />
          <GitIconButton
            testID="git-diff-maximize"
            icon={pane().previewMaximized ? "minimize" : "maximize"}
            label={tr(props.host, pane().previewMaximized ? "workspace-zoom-out" : "workspace-zoom-in")}
            onPress={() =>
              updateGitPane(props.workspaceKey(), {
                previewMaximized: !pane().previewMaximized,
              })
            }
          />
          <GitIconButton
            testID="git-diff-close"
            icon="close"
            label={tr(props.host, "workspace-close-tab")}
            onPress={() =>
              updateGitPane(props.workspaceKey(), {
                previewOpen: false,
                previewMaximized: false,
              })
            }
          />
        </View>
      </View>

      <PatchView
        host={props.host}
        content={() => (diff().matchesSelection ? diff().content : null)}
        path={() => diff().file?.path ?? ""}
        split={() => pane().diffSplit}
        wrap={() => pane().diffWrap}
        ignoreWhitespace={() => pane().ignoreWhitespace}
        expanded={props.expanded}
        nativeTestID="git-diff-native"
        onExpandPatch={props.onExpandPatch}
      />
    </View>
  );
}
