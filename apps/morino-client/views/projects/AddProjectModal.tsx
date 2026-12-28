import { Button, Dialog, GLASS_CLASS, glassLiftedShadow, glassShadow, Icon, ICON_SIZE, isTouchCompact, MOTION_CLASS, Spinner, TYPE, asIconName } from "@morino/kit";
import { cleanup, colorScheme, computed, effect, platform, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input, Menu, MenuItem } from "nsh/base";
import { MorinoRuntime, type HostSummary } from "morino-client/native";
import { resolveHostDotColor } from "@/hosts/model";
import { isLocalHost } from "@/shell/sidebar/model";
import {
  addProjectDialogOpen,
  addProjectHostKey,
  closeAddProjectDialog,
  closeArchivesDialog,
} from "@/shell/dialogs";
import { getHostFilter, t, uiInputStyle, uiTypeStyle, workspace } from "@/state";
import { animateDisclosure } from "@/surface/motion";
import { deriveRepoFolder, expandPreviewPath, resolveTypedPath } from "./lifecycle";

interface BrowseDirectoryEntry {
  path: string;
  displayPath: string;
  name: string;
  isGitRepo: boolean;
}

interface BrowsePayload {
  ok: boolean;
  homeDir?: string;
  defaultParentDir?: string;
  error?: string;
  entries?: BrowseDirectoryEntry[];
}

const BROWSE_DEBOUNCE_MS = 120;

const addPath = signal("");
const addParent = signal("");
const addName = signal("");
const addUrl = signal("");
const addError = signal("");
const addMode = signal<"existing" | "clone" | "new-folder">("existing");
const selectedHostKey = signal<string | null>(null);
const addBusy = signal(false);

const browseEntries = signal<BrowseDirectoryEntry[]>([]);
const browseLoading = signal(false);
const browseError = signal<string | null>(null);
const browseUnsupported = signal(false);
const selectedIdx = signal(0);
const homeDir = signal<string | null>(null);
const defaultParentDir = signal("");
const pathComposing = signal(false);

let browseTimer: ReturnType<typeof setTimeout> | null = null;
let browseSeq = 0;

function clearBrowseTimer() {
  if (browseTimer !== null) {
    clearTimeout(browseTimer);
    browseTimer = null;
  }
}

function resetBrowseState() {
  clearBrowseTimer();
  browseSeq += 1;
  browseEntries.set([]);
  browseLoading.set(false);
  browseError.set(null);
  browseUnsupported.set(false);
  selectedIdx.set(0);
  homeDir.set(null);
  defaultParentDir.set("");
}

function resetAddProjectDialog() {
  addPath.set("");
  addParent.set("");
  addName.set("");
  addUrl.set("");
  addError.set("");
  addMode.set("existing");
  selectedHostKey.set(null);
  pathComposing.set(false);
  resetBrowseState();
}

function hostIndexOf(hosts: readonly HostSummary[], key: string): number {
  const index = hosts.findIndex((host) => host.key === key);
  if (index < 0) return 0;
  const host = hosts[index] as HostSummary & { hostIndex?: number };
  return typeof host.hostIndex === "number" ? host.hostIndex : index;
}

function resolveInitialHostKey(): string | null {
  const hosts = workspace().hosts ?? [];
  const preferred = addProjectHostKey();
  if (preferred && hosts.some((h) => h.key === preferred && h.connected)) {
    return preferred;
  }
  const filter = getHostFilter();
  if (filter && hosts.some((h) => h.key === filter && h.connected)) {
    return filter;
  }
  return hosts.find((h) => h.connected)?.key ?? hosts[0]?.key ?? null;
}

function effectiveHostKey(): string | null {
  const hosts = workspace().hosts ?? [];
  const chosen = selectedHostKey();
  if (chosen && hosts.some((h) => h.key === chosen)) return chosen;
  return hosts.find((h) => h.connected)?.key ?? hosts[0]?.key ?? null;
}

function activeHostIsLocal(): boolean {
  const key = effectiveHostKey();
  if (!key) return false;
  return isLocalHost(workspace(), key);
}

function parseBrowsePayload(raw: string): BrowsePayload {
  try {
    const parsed = JSON.parse(raw) as BrowsePayload;
    if (!parsed || typeof parsed !== "object") return { ok: false, entries: [] };
    return parsed;
  } catch {
    return { ok: false, entries: [] };
  }
}

function requestBrowse(query: string, delayMs = BROWSE_DEBOUNCE_MS) {
  clearBrowseTimer();
  const hostKey = effectiveHostKey();
  const seq = ++browseSeq;
  const run = () => {
    browseTimer = null;
    if (!addProjectDialogOpen() || seq !== browseSeq) return;
    const host = (workspace().hosts ?? []).find((h) => h.key === hostKey);
    if (host && !host.connected) {
      browseLoading.set(false);
      browseEntries.set([]);
      browseError.set(null);
      return;
    }
    browseLoading.set(true);
    browseError.set(null);
    void MorinoRuntime.browseHostDirectories(query, 30, hostKey)
      .then((raw) => {
        if (!addProjectDialogOpen() || seq !== browseSeq) return;
        const payload = parseBrowsePayload(raw);
        if (payload.ok) {
          browseUnsupported.set(false);
          browseError.set(null);
          if (typeof payload.homeDir === "string" && payload.homeDir.length > 0) {
            homeDir.set(payload.homeDir);
          }
          if (typeof payload.defaultParentDir === "string" && payload.defaultParentDir.length > 0) {
            defaultParentDir.set(payload.defaultParentDir);
            if (!addParent().trim()) addParent.set(payload.defaultParentDir);
          }
          browseEntries.set(Array.isArray(payload.entries) ? payload.entries : []);
          selectedIdx.set(0);
          return;
        }
        browseEntries.set([]);
        const err = (payload.error ?? "").toLowerCase();
        if (err.includes("unsupported") || err.includes("does not serve")) {
          browseUnsupported.set(true);
          browseError.set(t("add-project-browse-unsupported"));
        } else if (err.includes("not connected") || err.includes("offline")) {
          browseError.set(null);
        } else if (payload.error) {
          browseError.set(payload.error);
        } else {
          browseError.set(null);
        }
      })
      .catch(() => {
        if (!addProjectDialogOpen() || seq !== browseSeq) return;
        browseEntries.set([]);
        browseError.set(null);
      })
      .finally(() => {
        if (seq === browseSeq) browseLoading.set(false);
      });
  };
  if (delayMs <= 0) {
    run();
  } else {
    browseTimer = setTimeout(run, delayMs);
  }
}

function registerPathAndClose(path: string, hostKey: string | null) {
  const added = MorinoRuntime.addProject(path, hostKey);
  if (!added) {
    addError.set(workspace().connected ? t("add-project-browse-unsupported") : t("shell-not-connected"));
    return false;
  }
  closeAddProjectDialog();
  resetAddProjectDialog();
  return true;
}

function drillIntoEntry(entry: BrowseDirectoryEntry) {
  const base = entry.displayPath.replace(/\/+$/, "");
  const next = base.length === 0 ? "/" : `${base}/`;
  addPath.set(next);
  addError.set("");
  requestBrowse(next, 0);
}

function pickProjectFolder() {
  if (addBusy()) return;
  const hostKey = effectiveHostKey();
  void MorinoRuntime.pickLocalFolder(
    t("navigator-add-project-folder"),
    t("navigator-add-project"),
  ).then((picked) => {
    if (!picked || !addProjectDialogOpen()) return;
    registerPathAndClose(picked, hostKey);
  });
}

function pickParentFolder() {
  if (addBusy()) return;
  void MorinoRuntime.pickLocalFolder(
    t("add-project-parent-folder"),
    t("add-project-browse"),
  ).then((picked) => {
    if (!picked || !addProjectDialogOpen()) return;
    addParent.set(picked);
    addError.set("");
  });
}

function submitAddProject() {
  if (addBusy() || pathComposing()) return;
  const hostKey = effectiveHostKey();
  if (addMode() === "existing") {
    const entries = browseEntries();
    const highlighted = entries[selectedIdx()];
    const typed = resolveTypedPath(addPath(), homeDir()) ?? addPath().trim();
    const path = highlighted?.path ?? typed;
    if (!path) {
      addError.set(t("add-project-search-placeholder"));
      return;
    }
    registerPathAndClose(path, hostKey);
    return;
  }
  if (addMode() === "clone") {
    const url = addUrl().trim();
    const folder = addName().trim() || deriveRepoFolder(url) || "";
    const parent = resolveTypedPath(addParent(), homeDir()) ?? addParent().trim();
    if (!url || !folder || !parent) {
      addError.set(t("add-project-search-placeholder"));
      return;
    }
    addBusy.set(true);
    addError.set("");
    void MorinoRuntime.cloneProjectRepository(url, parent, folder, hostKey)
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
  const parent = resolveTypedPath(addParent(), homeDir()) ?? addParent().trim();
  const name = addName().trim();
  if (!parent || !name) {
    addError.set(t("add-project-search-placeholder"));
    return;
  }
  addBusy.set(true);
  addError.set("");
  void MorinoRuntime.createProjectFolder(parent, name, hostKey)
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

function Keycap(props: { label?: string; icon?: "corner-down-left" }) {
  return (
    <View class="min-w-[20px] h-[18px] px-1.5 items-center justify-center rounded-[5px] border border-border/50 bg-foreground/7 flex-none">
      <If
        when={Boolean(props.icon)}
        else={
          <Text
            class={`${TYPE.caption} text-muted-foreground`}
            style={uiTypeStyle("caption", { fontWeight: 500 })}
          >
            {props.label ?? ""}
          </Text>
        }
      >
        <Icon name={asIconName(props.icon)} size={10} tintColor={token("icon")} />
      </If>
    </View>
  );
}

function AddProjectHostPicker() {
  const hosts = () => workspace().hosts ?? [];
  const activeHost = computed(() => {
    const list = hosts();
    const key = effectiveHostKey();
    return list.find((h) => h.key === key) ?? list[0] ?? null;
  });
  const activeLabel = () => activeHost()?.hostname || activeHost()?.label || "";
  const activeIdx = () => {
    const host = activeHost();
    return host ? hostIndexOf(hosts(), host.key) : 0;
  };
  const hostSubtitle = (host: HostSummary) => {
    if (isLocalHost(workspace(), host.key)) return t("add-project-host-local");
    return host.endpointAddress || t("navigator-host-remote");
  };
  const compact = () => isTouchCompact();
  return (
    <If when={hosts().length > 0}>
      <If
        when={hosts().length > 1}
        else={
          <View
            testID="add-project-host-picker"
            class={`${compact() ? "h-9 px-3" : "h-7 px-2.5"} max-w-[176px] flex-row items-center gap-1.5 rounded-full border border-border/55 bg-inset/80`}
          >
            <View
              class="flex-none rounded-full"
              style={{
                width: 6,
                height: 6,
                backgroundColor: resolveHostDotColor(activeHost()?.color, activeIdx(), colorScheme() === "dark"),
                opacity: activeHost()?.connected ? 1 : 0.45,
              }}
            />
            <Text
              class={`${TYPE.workspaceMetadata} font-medium text-foreground`}
              style={uiTypeStyle("workspaceMetadata", { fontWeight: 500, numberOfLines: 1 })}
            >
              {activeLabel()}
            </Text>
          </View>
        }
      >
        <Menu
          placement="bottom"
          align="end"
          offset={4}
          trigger={
            <View
              testID="add-project-host-picker"
              accessibilityLabel={t("navigator-host-menu-title")}
              hitSlop={compact() ? { top: 4, bottom: 4, left: 4, right: 4 } : undefined}
              class={`${compact() ? "h-9 px-3" : "h-7 px-2.5"} max-w-[176px] flex-row items-center gap-1.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
              style={{ boxShadow: glassShadow() }}
            >
              <View
                class="flex-none rounded-full"
                style={{
                  width: 6,
                  height: 6,
                  backgroundColor: resolveHostDotColor(activeHost()?.color, activeIdx(), colorScheme() === "dark"),
                  opacity: activeHost()?.connected ? 1 : 0.45,
                }}
              />
              <Text
                class={`min-w-0 flex-1 truncate ${TYPE.workspaceMetadata} font-medium text-foreground`}
                style={uiTypeStyle("workspaceMetadata", { fontWeight: 500, numberOfLines: 1 })}
              >
                {activeLabel()}
              </Text>
              <Icon name="chevron-down" size={11} tintColor={token("icon")} />
            </View>
          }
          popupClass={`min-w-[220px] max-w-[290px] rounded-[12px] border border-border/70 bg-popover p-[5px] gap-[2px] shadow-lg ${MOTION_CLASS.menuPopup}`}
          popupStartingClass={MOTION_CLASS.menuStartingDown}
          popupEndingClass={MOTION_CLASS.menuEndingDown}
        >
          <Each of={hosts()} key={(host) => host.key}>
            {(host) => {
              const selected = () => effectiveHostKey() === host().key;
              const idx = () => hostIndexOf(hosts(), host().key);
              return (
                <MenuItem
                  testID={`add-project-host-item-${host().key}`}
                  disabled={!host().connected}
                  checked={selected()}
                  onSelect={() => {
                    if (!host().connected || effectiveHostKey() === host().key) return;
                    selectedHostKey.set(host().key);
                    addError.set("");
                    addParent.set("");
                    resetBrowseState();
                    requestBrowse(addPath(), 0);
                  }}
                  class={`flex-row items-center gap-2.5 rounded-[8px] px-2.5 py-2 ${MOTION_CLASS.row} ${
                    selected() ? "bg-selected-row shadow-sm" : "hover:bg-foreground/8 focus:bg-foreground/8"
                  }`}
                >
                  <View
                    class="flex-none rounded-full"
                    style={{
                      width: 7,
                      height: 7,
                      backgroundColor: resolveHostDotColor(host().color, idx(), colorScheme() === "dark"),
                      opacity: host().connected ? 1 : 0.45,
                    }}
                  />
                  <View class="flex-1 min-w-0 flex-col gap-[1px]">
                    <Text
                      class={`truncate ${TYPE.menu} ${selected() ? "text-foreground" : "text-popover-foreground/90"}`}
                      style={uiTypeStyle("menu", { fontWeight: selected() ? 550 : undefined, numberOfLines: 1 })}
                    >
                      {host().hostname || host().label}
                    </Text>
                    <Text
                      class={`truncate ${TYPE.workspaceMetadata} text-muted-foreground`}
                      style={uiTypeStyle("workspaceMetadata", { numberOfLines: 1 })}
                    >
                      {hostSubtitle(host())}
                    </Text>
                  </View>
                </MenuItem>
              );
            }}
          </Each>
        </Menu>
      </If>
    </If>
  );
}

function AddProjectModalBody() {
  const preview = computed(() => {
    if (addMode() === "existing") return resolveTypedPath(addPath(), homeDir()) ?? "";
    const parent = resolveTypedPath(addParent(), homeDir()) ?? addParent().trim();
    const name = addMode() === "clone" && !addName().trim()
      ? (deriveRepoFolder(addUrl()) ?? "")
      : addName().trim();
    return expandPreviewPath(parent, name);
  });
  const localHost = () => activeHostIsLocal();
  const tab = (
    mode: "existing" | "clone" | "new-folder",
    icon: "folder" | "git-branch" | "folder-plus",
    key: string,
    testID: string,
  ) => {
    const active = () => addMode() === mode;
    return (
      <BaseButton
        testID={testID}
        selected={active()}
        disabled={addBusy()}
        onPress={() => {
          animateDisclosure();
          addMode.set(mode);
          addError.set("");
        }}
        class={`flex-1 h-7 flex-row items-center justify-center gap-1.5 rounded-full px-2.5 ${MOTION_CLASS.button} ${
          active() ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"
        }`}
        style={{ boxShadow: active() ? glassLiftedShadow() : undefined }}
      >
        <Icon
          name={icon}
          size={13}
          tintColor={token(active() ? "icon-active" : "icon")}
        />
        <Text
          class={`${TYPE.secondary} ${active() ? "font-medium text-foreground" : "text-muted-foreground"}`}
          style={uiTypeStyle("secondary", { fontWeight: active() ? 500 : undefined })}
        >
          {t(key)}
        </Text>
      </BaseButton>
    );
  };
  const onPathKeyDown = (e: { key: string; preventDefault?: () => void }) => {
    if (pathComposing() || addBusy()) return;
    const entries = browseEntries();
    if (e.key === "ArrowDown") {
      e.preventDefault?.();
      if (entries.length > 0) selectedIdx.set(Math.min(entries.length - 1, selectedIdx() + 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault?.();
      selectedIdx.set(Math.max(0, selectedIdx() - 1));
    } else if (e.key === "Tab") {
      const target = entries[selectedIdx()];
      if (target) {
        e.preventDefault?.();
        drillIntoEntry(target);
      }
    } else if (e.key === "Enter") {
      e.preventDefault?.();
      submitAddProject();
    }
  };
  return (
    <View class="gap-3">
      <View
        class={`flex-row p-[3px] gap-[2px] ${GLASS_CLASS.track}`}
        style={{ boxShadow: glassShadow() }}
      >
        {tab("existing", "folder", "add-project-tab-existing", "add-project-tab-existing")}
        {tab("clone", "git-branch", "add-project-tab-clone", "add-project-tab-clone")}
        {tab("new-folder", "folder-plus", "add-project-tab-new-folder", "add-project-tab-new-folder")}
      </View>

      <If when={addMode() === "existing"}>
        <View class="gap-2.5">
          <View class="flex-row items-center gap-2">
            <View class={`flex-1 min-w-0 ${isTouchCompact() ? "h-11" : "h-9"} flex-row items-center gap-2 rounded-full border border-input bg-composer px-3 focus-within:border-foreground/30`}>
              <Icon name="search" size={14} tintColor={token("icon")} />
              <Input
                testID="add-project-path"
                value={addPath()}
                placeholder={t("add-project-search-placeholder")}
                accessibilityLabel={t("add-project-search-placeholder")}
                onCompositionChange={(event) => pathComposing.set(event.composing)}
                onKeyDown={onPathKeyDown}
                onChange={({ value }) => {
                  if (addPath() !== value) {
                    addPath.set(value);
                    if (addError()) addError.set("");
                    requestBrowse(value, BROWSE_DEBOUNCE_MS);
                  }
                }}
                class={`flex-1 min-w-0 h-full bg-transparent ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
                style={uiInputStyle("bodySmall")}
              />
              <If when={addPath().length > 0}>
                <BaseButton
                  accessibilityLabel={t("navigator-search-clear")}
                  onPress={() => {
                    addPath.set("");
                    addError.set("");
                    requestBrowse("", 0);
                  }}
                  class="h-5 w-5 items-center justify-center rounded-full hover:bg-foreground/10 flex-none"
                >
                  <Icon name="close" size={11} tintColor={token("icon")} />
                </BaseButton>
              </If>
            </View>
            <If when={platform.desktop && localHost()}>
              <BaseButton
                testID="add-project-browse"
                disabled={addBusy()}
                onPress={pickProjectFolder}
                class={`h-9 flex-none flex-row items-center gap-1.5 rounded-full border border-border/60 bg-secondary px-3.5 hover:bg-hover ${MOTION_CLASS.button}`}
              >
                <Icon name="folder-open" size={14} tintColor={token("icon-active")} />
                <Text class={`${TYPE.small} font-medium text-foreground`} style={uiTypeStyle("small", { fontWeight: 500 })}>
                  {t("add-project-browse")}
                </Text>
              </BaseButton>
            </If>
          </View>

          <View
            testID="add-project-dir-list"
            class={`${isTouchCompact() ? "h-[260px]" : "h-[340px]"} rounded-[12px] bg-inset/65 overflow-hidden`}
          >
            <If
              when={browseLoading() && browseEntries().length === 0}
              else={
                <If
                  when={browseError() !== null}
                  else={
                    <If
                      when={browseEntries().length > 0}
                      else={
                        <View class="flex-1 items-center justify-center gap-1.5 px-6">
                          <Icon
                            name={browseUnsupported() ? "alert-circle" : "folder"}
                            size={18}
                            tintColor={token("icon")}
                          />
                          <Text
                            class={`${TYPE.small} text-muted-foreground text-center`}
                            style={uiTypeStyle("small")}
                          >
                            {addPath().trim().endsWith("/")
                              ? t("add-project-no-subfolders")
                              : t("add-project-no-folders")}
                          </Text>
                        </View>
                      }
                    >
                      <Scroll class="flex-1 min-h-0" contentClass="flex-col p-1 gap-0.5" scrollbar={false}>
                        <Each of={browseEntries()} key={(entry) => entry.path}>
                          {(entry, idx) => {
                            const selected = () => selectedIdx() === idx();
                            return (
                              <View
                                class={`flex-row items-center gap-1 rounded-[8px] ${MOTION_CLASS.row} ${
                                  selected() ? "bg-selected-row shadow-sm" : "hover:bg-foreground/6"
                                }`}
                              >
                                <BaseButton
                                  testID={`add-project-dir-${idx()}`}
                                  disabled={addBusy()}
                                  onPress={() => {
                                    selectedIdx.set(idx());
                                    registerPathAndClose(entry().path, effectiveHostKey());
                                  }}
                                  class={`flex-1 min-w-0 flex-row items-center gap-2.5 pl-2.5 pr-1 ${isTouchCompact() ? "min-h-[52px] py-2.5" : "py-2"}`}
                                >
                                  <View class="w-[20px] h-[20px] items-center justify-center flex-none">
                                    <Icon
                                      name={entry().isGitRepo ? "git-branch" : "folder"}
                                      size={ICON_SIZE.md()}
                                      tintColor={token(entry().isGitRepo ? "icon-active" : "icon")}
                                    />
                                  </View>
                                  <View class="flex-1 min-w-0 flex-col gap-[1px]">
                                    <Text
                                      class={`truncate ${TYPE.bodySmall} text-foreground`}
                                      style={uiTypeStyle("bodySmall", { fontWeight: selected() ? 550 : 450, numberOfLines: 1 })}
                                    >
                                      {entry().name}
                                    </Text>
                                    <Text
                                      class={`truncate ${TYPE.workspaceMetadata} text-muted-foreground`}
                                      style={uiTypeStyle("workspaceMetadata", { numberOfLines: 1 })}
                                    >
                                      {entry().displayPath}
                                    </Text>
                                  </View>
                                  <If when={selected()}>
                                    <Keycap icon="corner-down-left" />
                                  </If>
                                </BaseButton>
                                <BaseButton
                                  testID={`add-project-dir-enter-${idx()}`}
                                  accessibilityLabel={t("add-project-hint-enter-dir")}
                                  disabled={addBusy()}
                                  onPress={() => drillIntoEntry(entry())}
                                  class="h-7 w-7 mr-1 flex-none items-center justify-center rounded-full hover:bg-foreground/10"
                                >
                                  <Icon name="chevron-right" size={13} tintColor={token("icon")} />
                                </BaseButton>
                              </View>
                            );
                          }}
                        </Each>
                      </Scroll>
                    </If>
                  }
                >
                  <View class="flex-1 items-center justify-center gap-2 px-6">
                    <Icon name="alert-circle" size={18} tintColor={token("icon")} />
                    <Text class={`${TYPE.small} text-muted-foreground text-center`} style={uiTypeStyle("small")}>
                      {browseError() ?? ""}
                    </Text>
                  </View>
                </If>
              }
            >
              <View class="flex-1 items-center justify-center gap-2 px-6">
                <Spinner size={18} tintColor={token("icon")} />
                <Text class={`${TYPE.small} text-muted-foreground`} style={uiTypeStyle("small")}>
                  {t("add-project-loading-folders")}
                </Text>
              </View>
            </If>
          </View>
        </View>
      </If>

      <If when={addMode() === "clone"}>
        <View class="gap-2.5">
          <View class="gap-1">
            <Text class={`${TYPE.secondary} text-muted-foreground`} style={uiTypeStyle("secondary")}>
              {t("add-project-clone-url")}
            </Text>
            <Input
              testID="add-project-clone-url"
              value={addUrl()}
              placeholder={t("add-project-clone-url-placeholder")}
              accessibilityLabel={t("add-project-clone-url")}
              onChange={({ value }) => addUrl.set(value)}
              class={`${isTouchCompact() ? "h-11 rounded-[12px]" : "h-9 rounded-[10px]"} border border-input bg-composer px-3 ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
              style={uiInputStyle("bodySmall")}
            />
          </View>
          <View class="gap-1">
            <Text class={`${TYPE.secondary} text-muted-foreground`} style={uiTypeStyle("secondary")}>
              {t("add-project-parent-folder")}
            </Text>
            <View class="flex-row items-center gap-2">
              <Input
                testID="add-project-parent"
                value={addParent()}
                placeholder={t("add-project-parent-folder")}
                accessibilityLabel={t("add-project-parent-folder")}
                onChange={({ value }) => addParent.set(value)}
                class={`flex-1 min-w-0 ${isTouchCompact() ? "h-11 rounded-[12px]" : "h-9 rounded-[10px]"} border border-input bg-composer px-3 ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
                style={uiInputStyle("bodySmall")}
              />
              <If when={platform.desktop && localHost()}>
                <BaseButton
                  testID="add-project-browse-parent"
                  disabled={addBusy()}
                  onPress={pickParentFolder}
                  class={`h-9 flex-none flex-row items-center gap-1.5 rounded-full border border-border/60 bg-secondary px-3 hover:bg-hover ${MOTION_CLASS.button}`}
                >
                  <Icon name="folder-open" size={14} tintColor={token("icon-active")} />
                  <Text class={`${TYPE.small} font-medium text-foreground`} style={uiTypeStyle("small", { fontWeight: 500 })}>
                    {t("add-project-browse")}
                  </Text>
                </BaseButton>
              </If>
            </View>
          </View>
          <View class="gap-1">
            <Text class={`${TYPE.secondary} text-muted-foreground`} style={uiTypeStyle("secondary")}>
              {t("add-project-folder-name-optional")}
            </Text>
            <Input
              testID="add-project-folder-name"
              value={addName()}
              placeholder={deriveRepoFolder(addUrl()) ?? t("add-project-folder-name-placeholder")}
              accessibilityLabel={t("add-project-folder-name-optional")}
              onChange={({ value }) => addName.set(value)}
              class={`${isTouchCompact() ? "h-11 rounded-[12px]" : "h-9 rounded-[10px]"} border border-input bg-composer px-3 ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
              style={uiInputStyle("bodySmall")}
            />
          </View>
        </View>
      </If>

      <If when={addMode() === "new-folder"}>
        <View class="gap-2.5">
          <View class="gap-1">
            <Text class={`${TYPE.secondary} text-muted-foreground`} style={uiTypeStyle("secondary")}>
              {t("add-project-parent-folder")}
            </Text>
            <View class="flex-row items-center gap-2">
              <Input
                testID="add-project-parent"
                value={addParent()}
                placeholder={t("add-project-parent-folder")}
                accessibilityLabel={t("add-project-parent-folder")}
                onChange={({ value }) => addParent.set(value)}
                class={`flex-1 min-w-0 ${isTouchCompact() ? "h-11 rounded-[12px]" : "h-9 rounded-[10px]"} border border-input bg-composer px-3 ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
                style={uiInputStyle("bodySmall")}
              />
              <If when={platform.desktop && localHost()}>
                <BaseButton
                  testID="add-project-browse-parent"
                  disabled={addBusy()}
                  onPress={pickParentFolder}
                  class={`h-9 flex-none flex-row items-center gap-1.5 rounded-full border border-border/60 bg-secondary px-3 hover:bg-hover ${MOTION_CLASS.button}`}
                >
                  <Icon name="folder-open" size={14} tintColor={token("icon-active")} />
                  <Text class={`${TYPE.small} font-medium text-foreground`} style={uiTypeStyle("small", { fontWeight: 500 })}>
                    {t("add-project-browse")}
                  </Text>
                </BaseButton>
              </If>
            </View>
          </View>
          <View class="gap-1">
            <Text class={`${TYPE.secondary} text-muted-foreground`} style={uiTypeStyle("secondary")}>
              {t("add-project-folder-name")}
            </Text>
            <Input
              testID="add-project-folder-name"
              value={addName()}
              placeholder={t("add-project-folder-name-placeholder")}
              accessibilityLabel={t("add-project-folder-name")}
              onChange={({ value }) => addName.set(value)}
              class={`${isTouchCompact() ? "h-11 rounded-[12px]" : "h-9 rounded-[10px]"} border border-input bg-composer px-3 ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
              style={uiInputStyle("bodySmall")}
            />
          </View>
        </View>
      </If>

      <If when={(addMode() === "clone" || addMode() === "new-folder") && preview().length > 0}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-border/40 bg-inset/60 px-3 py-2">
          <Icon name="folder" size={13} tintColor={token("icon")} />
          <Text class={`flex-1 min-w-0 truncate ${TYPE.workspaceMetadata} text-muted-foreground`} style={uiTypeStyle("workspaceMetadata", { numberOfLines: 1 })}>
            {preview()}
          </Text>
        </View>
      </If>

      <If when={addBusy()}>
        <View class="flex-row items-center gap-2">
          <Spinner size={13} tintColor={token("icon")} />
          <Text class={`${TYPE.secondary} text-muted-foreground`} style={uiTypeStyle("secondary")}>
            {addMode() === "clone" ? t("add-project-cloning") : t("add-project-creating-folder")}
          </Text>
        </View>
      </If>

      <If when={addError().length > 0}>
        <Text testID="add-project-error" class={`${TYPE.small} text-destructive`} style={uiTypeStyle("small")}>
          {addError()}
        </Text>
      </If>
    </View>
  );
}


export function AddProjectModal() {
  cleanup(() => clearBrowseTimer());
  effect(() => {
    if (!addProjectDialogOpen()) return;
    const next = resolveInitialHostKey();
    queueMicrotask(() => {
      selectedHostKey.set(next);
      requestBrowse(addPath(), 0);
    });
  });
  const submitLabel = () => {
    if (addMode() === "clone") return t("add-project-clone-and-open");
    if (addMode() === "new-folder") return t("add-project-create-and-open");
    return t("add-project-open");
  };
  const close = () => {
    closeArchivesDialog();
    closeAddProjectDialog();
    resetAddProjectDialog();
  };
  return (
    <Dialog
      testID="add-project-dialog"
      occlusionReason="add-project"
      class="w-[560px]"
      open={addProjectDialogOpen()}
      onOpenChange={(next) => { if (!next && !addBusy() && !pathComposing()) close(); }}
      title={t("navigator-add-project")}
      description={t("navigator-add-project-folder")}
      icon={
        <View class="h-9 w-9 items-center justify-center rounded-[10px] bg-inset border border-border/50">
          <Icon name="folder-plus" size={16} tintColor={token("icon")} />
        </View>
      }
      headerExtra={<AddProjectHostPicker />}
      footer={
        <View class="flex-1 flex-row items-center justify-between gap-2">
          <If when={platform.desktop && addMode() === "existing"} else={<View />}>
            <View class="flex-row items-center gap-3">
              <View class="flex-row items-center gap-1.5">
                <Keycap label="↑↓" />
                <Text class={`${TYPE.secondary} text-muted-foreground`} style={uiTypeStyle("secondary")}>
                  {t("add-project-hint-move")}
                </Text>
              </View>
              <View class="flex-row items-center gap-1.5">
                <Keycap label="Tab" />
                <Text class={`${TYPE.secondary} text-muted-foreground`} style={uiTypeStyle("secondary")}>
                  {t("add-project-hint-enter-dir")}
                </Text>
              </View>
            </View>
          </If>
          <View class={`flex-row ${isTouchCompact() ? "gap-2.5" : "gap-2"}`}>
            <Button
              testID="add-project-cancel"
              variant="secondary"
              size="sm"
              disabled={addBusy()}
              label={t("common-cancel")}
              onPress={close}
            />
            <Button
              testID="add-project-submit"
              variant="primary"
              size="sm"
              disabled={addBusy()}
              label={submitLabel()}
              onPress={submitAddProject}
            />
          </View>
        </View>
      }
    >
      <AddProjectModalBody />
    </Dialog>
  );
}
