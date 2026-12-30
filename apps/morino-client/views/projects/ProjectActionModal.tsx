import { Button, Dialog, isTouchCompact, TYPE } from "@morino/kit";
import { effect, signal, Text, View } from "nsh";
import { Input } from "nsh/base";
import { dispatch } from "@/host/actions";
import { closeProjectActionDialog, projectActionDialog, type ProjectActionDialog } from "@/state/dialogs";
import { t, uiInputStyle, uiTypeStyle, workspace } from "@/state";
import { validateRegistryName, validateWorkspaceName } from "./lifecycle";

const actionValue = signal("");
const actionError = signal("");
const submitting = signal(false);
const composing = signal(false);
let submitSeq = 0;

function actionTitle(action: ProjectActionDialog): string {
  if (!action) return "";
  switch (action.kind) {
    case "rename-project": return t("navigator-rename-project");
    case "rename-workspace": return t("navigator-rename-workspace");
    case "remove-project": return t("navigator-remove-project");
    case "create-workspace": return t("navigator-new-workspace");
  }
}

function actionDescription(action: ProjectActionDialog): string {
  if (!action) return "";
  if (action.kind === "remove-project") return t("navigator-remove-project");
  if (action.kind === "create-workspace") {
    const projectTitle = workspace().projects.find((project) => project.id === action.projectId)?.title;
    return projectTitle
      ? `${t("workspace-create-project")}: ${projectTitle}`
      : t("workspace-create-project");
  }
  return t("navigator-rename-new-name");
}

function failureMessage(action: NonNullable<ProjectActionDialog>): string {
  return action.kind === "rename-project" || action.kind === "rename-workspace"
    ? t("navigator-rename-unavailable")
    : t("navigator-status-error");
}

async function submitAction() {
  const action = projectActionDialog();
  if (!action || submitting()) return;
  if (action.kind === "remove-project") {
    const seq = ++submitSeq;
    submitting.set(true);
    actionError.set("");
    try {
      const ok = await dispatch({ type: "RemoveProject", projectId: action.projectId });
      if (seq !== submitSeq || projectActionDialog() !== action) return;
      if (ok) closeProjectActionDialog();
      else actionError.set(failureMessage(action));
    } finally {
      if (seq === submitSeq) submitting.set(false);
    }
    return;
  }
  const value = actionValue().trim();
  const validation = action.kind === "rename-workspace"
    ? validateWorkspaceName(workspace(), action.workspaceKey, value)
    : validateRegistryName(value);
  if (validation !== "ok") {
    actionError.set(
      validation === "duplicate"
        ? t("navigator-rename-duplicate")
        : validation === "empty"
          ? t("navigator-rename-empty")
          : validation === "unavailable"
            ? t("navigator-rename-unavailable")
            : t("navigator-rename-invalid"),
    );
    return;
  }
  const seq = ++submitSeq;
  submitting.set(true);
  actionError.set("");
  try {
    const ok = action.kind === "rename-project"
      ? await dispatch({ type: "RenameProject", projectId: action.projectId, title: value })
      : action.kind === "rename-workspace"
        ? await dispatch({ type: "RenameWorkspace", workspaceKey: action.workspaceKey, title: value })
        : await dispatch({ type: "CreateWorkspace", projectId: action.projectId, title: value });
    if (seq !== submitSeq || projectActionDialog() !== action) return;
    if (ok) closeProjectActionDialog();
    else actionError.set(failureMessage(action));
  } finally {
    if (seq === submitSeq) submitting.set(false);
  }
}

export function ProjectActionModal() {
  const action = () => projectActionDialog();
  effect(() => {
    const current = action();
    submitSeq += 1;
    queueMicrotask(() => {
      if (projectActionDialog() !== current) return;
      submitting.set(false);
      composing.set(false);
      if (!current) return;
      actionError.set("");
      actionValue.set(current.kind === "rename-project" || current.kind === "rename-workspace" ? current.title : "");
    });
  });
  return (
    <Dialog
      testID="project-action-dialog"
      occlusionReason="project-action"
      open={action() !== null}
      closeOnEscape={!composing() && !submitting()}
      onOpenChange={(next) => { if (!next && !submitting()) closeProjectActionDialog(); }}
      title={actionTitle(action())}
      description={actionDescription(action())}
      footer={
        <View class="flex-row gap-2">
          <Button
            testID="project-action-cancel"
            variant="secondary"
            size="sm"
            disabled={submitting()}
            label={t("common-cancel")}
            onPress={closeProjectActionDialog}
          />
          <Button
            testID="project-action-confirm"
            variant={action()?.kind === "remove-project" ? "destructive" : "primary"}
            size="sm"
            loading={submitting()}
            disabled={submitting()}
            label={action()?.kind === "remove-project" ? t("navigator-remove-project") : t("common-save")}
            onPress={() => void submitAction()}
          />
        </View>
      }
    >
      <View class="gap-2">
        <If when={action()?.kind !== "remove-project"}>
          <Input
            testID="project-action-input"
            autoFocus
            disabled={submitting()}
            value={actionValue()}
            placeholder={t("navigator-rename-new-name")}
            accessibilityLabel={t("navigator-rename-new-name")}
            onChange={({ value }) => {
              if (actionValue() !== value) actionValue.set(value);
              if (actionError()) actionError.set("");
            }}
            onCompositionChange={(event) => composing.set(event.composing)}
            onBlur={() => composing.set(false)}
            onSubmit={() => {
              if (!composing()) void submitAction();
            }}
            class={`${isTouchCompact() ? "h-11 rounded-[12px]" : "h-9 rounded-[10px]"} border border-input bg-composer px-3 ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
            style={uiInputStyle("bodySmall")}
          />
        </If>
        <If when={actionError().length > 0}>
          <Text testID="project-action-error" class={`${TYPE.small} text-destructive`} style={uiTypeStyle("small")}>
            {actionError()}
          </Text>
        </If>
      </View>
    </Dialog>
  );
}

