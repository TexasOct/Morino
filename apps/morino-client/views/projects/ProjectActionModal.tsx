import { Button, Dialog, TYPE } from "@morino/kit";
import { effect, signal, Text, View } from "nsh";
import { Input } from "nsh/base";
import { MorinoRuntime } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { closeProjectActionDialog, projectActionDialog, type ProjectActionDialog } from "@/shell/dialogs";
import { t, workspace } from "@/state";
import { validateRegistryName, validateWorkspaceName } from "./lifecycle";

const actionValue = signal("");
const actionError = signal("");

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
  if (action.kind === "create-workspace") return t("workspace-create-project");
  return t("navigator-rename-new-name");
}

function submitAction() {
  const action = projectActionDialog();
  if (!action) return;
  if (action.kind === "remove-project") {
    void dispatch({ type: "RemoveProject", projectId: action.projectId });
    closeProjectActionDialog();
    return;
  }
  const value = actionValue();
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
  if (action.kind === "rename-project") {
    void dispatch({ type: "RenameProject", projectId: action.projectId, title: value });
  } else if (action.kind === "rename-workspace") {
    void dispatch({ type: "RenameWorkspace", workspaceKey: action.workspaceKey, title: value });
  } else {
    void dispatch({ type: "CreateWorkspace", projectId: action.projectId, title: value });
  }
  closeProjectActionDialog();
}

export function ProjectActionModal() {
  const action = () => projectActionDialog();
  effect(() => {
    const current = action();
    if (!current) return;
    queueMicrotask(() => {
      actionError.set("");
      actionValue.set(current.kind === "rename-project" || current.kind === "rename-workspace" ? current.title : "");
    });
  });
  return (
    <Dialog
      testID="project-action-dialog"
      occlusionReason="project-action"
      open={action() !== null}
      onOpenChange={(next) => { if (!next) closeProjectActionDialog(); }}
      title={actionTitle(action())}
      description={actionDescription(action())}
      footer={
        <View class="flex-row gap-2">
          <Button
            testID="project-action-cancel"
            variant="secondary"
            size="sm"
            label={t("navigator-cancel")}
            onPress={closeProjectActionDialog}
          />
          <Button
            testID="project-action-confirm"
            variant={action()?.kind === "remove-project" ? "destructive" : "primary"}
            size="sm"
            label={action()?.kind === "remove-project" ? t("navigator-remove-project") : t("navigator-save")}
            onPress={submitAction}
          />
        </View>
      }
    >
      <View class="gap-2">
        <If when={action()?.kind !== "remove-project"}>
          <Input
            testID="project-action-input"
            value={actionValue()}
            placeholder={t("navigator-rename-new-name")}
            accessibilityLabel={t("navigator-rename-new-name")}
            onChange={({ value }) => {
              if (actionValue() !== value) actionValue.set(value);
              if (actionError()) actionError.set("");
            }}
            class={`h-8 rounded-[8px] border border-input bg-composer px-2.5 ${TYPE.bodySmall} text-foreground`}
          />
        </If>
        <If when={actionError().length > 0}>
          <Text testID="project-action-error" class={`${TYPE.small} text-destructive`}>{actionError()}</Text>
        </If>
      </View>
    </Dialog>
  );
}

