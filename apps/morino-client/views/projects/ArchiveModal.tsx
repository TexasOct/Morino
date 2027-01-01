import { Button, Dialog, GLASS_CLASS, glassLiftedShadow, glassShadow, Icon, ICON_SIZE, isTouchCompact, MOTION_CLASS, Spinner, TYPE } from "@morino/kit";
import { colorScheme, computed, effect, platform, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { MorinoRuntime } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { resolveHostDotColor } from "@/hosts/model";
import { archiveHostFilter, archiveQuery, archivesDialogOpen, closeAddProjectDialog, closeArchivesDialog } from "@/state/dialogs";
import { t, uiInputStyle, uiTypeStyle, workspace } from "@/state";
import { archiveProjection } from "./lifecycle";

const archiveRestoringKey = signal<string | null>(null);
const archiveActionError = signal("");
const archiveSearchComposing = signal(false);

function ArchiveHostDot(props: { color?: string | null; idx: number; online: boolean }) {
  return (
    <View
      class="flex-none rounded-full"
      style={{
        width: 6,
        height: 6,
        backgroundColor: resolveHostDotColor(props.color, props.idx, colorScheme() === "dark"),
        opacity: props.online ? 1 : 0.4,
      }}
    />
  );
}

export function ArchiveModal() {
  const open = () => archivesDialogOpen();
  const projection = computed(() =>
    archiveProjection(workspace(), archiveQuery(), archiveHostFilter()),
  );
  const restore = async (key: string) => {
    if (archiveRestoringKey() !== null) return;
    archiveRestoringKey.set(key);
    archiveActionError.set("");
    try {
      const ok = await dispatch({ type: "RestoreWorkspace", workspaceKey: key });
      if (!ok) {
        const reason = MorinoRuntime.lastArchiveError?.()?.trim() || workspace().archiveError?.trim();
        archiveActionError.set(
          reason && reason.length > 0 ? reason : t("navigator-host-observation-unavailable"),
        );
      }
    } finally {
      archiveRestoringKey.set(null);
    }
  };
  const dismiss = () => {
    if (archiveRestoringKey() !== null || archiveSearchComposing()) return;
    closeAddProjectDialog();
    closeArchivesDialog();
  };
  effect(() => {
    if (!open()) return;
    let cancelled = false;
    queueMicrotask(() => {
      if (cancelled) return;
      archiveActionError.set("");
      archiveSearchComposing.set(false);
      MorinoRuntime.refreshArchives();
    });
    return () => {
      cancelled = true;
    };
  });
  const compact = () => isTouchCompact();
  const hasFilters = () => archiveQuery().trim().length > 0 || archiveHostFilter() !== null;
  return (
    <Dialog
      testID="archive-dialog"
      occlusionReason="archives"
      class="w-[540px]"
      open={open()}
      onOpenChange={(next) => {
        if (!next) dismiss();
      }}
      title={t("navigator-daemon-archives")}
      headerExtra={
        <BaseButton
          testID="archive-dialog-close"
          disabled={archiveRestoringKey() !== null || archiveSearchComposing()}
          accessibilityLabel={t("common-close")}
          onPress={dismiss}
          class={`flex-none items-center justify-center rounded-full hover:bg-foreground/8 ${MOTION_CLASS.button} ${platform.desktop ? "h-7 w-7" : "h-9 w-9"}`}
        >
          <Icon name="close" size={platform.desktop ? 13 : 16} tintColor={token("icon")} />
        </BaseButton>
      }
    >
      <View class="flex-col gap-3">
        {/* Search input matching AddProjectModal */}
        <View class={`flex-row items-center gap-2 rounded-full border border-input bg-composer px-3 focus-within:border-foreground/30 ${compact() ? "h-11" : "h-9"}`}>
          <Icon name="search" size={14} tintColor={token("icon")} />
          <Input
            testID="archive-dialog-search"
            value={archiveQuery()}
            placeholder={t("navigator-archive-search-placeholder")}
            accessibilityLabel={t("navigator-archive-search-placeholder")}
            onCompositionChange={(event) => archiveSearchComposing.set(event.composing)}
            onChange={({ value }) => { if (archiveQuery() !== value) archiveQuery.set(value); }}
            onBlur={() => archiveSearchComposing.set(false)}
            class={`flex-1 min-w-0 h-full bg-transparent ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
            style={uiInputStyle("bodySmall")}
          />
          <If when={archiveQuery().length > 0}>
            <BaseButton
              accessibilityLabel={t("navigator-search-clear")}
              onPress={() => archiveQuery.set("")}
              class="h-5 w-5 items-center justify-center rounded-full hover:bg-foreground/10 flex-none"
            >
              <Icon name="close" size={11} tintColor={token("icon")} />
            </BaseButton>
          </If>
        </View>

        {/* Host filter pills */}
        <Scroll horizontal scrollbar={false} class="w-full" contentClass="flex-row items-center gap-1.5">
          <BaseButton
            testID="archive-host-chip-all"
            accessibilityLabel={t("navigator-host-all")}
            onPress={() => archiveHostFilter.set(null)}
            class={`flex-none flex-row items-center gap-1.5 rounded-full border-[0.5px] ${MOTION_CLASS.button} ${compact() ? "h-8 px-3" : "h-7 px-2.5"} ${
              archiveHostFilter() === null
                ? "border-glass-edge bg-selected-row"
                : "border-border/55 bg-inset/50 hover:bg-foreground/6"
            }`}
            style={{ boxShadow: archiveHostFilter() === null ? glassLiftedShadow() : undefined }}
          >
            <Text
              class={`${TYPE.workspaceMetadata} ${archiveHostFilter() === null ? "text-foreground font-medium" : "text-muted-foreground"}`}
              style={uiTypeStyle("workspaceMetadata", { fontWeight: archiveHostFilter() === null ? 500 : 400 })}
            >
              {t("navigator-host-all")}
            </Text>
          </BaseButton>
          <Each of={projection().chips} key={(chip) => chip.key}>
            {(chip) => {
              const selected = () => archiveHostFilter() === chip().key;
              return (
                <BaseButton
                  testID={`archive-host-chip-${chip().key}`}
                  accessibilityLabel={chip().label}
                  onPress={() => archiveHostFilter.set(chip().key)}
                  class={`flex-none flex-row items-center gap-1.5 rounded-full border-[0.5px] ${MOTION_CLASS.button} ${compact() ? "h-8 px-3" : "h-7 px-2.5"} ${
                    selected()
                      ? "border-glass-edge bg-selected-row"
                      : "border-border/55 bg-inset/50 hover:bg-foreground/6"
                  }`}
                  style={{ boxShadow: selected() ? glassLiftedShadow() : undefined }}
                >
                  <ArchiveHostDot
                    color={(workspace().hosts ?? []).find((h) => h.key === chip().key)?.color}
                    idx={chip().idx}
                    online={chip().connected}
                  />
                  <Text
                    class={`${TYPE.workspaceMetadata} ${selected() ? "text-foreground font-medium" : "text-muted-foreground"}`}
                    style={uiTypeStyle("workspaceMetadata", { fontWeight: selected() ? 500 : 400 })}
                  >
                    {chip().label}
                  </Text>
                </BaseButton>
              );
            }}
          </Each>
        </Scroll>

        {/* Errors */}
        <If when={projection().error !== null}>
          <View testID="archive-dialog-error" class="flex-row items-center justify-between gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2.5">
            <View class="flex-row items-center gap-2 flex-1 min-w-0">
              <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
              <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`} style={uiTypeStyle("workspaceMetadata")}>
                {projection().error ?? ""}
              </Text>
            </View>
            <Button
              testID="archive-dialog-retry"
              variant="secondary"
              size="sm"
              label={t("navigator-host-profiles-reload")}
              onPress={() => MorinoRuntime.refreshArchives()}
            />
          </View>
        </If>
        <If when={archiveActionError().length > 0}>
          <Text testID="archive-action-error" class={`${TYPE.workspaceMetadata} text-destructive`} style={uiTypeStyle("workspaceMetadata")}>
            {archiveActionError()}
          </Text>
        </If>

        {/* Bounded recessed list & empty placeholder */}
        <View
          testID="archive-dialog-list"
          class={`${compact() ? "h-[240px]" : "h-[280px]"} flex-col rounded-[12px] border border-border/45 bg-inset/35 overflow-hidden`}
        >
          <If
            when={projection().loading}
            else={
              <If
                when={projection().entries.length > 0}
                else={
                  <View testID="archive-dialog-empty" class="flex-1 items-center justify-center gap-2.5 px-6">
                    <View class="h-10 w-10 items-center justify-center rounded-[12px] border border-border/45 bg-inset/80">
                      <Icon
                        name={hasFilters() ? "search" : "inbox"}
                        size={18}
                        tintColor={token("icon")}
                      />
                    </View>
                    <Text class={`${TYPE.small} text-muted-foreground text-center`} style={uiTypeStyle("small")}>
                      {hasFilters()
                        ? t("navigator-archive-no-matches")
                        : t("navigator-archive-empty")}
                    </Text>
                  </View>
                }
              >
                <Scroll class="flex-1 min-h-0" contentClass="flex-col p-1.5 gap-1" scrollbar={false}>
                  <Each of={projection().entries} key={(entry) => entry.key}>
                    {(entry) => (
                      <View class={`flex-row items-center justify-between gap-3 rounded-[10px] border border-transparent px-3 py-2.5 hover:bg-foreground/5 ${MOTION_CLASS.row}`}>
                        <View class="flex-col gap-0.5 flex-1 min-w-0">
                          <Text class={`${TYPE.bodySmall} font-medium text-foreground`} style={uiTypeStyle("bodySmall", { fontWeight: 500, numberOfLines: 1 })}>
                            {entry().title}
                          </Text>
                          <View class="flex-row items-center gap-1.5 min-w-0">
                            <ArchiveHostDot
                              color={(workspace().hosts ?? []).find((h) => h.hostIndex === entry().hostIdx)?.color}
                              idx={entry().hostIdx}
                              online={entry().online}
                            />
                            <Text class={`${TYPE.workspaceMetadata} text-muted-foreground`} style={uiTypeStyle("workspaceMetadata", { numberOfLines: 1 })}>
                              {entry().hostLabel}
                            </Text>
                            <Text class={`${TYPE.workspaceMetadata} text-muted-foreground/50`}>
                              {"·"}
                            </Text>
                            <Text class={`${TYPE.workspaceMetadata} text-muted-foreground/75 flex-1 min-w-0`} style={uiTypeStyle("workspaceMetadata", { numberOfLines: 1 })}>
                              {entry().projectTitle}
                            </Text>
                          </View>
                        </View>
                        <BaseButton
                          testID={`archive-restore-${entry().key}`}
                          disabled={!entry().online || archiveRestoringKey() !== null}
                          hitSlop={compact() ? { top: 4, right: 4, bottom: 4, left: 4 } : undefined}
                          onPress={() => void restore(entry().key)}
                          class={`${compact() ? "h-8 px-3" : "h-7 px-2.5"} flex-none flex-row items-center gap-1.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button} ${!entry().online || archiveRestoringKey() !== null ? "opacity-45" : ""}`}
                          style={{ boxShadow: glassShadow() }}
                        >
                          <Icon name="undo-2" size={ICON_SIZE.xs()} tintColor={token("icon-active")} />
                          <Text class={`${TYPE.secondary} font-medium text-foreground`} style={uiTypeStyle("secondary", { fontWeight: 500 })}>
                            {entry().online ? t("navigator-restore-workspace") : t("navigator-host-offline")}
                          </Text>
                        </BaseButton>
                      </View>
                    )}
                  </Each>
                </Scroll>
              </If>
            }
          >
            <View testID="archive-dialog-loading" class="flex-1 items-center justify-center gap-2 px-6">
              <Spinner size={18} tintColor={token("icon")} />
              <Text class={`${TYPE.small} text-muted-foreground`} style={uiTypeStyle("small")}>
                {t("navigator-archive-loading")}
              </Text>
            </View>
          </If>
        </View>
      </View>
    </Dialog>
  );
}

