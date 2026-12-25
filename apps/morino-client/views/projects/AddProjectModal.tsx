import { Button, Dialog, Icon, TYPE } from "@morino/kit";
import { computed, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { MorinoRuntime } from "morino-client/native";
import { addProjectDialogOpen, closeAddProjectDialog, closeArchivesDialog } from "@/shell/dialogs";
import { t, workspace } from "@/state";
import { deriveRepoFolder, expandPreviewPath, resolveTypedPath } from "./lifecycle";

const addPath = signal("");
const addParent = signal("");
const addName = signal("");
const addUrl = signal("");
const addError = signal("");
const addMode = signal<"existing" | "clone" | "new-folder">("existing");
const actionValue = signal("");

function resetAddProjectDialog() {
  addPath.set("");
  addParent.set("");
  addName.set("");
  addUrl.set("");
  addError.set("");
  addMode.set("existing");
}

function closeAll() {
  closeAddProjectDialog();
  closeArchivesDialog();
  resetAddProjectDialog();
}

const addBusy = signal(false);

function submitAddProject() {
  if (addBusy()) return;
  if (addMode() === "existing") {
    const path = resolveTypedPath(addPath(), null) ?? addPath().trim();
    if (!path) {
      addError.set(t("add-project-search-placeholder"));
      return;
    }
    const added = MorinoRuntime.addProject(path);
    if (!added) {
      addError.set(workspace().connected ? t("add-project-browse-unsupported") : t("shell-not-connected"));
      return;
    }
    closeAddProjectDialog();
    resetAddProjectDialog();
    return;
  }
  if (addMode() === "clone") {
    const url = addUrl().trim();
    const folder = addName().trim() || deriveRepoFolder(url) || "";
    const parent = resolveTypedPath(addParent(), null) ?? addParent().trim();
    if (!url || !folder || !parent) {
      addError.set(t("add-project-search-placeholder"));
      return;
    }
    addBusy.set(true);
    addError.set("");
    void MorinoRuntime.cloneProjectRepository(url, parent, folder)
      .then((added) => {
        if (!added) {
          addError.set(workspace().connected ? t("navigator-status-error") : t("shell-not-connected"));
          return;
        }
        closeAddProjectDialog();
        resetAddProjectDialog();
      })
      .finally(() => addBusy.set(false));
    return;
  }
  const parent = resolveTypedPath(addParent(), null) ?? addParent().trim();
  const name = addName().trim();
  if (!parent || !name) {
    addError.set(t("add-project-search-placeholder"));
    return;
  }
  addBusy.set(true);
  addError.set("");
  void MorinoRuntime.createProjectFolder(parent, name)
    .then((added) => {
      if (!added) {
        addError.set(workspace().connected ? t("navigator-status-error") : t("shell-not-connected"));
        return;
      }
      closeAddProjectDialog();
      resetAddProjectDialog();
    })
    .finally(() => addBusy.set(false));
}

function AddProjectModalBody() {
  const hostLabel = computed(() => {
    const hosts = workspace().hosts ?? [];
    return hosts.find((host) => host.connected)?.label ?? hosts[0]?.label ?? "";
  });
  const preview = computed(() => {
    if (addMode() === "existing") return resolveTypedPath(addPath(), null) ?? "";
    const parent = resolveTypedPath(addParent(), null) ?? addParent().trim();
    const name = addMode() === "clone" && !addName().trim()
      ? (deriveRepoFolder(addUrl()) ?? "")
      : addName().trim();
    return expandPreviewPath(parent, name);
  });
  const tab = (mode: "existing" | "clone" | "new-folder", key: string, testID: string) => (
    <Button
      testID={testID}
      variant={addMode() === mode ? "primary" : "ghost"}
      size="sm"
      label={t(key)}
      onPress={() => {
        addMode.set(mode);
        addError.set("");
      }}
    />
  );
  return (
    <View class="gap-3">
      <If when={hostLabel().length > 0}>
        <Text class={`${TYPE.workspaceMetadata} text-muted-foreground`}>{hostLabel()}</Text>
      </If>
      <View class="flex-row gap-1.5">
        {tab("existing", "add-project-tab-existing", "add-project-tab-existing")}
        {tab("clone", "add-project-tab-clone", "add-project-tab-clone")}
        {tab("new-folder", "add-project-tab-new-folder", "add-project-tab-new-folder")}
      </View>
      <If when={addMode() === "existing"}>
        <Input
          testID="add-project-path"
          value={addPath()}
          placeholder={t("add-project-search-placeholder")}
          accessibilityLabel={t("add-project-search-placeholder")}
          onChange={({ value }) => {
            if (addPath() !== value) addPath.set(value);
            if (addError()) addError.set("");
          }}
          class={`h-8 rounded-[8px] border border-input bg-composer px-2.5 ${TYPE.bodySmall} text-foreground`}
        />
      </If>
      <If when={addMode() === "clone"}>
        <View class="gap-2">
          <Input
            testID="add-project-clone-url"
            value={addUrl()}
            placeholder="git@host:repo.git"
            accessibilityLabel={t("add-project-clone-and-open")}
            onChange={({ value }) => addUrl.set(value)}
            class={`h-8 rounded-[8px] border border-input bg-composer px-2.5 ${TYPE.bodySmall} text-foreground`}
          />
          <Input
            testID="add-project-parent"
            value={addParent()}
            placeholder={t("add-project-parent-folder")}
            accessibilityLabel={t("add-project-parent-folder")}
            onChange={({ value }) => addParent.set(value)}
            class={`h-8 rounded-[8px] border border-input bg-composer px-2.5 ${TYPE.bodySmall} text-foreground`}
          />
          <Input
            testID="add-project-folder-name"
            value={addName()}
            placeholder={deriveRepoFolder(addUrl()) ?? t("add-project-folder-name-placeholder")}
            accessibilityLabel={t("add-project-folder-name-placeholder")}
            onChange={({ value }) => addName.set(value)}
            class={`h-8 rounded-[8px] border border-input bg-composer px-2.5 ${TYPE.bodySmall} text-foreground`}
          />
        </View>
      </If>
      <If when={addMode() === "new-folder"}>
        <View class="gap-2">
          <Input
            testID="add-project-parent"
            value={addParent()}
            placeholder={t("add-project-parent-folder")}
            accessibilityLabel={t("add-project-parent-folder")}
            onChange={({ value }) => addParent.set(value)}
            class={`h-8 rounded-[8px] border border-input bg-composer px-2.5 ${TYPE.bodySmall} text-foreground`}
          />
          <Input
            testID="add-project-folder-name"
            value={addName()}
            placeholder={t("add-project-folder-name-placeholder")}
            accessibilityLabel={t("add-project-folder-name-placeholder")}
            onChange={({ value }) => addName.set(value)}
            class={`h-8 rounded-[8px] border border-input bg-composer px-2.5 ${TYPE.bodySmall} text-foreground`}
          />
          <Text class={`${TYPE.secondary} text-muted-foreground`}>{preview()}</Text>
        </View>
      </If>
      <If when={addMode() === "clone" && preview().length > 0}>
        <Text class={`${TYPE.secondary} text-muted-foreground`}>{preview()}</Text>
      </If>
      <If when={addError().length > 0}>
        <Text testID="add-project-error" class={`${TYPE.small} text-destructive`}>{addError()}</Text>
      </If>
    </View>
  );
}


export function AddProjectModal() {
  const close = () => {
    closeAddProjectDialog();
    resetAddProjectDialog();
  };
  return (
    <Dialog
      testID="add-project-dialog"
      occlusionReason="add-project"
      open={addProjectDialogOpen()}
      onOpenChange={(next) => { if (!next) close(); }}
      title={t("navigator-add-project")}
      description={t("navigator-add-project-folder")}
      footer={
        <View class="flex-row gap-2">
          <Button
            testID="add-project-cancel"
            variant="secondary"
            size="sm"
            label={t("navigator-cancel")}
            onPress={close}
          />
          <Button
            testID="add-project-submit"
            variant="primary"
            size="sm"
            label={t("add-project-open")}
            onPress={submitAddProject}
          />
        </View>
      }
    >
      <AddProjectModalBody />
    </Dialog>
  );
}
