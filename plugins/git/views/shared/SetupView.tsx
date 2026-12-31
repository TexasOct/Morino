import { Button, Card, Icon, ICON_SIZE, isTouchCompact, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { signal, Text, token, View } from "nsh";
import { Input } from "nsh/base";
import { tr, trArgs } from "../state/i18n";
import { seedWorktreeDefault, submitGitAction } from "../state/store";
import type { GitSetupStep, GitSnapshotDto } from "../state/types";

export interface SetupViewProps {
  host: HostContext;
  workspaceKey: () => string | null;
  snapshot: () => GitSnapshotDto;
  requestedStep: () => GitSetupStep | null;
  onClearRequested: () => void;
}

/**
 * Onboarding and setup flow for non-repository workspaces, missing/old Git,
 * unborn repositories, linked worktrees, and remotes.
 */
export function SetupView(props: SetupViewProps) {
  const branchEdit = signal<string | null>(null);
  const authorNameEdit = signal<string | null>(null);
  const authorEmailEdit = signal<string | null>(null);
  const message = signal("");
  const wtPathEdit = signal<string | null>(null);
  const wtBranchEdit = signal<string | null>(null);
  const remoteName = signal("");
  const remoteUrl = signal("");

  const activeStep = (): GitSetupStep | null =>
    props.requestedStep() ?? props.snapshot().setupStep;

  const branch = () => branchEdit() ?? (props.snapshot().setup.defaultBranch || "main");
  const authorName = () => authorNameEdit() ?? (props.snapshot().setup.identity?.name ?? "");
  const authorEmail = () => authorEmailEdit() ?? (props.snapshot().setup.identity?.email ?? "");
  const wtSeed = () => {
    const root = props.snapshot().setup.worktreeRoot;
    if (activeStep() !== "worktree" || !root) return { path: "", branch: "" };
    return seedWorktreeDefault(root, wtBranchEdit() ?? "");
  };
  const wtBranch = () => wtBranchEdit() ?? wtSeed().branch;
  const wtPath = () => wtPathEdit() ?? wtSeed().path;

  const heading = () => {
    const snap = props.snapshot();
    switch (snap.presence.kind) {
      case "absent":
        return tr(props.host, "git-setup-title");
      case "unusable":
      case "failed":
        return tr(props.host, "git-setup-unreadable-title");
      case "toolMissing":
        return tr(props.host, "git-setup-tool-missing-title");
      case "toolTooOld":
        return tr(props.host, "git-setup-tool-old-title");
      default:
        switch (activeStep()) {
          case "identity":
            return tr(props.host, "git-setup-identity-title");
          case "firstCommit":
            return tr(props.host, "git-setup-commit-title");
          case "worktree":
            return tr(props.host, "git-setup-worktree-title");
          case "remote":
            return tr(props.host, "git-setup-remote-title");
          default:
            return tr(props.host, "git-setup-title");
        }
    }
  };

  const explanation = () => {
    const snap = props.snapshot();
    switch (snap.presence.kind) {
      case "absent":
        return tr(props.host, "git-setup-body");
      case "toolMissing":
        return trArgs(props.host, "git-setup-tool-missing-body", {
          version: ">= 2.45",
        });
      case "toolTooOld":
        return trArgs(props.host, "git-setup-tool-old-body", {
          version: snap.presence.version,
          requirement: snap.presence.requirement,
        });
      case "failed":
        return tr(props.host, "git-setup-unreadable-body");
      case "unusable":
        return tr(props.host, "git-setup-unreadable-body");
      default:
        switch (activeStep()) {
          case "identity":
            return tr(props.host, "git-setup-identity-body");
          case "firstCommit":
            return tr(props.host, "git-setup-commit-body");
          case "worktree":
            return tr(props.host, "git-setup-worktree-body");
          case "remote":
            return tr(props.host, "git-setup-remote-body");
          default:
            return "";
        }
    }
  };

  const offline = () => !props.host.daemon.connected();
  const busy = () =>
    offline() || Boolean(props.snapshot().setup.busy || props.snapshot().loading);
  const inputClass = () =>
    isTouchCompact()
      ? "h-11 rounded-[12px] border border-border/55 bg-inset px-3.5 text-[15px] text-foreground"
      : "h-[30px] rounded-[8px] border border-border/55 bg-inset px-2.5 text-[12.5px] text-foreground";

  return (
    <View testID="git-setup-view" class="flex-col w-full gap-3 px-3 pt-2 pb-4">
      <View class="flex-col gap-1">
        <Text class={`${TYPE.projectTitle} font-semibold text-foreground`}>
          {heading()}
        </Text>
        <If when={Boolean(explanation())}>
          <Text class={`${TYPE.secondary} text-muted-foreground`}>
            {explanation()}
          </Text>
        </If>
      </View>

      <If when={Boolean(props.snapshot().setup.refusal)}>
        <Card surface="inset" class="p-2.5 border-destructive/40">
          <Text class={`${TYPE.caption} text-destructive`}>
            {props.snapshot().setup.refusal}
          </Text>
        </Card>
      </If>

      {/* Created linked worktree receipt card */}
      <If
        when={Boolean(
          props.snapshot().setup.initialized &&
            props.snapshot().setup.linkedWorktreePath &&
            props.requestedStep() !== "worktree",
        )}
      >
        <Card surface="inset" class="p-3 gap-2">
          <Text class={`${TYPE.secondary} font-medium text-foreground`}>
            {tr(props.host, "git-setup-worktree-created")}
          </Text>
          <Text class={`${TYPE.caption} text-muted-foreground truncate`}>
            {props.snapshot().setup.linkedWorktreePath}
          </Text>
          <View class="flex-row items-center gap-2">
            <Button
              variant="primary"
              size="sm"
              onPress={() => {
                const targetPath = props.snapshot().setup.linkedWorktreePath;
                if (targetPath) {
                  void props.host.workspace.select(targetPath);
                }
              }}
            >
              <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
                {tr(props.host, "git-setup-open")}
              </Text>
            </Button>
          </View>
        </Card>
      </If>

      {/* Init repository card */}
      <If when={activeStep() === "init"}>
        <Card surface="inset" class="p-3 gap-2.5">
          <View class="gap-1">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.host, "git-setup-branch")}
            </Text>
            <Input
              value={branch()}
              placeholder="main"
              onChange={({ value }) => branchEdit.set(value)}
              class={inputClass()}
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
            />
          </View>
          <View class="gap-1">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.host, "git-setup-identity-name")}
            </Text>
            <Input
              value={authorName()}
              placeholder="Your Name"
              onChange={({ value }) => authorNameEdit.set(value)}
              class={inputClass()}
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
            />
          </View>
          <View class="gap-1">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.host, "git-setup-identity-email")}
            </Text>
            <Input
              value={authorEmail()}
              placeholder="you@example.com"
              onChange={({ value }) => authorEmailEdit.set(value)}
              class={inputClass()}
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
            />
          </View>
          <View class="flex-row items-center justify-between pt-1">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.host, "git-local-only")}
            </Text>
            <Button
              testID="git-setup-init-submit"
              variant="primary"
              size="sm"
              disabled={busy()}
              onPress={() => {
                const name = authorName().trim();
                const email = authorEmail().trim();
                submitGitAction(
                  props.workspaceKey(),
                  {
                    type: "init",
                    initialBranch: branch().trim() || "main",
                    identity: name && email ? { name, email } : null,
                  },
                  props.host,
                );
              }}
            >
              <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
                {tr(props.host, "git-setup-create")}
              </Text>
            </Button>
          </View>
        </Card>
      </If>

      {/* Set local identity card */}
      <If when={activeStep() === "identity"}>
        <Card surface="inset" class="p-3 gap-2.5">
          <View class="gap-1">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.host, "git-setup-identity-name")}
            </Text>
            <Input
              value={authorName()}
              placeholder="Your Name"
              onChange={({ value }) => authorNameEdit.set(value)}
              class={inputClass()}
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
            />
          </View>
          <View class="gap-1">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.host, "git-setup-identity-email")}
            </Text>
            <Input
              value={authorEmail()}
              placeholder="you@example.com"
              onChange={({ value }) => authorEmailEdit.set(value)}
              class={inputClass()}
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
            />
          </View>
          <View class="flex-row justify-end pt-1">
            <Button
              variant="primary"
              size="sm"
              disabled={busy() || !authorName().trim() || !authorEmail().trim()}
              onPress={() => {
                submitGitAction(
                  props.workspaceKey(),
                  {
                    type: "setIdentity",
                    name: authorName().trim(),
                    email: authorEmail().trim(),
                  },
                  props.host,
                );
              }}
            >
              <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
                {tr(props.host, "git-setup-save")}
              </Text>
            </Button>
          </View>
        </Card>
      </If>

      {/* First commit card */}
      <If when={activeStep() === "firstCommit"}>
        <Card surface="inset" class="p-3 gap-2.5">
          <View class="gap-1">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.host, "git-setup-commit-message")}
            </Text>
            <Input
              value={message()}
              placeholder="Initial commit"
              onChange={({ value }) => message.set(value)}
              class={inputClass()}
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
            />
          </View>
          <If when={props.snapshot().setup.commitPathsCount === 0}>
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.host, "git-setup-commit-empty")}
            </Text>
          </If>
          <View class="flex-row justify-end pt-1">
            <Button
              variant="primary"
              size="sm"
              disabled={busy() || props.snapshot().setup.commitPathsCount === 0}
              onPress={() => {
                submitGitAction(
                  props.workspaceKey(),
                  {
                    type: "firstCommit",
                    message: message().trim() || "Initial commit",
                  },
                  props.host,
                );
              }}
            >
              <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
                {tr(props.host, "git-setup-commit")}
              </Text>
            </Button>
          </View>
        </Card>
      </If>

      {/* Add linked worktree card */}
      <If when={activeStep() === "worktree"}>
        <Card surface="inset" class="p-3 gap-2.5">
          <View class="gap-1">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.host, "git-setup-worktree-path")}
            </Text>
            <Input
              value={wtPath()}
              placeholder="/path/to/worktree"
              onChange={({ value }) => wtPathEdit.set(value)}
              class={inputClass()}
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
            />
          </View>
          <View class="gap-1">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.host, "git-setup-branch")}
            </Text>
            <Input
              value={wtBranch()}
              placeholder="feature-wt"
              onChange={({ value }) => wtBranchEdit.set(value)}
              class={inputClass()}
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
            />
          </View>
          <View class="flex-row items-center justify-end gap-2 pt-1">
            <Button
              variant="ghost"
              size="sm"
              onPress={() => {
                if (props.requestedStep() === "worktree") {
                  props.onClearRequested();
                } else {
                  submitGitAction(
                    props.workspaceKey(),
                    { type: "dismissSetup", step: "worktree" },
                    props.host,
                  );
                }
              }}
            >
              <Text class={`${TYPE.secondary} text-muted-foreground`}>
                {tr(props.host, "git-setup-later")}
              </Text>
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={busy() || !wtPath().trim() || !wtBranch().trim()}
              onPress={() => {
                submitGitAction(
                  props.workspaceKey(),
                  {
                    type: "addWorktree",
                    path: wtPath().trim(),
                    branch: wtBranch().trim(),
                  },
                  props.host,
                );
              }}
            >
              <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
                {tr(props.host, "git-setup-create")}
              </Text>
            </Button>
          </View>
        </Card>
      </If>

      {/* Add remote card */}
      <If when={activeStep() === "remote"}>
        <Card surface="inset" class="p-3 gap-2.5">
          <View class="gap-1">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.host, "git-setup-remote-name")}
            </Text>
            <Input
              value={remoteName()}
              placeholder="origin"
              onChange={({ value }) => remoteName.set(value)}
              class={inputClass()}
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
            />
          </View>
          <View class="gap-1">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {tr(props.host, "git-setup-remote-url")}
            </Text>
            <Input
              value={remoteUrl()}
              placeholder="https://..."
              onChange={({ value }) => remoteUrl.set(value)}
              class={inputClass()}
              style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
            />
          </View>
          <View class="flex-row items-center justify-end gap-2 pt-1">
            <Button
              variant="ghost"
              size="sm"
              onPress={() => {
                if (props.requestedStep() === "remote") {
                  props.onClearRequested();
                } else {
                  submitGitAction(
                    props.workspaceKey(),
                    { type: "dismissSetup", step: "remote" },
                    props.host,
                  );
                }
              }}
            >
              <Text class={`${TYPE.secondary} text-muted-foreground`}>
                {tr(props.host, "git-setup-later")}
              </Text>
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={busy() || !remoteUrl().trim()}
              onPress={() => {
                submitGitAction(
                  props.workspaceKey(),
                  {
                    type: "addRemote",
                    name: remoteName().trim() || "origin",
                    url: remoteUrl().trim(),
                  },
                  props.host,
                );
              }}
            >
              <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
                {tr(props.host, "git-setup-add")}
              </Text>
            </Button>
          </View>
        </Card>
      </If>

      {/* Retry for tool / read failure */}
      <If
        when={
          props.snapshot().presence.kind === "toolMissing" ||
          props.snapshot().presence.kind === "toolTooOld" ||
          props.snapshot().presence.kind === "failed"
        }
      >
        <View class="flex-row justify-start">
          <Button
            variant="ghost"
            size="sm"
            onPress={() =>
              submitGitAction(props.workspaceKey(), { type: "probe" }, props.host)
            }
          >
            <Icon name="refresh-cw" size={ICON_SIZE.sm()} tintColor={token("icon")} />
            <Text class={`${TYPE.secondary} text-foreground`}>
              {tr(props.host, "git-setup-retry")}
            </Text>
          </Button>
        </View>
      </If>

      {/* Raw backend diagnostic detail */}
      <If when={Boolean(props.snapshot().diagnostic)}>
        <Card surface="inset" class="p-2.5 gap-1">
          <Text class={`${TYPE.caption} font-medium text-muted-foreground`}>
            {tr(props.host, "git-setup-details")}
          </Text>
          <Text class={`${TYPE.caption} text-muted-foreground`}>
            {props.snapshot().diagnostic}
          </Text>
        </Card>
      </If>
    </View>
  );
}
