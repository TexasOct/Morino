import { Button, GLASS_CLASS, glassLiftedShadow, glassShadow, Icon, ICON_SIZE, isTouchCompact, Spinner, TYPE } from "@morino/kit";
import { colorScheme, computed, effect, platform, safeArea, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Dialog as ModalDialog, Input } from "nsh/base";
import { MorinoRuntime } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { resolveHostDotColor } from "@/hosts/model";
import { archiveHostFilter, archiveQuery, archivesDialogOpen, closeAddProjectDialog, closeArchivesDialog } from "@/shell/dialogs";
import { t, uiInputStyle, workspace } from "@/state";
import { useOcclusion } from "@/surface/guards/occlusion";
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
  useOcclusion("archives", open);
  const projection = computed(() =>
    archiveProjection(workspace(), archiveQuery(), archiveHostFilter()),
  );
  const selectedHostLabel = computed(() => {
    const filter = archiveHostFilter();
    if (!filter) return t("navigator-host-all");
    const chip = projection().chips.find((entry) => entry.key === filter);
    if (chip) return chip.label;
    const host = (workspace().hosts ?? []).find((entry) => entry.key === filter);
    return host?.hostname || host?.label || filter;
  });
  const restore = async (key: string) => {
    if (archiveRestoringKey() !== null) return;
    archiveRestoringKey.set(key);
    archiveActionError.set("");
    try {
      const ok = await dispatch({ type: "RestoreWorkspace", workspaceKey: key });
      if (!ok) archiveActionError.set(t("navigator-host-observation-unavailable"));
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
  return (
    <ModalDialog
      testID="archive-dialog"
      open={open()}
      accessibilityLabel={t("navigator-daemon-archives")}
      onOpenChange={(event) => {
        if (!event.open) dismiss();
      }}
      animation="fade"
      backdropClass={platform.desktop ? "bg-black/20" : "bg-black/40"}
      class={
        compact()
          ? "mt-auto mx-0 flex-col w-full max-w-full max-h-[85%] overflow-hidden rounded-t-[24px] rounded-b-none border-t border-border/60 bg-popover shadow-xl"
          : "m-auto flex-col w-[620px] max-w-full max-h-[600px] overflow-hidden rounded-[16px] border border-border/70 bg-popover shadow-lg"
      }
    >
      <View class={`flex-col w-full min-h-0 ${compact() ? "max-h-full" : "max-h-[600px]"}`}>
        {/* Header: inbox marker + title + localized subtitle + top-right close button */}
        <View class={`flex-row flex-none items-center gap-3 ${compact() ? "px-4" : "px-5"} py-4 border-b border-border/40`}>
          <View class="h-9 w-9 flex-none items-center justify-center rounded-[10px] bg-inset">
            <Icon name="inbox" size={16} tintColor={token("icon")} />
          </View>
          <View class="flex-col flex-1 min-w-0 gap-0.5">
            <Text class={`${TYPE.heading} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
              {t("navigator-daemon-archives")}
            </Text>
            <Text testID="archive-host-subtitle" class={`${TYPE.workspaceMetadata} text-muted-foreground`} style={{ numberOfLines: 1 }}>
              {t("navigator-archive-subtitle", { host: selectedHostLabel() })}
            </Text>
          </View>
          <BaseButton
            testID="archive-dialog-close"
            disabled={archiveRestoringKey() !== null || archiveSearchComposing()}
            accessibilityLabel={t("common-close")}
            onPress={dismiss}
            class={`flex-none items-center justify-center rounded-full bg-inset/80 hover:bg-hover ${platform.desktop ? "h-7 w-7" : "h-10 w-10"}`}
          >
            <Icon name="close" size={platform.desktop ? 13 : 16} tintColor={token("icon")} />
          </BaseButton>
        </View>

        {/* Controls: search input with leading search icon + scrollable host filter pills */}
        <View class={`flex-col flex-none gap-2.5 ${compact() ? "px-4" : "px-5"} py-3`}>
          <View class={`flex-row items-center gap-2 rounded-full border border-input bg-composer px-3.5 ${platform.desktop ? "h-9" : "h-11"}`}>
            <Icon name="search" size={14} tintColor={token("icon")} />
            <Input
              testID="archive-dialog-search"
              value={archiveQuery()}
              placeholder={t("navigator-archive-search-placeholder")}
              accessibilityLabel={t("navigator-archive-search-placeholder")}
              onChange={({ value }) => { if (archiveQuery() !== value) archiveQuery.set(value); }}
              onBlur={() => archiveSearchComposing.set(false)}
              class={`flex-1 min-w-0 h-full bg-transparent ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
              style={uiInputStyle("bodySmall")}
            />
          </View>
          <Scroll horizontal scrollbar={false} class="w-full" contentClass="flex-row items-center gap-1.5">
            <BaseButton
              testID="archive-host-chip-all"
              accessibilityLabel={t("navigator-host-all")}
              onPress={() => archiveHostFilter.set(null)}
              class={`flex-none flex-row items-center gap-1.5 rounded-full border-[0.5px] ${compact() ? "h-9 px-3.5" : "h-7 px-2.5"} ${archiveHostFilter() === null ? "border-primary/45 bg-selected-row" : `${GLASS_CLASS.pill}`}`}
              style={{ boxShadow: archiveHostFilter() === null ? glassLiftedShadow() : glassShadow() }}
            >
              <Text class={`${TYPE.workspaceMetadata} ${archiveHostFilter() === null ? "text-foreground font-medium" : "text-muted-foreground"}`}>
                {t("navigator-host-all")}
              </Text>
            </BaseButton>
            <Each of={projection().chips} key={(chip) => chip.key}>
              {(chip) => (
                <BaseButton
                  testID={`archive-host-chip-${chip().key}`}
                  accessibilityLabel={chip().label}
                  onPress={() => archiveHostFilter.set(chip().key)}
                  class={`flex-none flex-row items-center gap-1.5 rounded-full border-[0.5px] ${compact() ? "h-9 px-3.5" : "h-7 px-2.5"} ${archiveHostFilter() === chip().key ? "border-primary/45 bg-selected-row" : `${GLASS_CLASS.pill}`}`}
                  style={{ boxShadow: archiveHostFilter() === chip().key ? glassLiftedShadow() : glassShadow() }}
                >
                  <ArchiveHostDot
                    color={(workspace().hosts ?? []).find((h) => h.key === chip().key)?.color}
                    idx={chip().idx}
                    online={chip().connected}
                  />
                  <Text class={`${TYPE.workspaceMetadata} ${archiveHostFilter() === chip().key ? "text-foreground font-medium" : "text-muted-foreground"}`}>
                    {chip().label}
                  </Text>
                </BaseButton>
              )}
            </Each>
          </Scroll>
        </View>

        {/* Results list */}
        <Scroll
          class={`flex-1 min-h-0 ${compact() ? "" : "max-h-[380px]"}`}
          contentClass={`flex-col gap-2 ${compact() ? "px-4" : "px-5"} pt-1`}
          contentStyle={{ paddingBottom: compact() ? Math.max(20, safeArea().bottom + 12) : 20 }}
        >
          <View testID="archive-dialog-list" class="flex-col gap-2">
            <If when={projection().error !== null}>
              <View testID="archive-dialog-error" class="flex-row items-center justify-between gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2.5">
                <View class="flex-row items-center gap-2 flex-1 min-w-0">
                  <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
                  <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{projection().error ?? ""}</Text>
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
              <Text testID="archive-action-error" class={`${TYPE.workspaceMetadata} text-destructive`}>
                {archiveActionError()}
              </Text>
            </If>
            <If
              when={projection().loading}
              else={
                <If
                  when={projection().entries.length > 0}
                  else={
                    <If when={projection().error === null}>
                      <View testID="archive-dialog-empty" class="flex-col items-center justify-center gap-2 py-10">
                        <Icon
                          name={archiveQuery().trim() || archiveHostFilter() !== null ? "search" : "inbox"}
                          size={18}
                          tintColor={token("icon")}
                        />
                        <Text class={`${TYPE.mobileMeta} text-muted-foreground`}>
                          {archiveQuery().trim() || archiveHostFilter() !== null
                            ? t("navigator-archive-no-matches")
                            : t("navigator-archive-empty")}
                        </Text>
                      </View>
                    </If>
                  }
                >
                  <Each of={projection().entries} key={(entry) => entry.key}>
                    {(entry) => (
                      <View class="flex-row items-center justify-between gap-3 rounded-[12px] bg-inset/65 px-3.5 py-3">
                        <View class="flex-col gap-1 flex-1 min-w-0">
                          <Text class={`${TYPE.workspace} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
                            {entry().title}
                          </Text>
                          <View class="flex-row items-center gap-1.5 min-w-0">
                            <ArchiveHostDot
                              color={(workspace().hosts ?? []).find((h) => h.hostIndex === entry().hostIdx)?.color}
                              idx={entry().hostIdx}
                              online={entry().online}
                            />
                            <Text class={`${TYPE.workspaceMetadata} text-muted-foreground`} style={{ numberOfLines: 1 }}>
                              {entry().hostLabel}
                            </Text>
                            <Text class={`${TYPE.workspaceMetadata} text-muted-foreground/70`} style={{ numberOfLines: 1 }}>
                              {entry().projectTitle}
                            </Text>
                          </View>
                        </View>
                        <BaseButton
                          testID={`archive-restore-${entry().key}`}
                          disabled={!entry().online || archiveRestoringKey() !== null}
                          hitSlop={compact() ? { top: 4, right: 4, bottom: 4, left: 4 } : undefined}
                          onPress={() => void restore(entry().key)}
                          class={`${compact() ? "h-9 px-3.5" : "h-7 px-3"} flex-none flex-row items-center gap-1.5 ${GLASS_CLASS.pill} ${!entry().online || archiveRestoringKey() !== null ? "opacity-45" : ""}`}
                          style={{ boxShadow: glassShadow() }}
                        >
                          <Icon name="undo-2" size={ICON_SIZE.xs()} tintColor={token("icon-active")} />
                          <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                            {entry().online ? t("navigator-restore-workspace") : t("navigator-host-offline")}
                          </Text>
                        </BaseButton>
                      </View>
                    )}
                  </Each>
                </If>
              }
            >
              <View testID="archive-dialog-loading" class="flex-col items-center justify-center gap-2 py-10">
                <Spinner size={18} tintColor={token("icon")} />
                <Text class={`${TYPE.mobileMeta} text-muted-foreground`}>
                  {t("navigator-archive-loading")}
                </Text>
              </View>
            </If>
          </View>
        </Scroll>
      </View>
    </ModalDialog>
  );
}

