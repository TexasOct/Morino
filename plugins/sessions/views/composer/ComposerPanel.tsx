import {
  GLASS_CLASS,
  glassLiftedShadow,
  glassOverlayStyle,
  glassShadow,
  Icon,
  isTouchCompact,
  MOTION_CLASS,
  scaleUiRole,
  Spinner,
  TYPE,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import {
  effect,
  keyboardFrame,
  Picker,
  platform,
  safeArea,
  signal,
  Text,
  token,
  View,
  type BoxShadowLayer,
} from "nsh";
import { Button as BaseButton, Sheet } from "nsh/base";
import { FileDialog } from "nsh/desktop";
import { trSession } from "../state/i18n";
import { dispatchSessionCommand } from "../state/store";
import type { ComposerSnapshotDto, PickedFileInputDto } from "../state/types";
import { AttachmentsTray } from "./AttachmentsTray";
import { CompletionPopup } from "./CompletionPopup";
import { ContextMeter } from "./ContextMeter";
import { ExtensionPrompt } from "./ExtensionPrompt";
import { PermissionBanner } from "./PermissionBanner";
import { QueueCard } from "./QueueCard";
import { AgentSelectorPill, ConnectBanner, SelectorControls } from "./SelectorControls";
import { fileUriToPath, SourceEditor, type SourceEditorHandle } from "./SourceEditor";

const MAX_PICK_COUNT = 16;
const MAX_PICK_FILE_BYTES = 4 * 1024 * 1024;

async function encodePickedFiles(
  entries: Array<{ name: string; file: File }>,
): Promise<PickedFileInputDto[]> {
  return Promise.all(
    entries.map(async (entry) => {
      const buf = await entry.file.arrayBuffer();
      return {
        name: entry.name || entry.file.name || "File",
        base64: Buffer.from(new Uint8Array(buf)).toString("base64"),
      };
    }),
  );
}

const waitForSheetDismiss = () =>
  new Promise<void>((resolve) => {
    setTimeout(resolve, 120);
  });

/**
 * Dia composer panel combining the floating agent pill, bounded shelf
 * (extensions, permissions, queue, connect banner), completion popup,
 * elevated borderless card surface, `SourceEditor`, paperclip attachment
 * trigger, selector toolbar, `ProgressRing` context meter, Stop `■` and Send.
 */
export function ComposerPanel(props: {
  sessionKeyJson: () => string;
  composer: () => ComposerSnapshotDto | null;
  agentMarkKey?: () => string | null;
  host?: HostContext;
}) {
  const inputFocused = signal(false);
  const attachSheetOpen = signal(false);
  let editorHandle: SourceEditorHandle | null = null;
  const useMobilePicker = () => !platform.desktop;
  const seenNotices = new Set<string>();
  let lastSessionKey = "";
  effect(() => {
    const key = props.sessionKeyJson();
    if (key !== lastSessionKey) {
      lastSessionKey = key;
      seenNotices.clear();
    }
    const comp = props.composer();
    if (!comp || !props.host) return;
    for (const notice of comp.notices) {
      if (seenNotices.has(notice.id)) continue;
      if (seenNotices.size >= 64) {
        const oldest = seenNotices.values().next().value;
        if (oldest !== undefined) seenNotices.delete(oldest);
      }
      seenNotices.add(notice.id);
      props.host.events.emit("toast", { message: notice.message, level: notice.level });
    }
  });

  const bottomInset = () => {
    if (!isTouchCompact()) return 8.25;
    const kb = keyboardFrame().height;
    if (kb > 0) return 8;
    const safeBottom = safeArea().bottom;
    if (platform.os === "ios") {
      return Math.max(12, safeBottom);
    }
    return 8 + Math.max(0, safeBottom);
  };

  const cardShadow = (): BoxShadowLayer[] =>
    inputFocused()
      ? [
          { x: 0, y: 5, blur: 18, spread: 0, color: token("glass-shadow") },
          { x: 0, y: 1, blur: 0, spread: 0, color: token("glass-specular"), inset: true },
        ]
      : [
          { x: 0, y: 4, blur: 16, spread: 0, color: token("glass-shadow") },
          { x: 0, y: 1, blur: 0, spread: 0, color: token("glass-specular"), inset: true },
        ];

  const pickPhotos = async () => {
    const key = props.sessionKeyJson();
    attachSheetOpen.set(false);
    await waitForSheetDismiss();
    try {
      const picked = await Picker.pickImages({
        multiple: true,
        limit: MAX_PICK_COUNT,
        format: "compatible",
        maxDimension: 2048,
        quality: 0.9,
      });
      if (!picked || picked.length === 0) return;
      const files = await encodePickedFiles(
        picked.map((p, idx) => ({
          name: p.file.name || `photo-${idx + 1}.jpg`,
          file: p.file,
        })),
      );
      if (files.length > 0) {
        dispatchSessionCommand(
          { type: "composerImportFiles", sessionKeyJson: key, files },
          props.host,
        );
      }
    } catch {
      // Picker cancelled or unavailable.
    }
  };

  const pickFiles = async () => {
    const key = props.sessionKeyJson();
    attachSheetOpen.set(false);
    await waitForSheetDismiss();
    try {
      const picked = await Picker.pickFiles({
        multiple: true,
        limit: MAX_PICK_COUNT,
        maxSize: MAX_PICK_FILE_BYTES,
      });
      if (!picked || picked.length === 0) return;
      if (picked.some((item) => item.status === "tooLarge")) {
        props.host?.events.emit("toast", {
          message: trSession("composer-attachment-file-limit", undefined, props.host),
          level: "warning",
        });
      }
      const readable: Array<{ name: string; file: File }> = [];
      for (const item of picked) {
        if (item.status === "read" && item.file !== null) {
          readable.push({ name: item.name || item.file.name || "File", file: item.file });
        }
      }
      if (readable.length === 0) return;
      const files = await encodePickedFiles(readable);
      if (files.length > 0) {
        dispatchSessionCommand(
          { type: "composerImportFiles", sessionKeyJson: key, files },
          props.host,
        );
      }
    } catch {
      // Picker cancelled or unavailable.
    }
  };

  const pickAttachments = () => {
    const key = props.sessionKeyJson();
    if (useMobilePicker()) {
      attachSheetOpen.set(true);
      return;
    }
    void FileDialog.openFiles({
      buttonLabel: trSession("composer-attachment-add", undefined, props.host),
    })
      .then((paths) => {
        if (paths && paths.length > 0) {
          dispatchSessionCommand(
            { type: "composerImportPaths", sessionKeyJson: key, paths },
            props.host,
          );
        }
      })
      .catch(() => {});
  };

  const showStop = () => {
    const c = props.composer();
    if (!c || !c.stopVisible) return false;
    if (isTouchCompact()) return c.sendDisabled && !c.sendPending;
    return true;
  };

  const showSend = () => {
    const c = props.composer();
    if (!c) return false;
    if (isTouchCompact()) return !(c.stopVisible && c.sendDisabled && !c.sendPending);
    return true;
  };

  const hasShelf = () => {
    const c = props.composer();
    if (!c) return false;
    return Boolean(
      c.extension ||
      c.selectors.connect ||
      c.permissions.length > 0 ||
      c.queue.cards.length > 0,
    );
  };

  return (
    <If when={Boolean(props.composer())}>
      <View
        class={`w-full mx-auto flex-col flex-none ${
          isTouchCompact() ? "px-[12px]" : "px-[12px]"
        }`}
        style={{ maxWidth: 656, paddingBottom: bottomInset() }}
      >
        <If when={!isTouchCompact() && Boolean(props.composer()!.selectors.agent)}>
          <View class="flex-row items-center justify-start pb-1.5 px-1">
            <AgentSelectorPill
              sessionKeyJson={props.sessionKeyJson}
              selectors={() => props.composer()!.selectors}
              host={props.host}
            />
          </View>
        </If>

        <If when={hasShelf()}>
          <View class="flex-col gap-1.5 pb-1.5">
            <ExtensionPrompt
              sessionKeyJson={props.sessionKeyJson}
              extension={() => props.composer()!.extension}
              host={props.host}
            />
            <ConnectBanner
              sessionKeyJson={props.sessionKeyJson}
              selectors={() => props.composer()!.selectors}
              host={props.host}
            />
            <PermissionBanner
              sessionKeyJson={props.sessionKeyJson}
              permissions={() => props.composer()!.permissions}
              host={props.host}
            />
            <QueueCard
              sessionKeyJson={props.sessionKeyJson}
              queue={() => props.composer()!.queue}
              onEdit={() => editorHandle?.focus()}
              host={props.host}
            />
          </View>
        </If>

        <CompletionPopup
          sessionKeyJson={props.sessionKeyJson}
          completion={() => props.composer()!.completion}
          host={props.host}
        />

        <View
          testID="session-composer-card"
          onFileDrop={(e) => {
            const paths = e.uris.map(fileUriToPath).filter((p) => p.length > 0);
            if (paths.length > 0) {
              dispatchSessionCommand(
                { type: "composerImportPaths", sessionKeyJson: props.sessionKeyJson(), paths },
                props.host,
              );
            }
          }}
          class={`w-full flex-col border-[0.5px] transition-colors duration-[130ms] ease-out motion-reduce:transition-none ${
            inputFocused()
              ? "bg-composer border-foreground/25"
              : "bg-composer border-glass-edge"
          } ${isTouchCompact() ? "rounded-[22px]" : "rounded-[19px]"}`}
          style={{ boxShadow: cardShadow() }}
        >
          <View class={isTouchCompact() ? "px-[16px]" : "px-[14px]"}>
            <AttachmentsTray
              sessionKeyJson={props.sessionKeyJson}
              attachments={() => props.composer()!.attachments}
              host={props.host}
            />

            <SourceEditor
              sessionKeyJson={props.sessionKeyJson}
              composer={() => props.composer()!}
              onFocusChange={(f) => inputFocused.set(f)}
              editorRef={(h) => {
                editorHandle = h;
              }}
              host={props.host}
            />
          </View>

          <View
            class={`flex-row items-center min-w-0 gap-1.5 ${
              isTouchCompact() ? "px-[10px] pt-0 pb-[7px]" : "px-[10px] pt-0 pb-[8px]"
            }`}
          >
            <BaseButton
              testID="session-composer-attach"
              accessibilityLabel={trSession("composer-attachment-add", undefined, props.host)}
              onPress={pickAttachments}
              class={`flex-none items-center justify-center rounded-full ${MOTION_CLASS.iconButton} ${
                isTouchCompact() ? "w-[44px] h-[44px]" : "w-[30px] h-[30px]"
              }`}
            >
              <View
                class={`items-center justify-center ${GLASS_CLASS.pill} ${
                  isTouchCompact() ? "w-[36px] h-[36px]" : "w-[30px] h-[30px]"
                }`}
                style={{ boxShadow: glassShadow() }}
              >
                <Icon
                  name="paperclip"
                  size={isTouchCompact() ? 17 : 15}
                  tintColor={token("icon")}
                />
              </View>
            </BaseButton>

            <SelectorControls
              sessionKeyJson={props.sessionKeyJson}
              selectors={() => props.composer()!.selectors}
              agentMarkKey={props.agentMarkKey}
              host={props.host}
            />

            <View class="flex-row items-center gap-1 flex-none">
              <ContextMeter
                usage={() => props.composer()!.contextUsage}
                host={props.host}
              />

              <If when={showStop()}>
                <BaseButton
                  testID="session-composer-stop"
                  accessibilityLabel={trSession(
                    props.composer()!.stopClearsQueue
                      ? "session-stop-clears-queue-hint"
                      : "session-stop-accessibility",
                    undefined,
                    props.host,
                  )}
                  disabled={props.composer()!.stopDisabled || props.composer()!.stopUnavailable}
                  onPress={() => {
                    dispatchSessionCommand(
                      { type: "composerStop", sessionKeyJson: props.sessionKeyJson() },
                      props.host,
                    );
                  }}
                  class={`items-center justify-center rounded-full ${MOTION_CLASS.iconButton} ${
                    isTouchCompact() ? "w-[44px] h-[44px]" : "w-[30px] h-[30px]"
                  }`}
                >
                  <View
                    class={`items-center justify-center ${GLASS_CLASS.pill} ${
                      isTouchCompact() ? "w-[36px] h-[36px]" : "w-[30px] h-[30px]"
                    } ${props.composer()!.stopDisabled || props.composer()!.stopUnavailable ? "opacity-45" : "opacity-100"}`}
                    style={{ boxShadow: glassShadow() }}
                  >
                    <View
                      class="rounded-[2px] bg-foreground"
                      style={{
                        width: isTouchCompact() ? 10 : 8,
                        height: isTouchCompact() ? 10 : 8,
                      }}
                    />
                  </View>
                </BaseButton>
              </If>

              <If when={showSend()}>
                <BaseButton
                  testID="session-composer-send"
                  accessibilityLabel={trSession(
                    props.composer()!.queueMode === "prompt"
                      ? "session-send-accessibility"
                      : "session-queue-add",
                    undefined,
                    props.host,
                  )}
                  disabled={props.composer()!.sendDisabled || props.composer()!.sendPending}
                  onPress={() => {
                    if (!editorHandle?.sendNow()) {
                      dispatchSessionCommand(
                        { type: "composerSend", sessionKeyJson: props.sessionKeyJson() },
                        props.host,
                      );
                    }
                  }}
                  class={`items-center justify-center rounded-full ${MOTION_CLASS.iconButton} ${
                    isTouchCompact() ? "w-[44px] h-[44px]" : "w-[30px] h-[30px]"
                  }`}
                >
                  <View
                    class={`items-center justify-center ${
                      isTouchCompact() ? "w-[36px] h-[36px]" : "w-[30px] h-[30px]"
                    } ${
                      props.composer()!.sendDisabled && !props.composer()!.sendPending
                        ? GLASS_CLASS.pill
                        : "rounded-full bg-primary"
                    }`}
                    style={{
                      boxShadow:
                        props.composer()!.sendDisabled && !props.composer()!.sendPending
                          ? glassShadow()
                          : glassLiftedShadow(),
                    }}
                  >
                    <If
                      when={props.composer()!.sendPending}
                      else={
                        <Icon
                          name="arrow-up"
                          size={isTouchCompact() ? 18 : 16}
                          tintColor={token(
                            props.composer()!.sendDisabled
                              ? "icon"
                              : "primary-foreground",
                          )}
                        />
                      }
                    >
                      <Spinner
                        size={15}
                        tintColor={token("primary-foreground")}
                      />
                    </If>
                  </View>
                </BaseButton>
              </If>
            </View>
          </View>
        </View>

        <If when={props.composer()!.deferredHint}>
          <View class="flex-row items-center justify-between px-2 pt-1">
            <Text class={`${TYPE.caption} text-muted-foreground`} style={scaleUiRole("caption")}>
              {trSession("session-deferred-send-hint", undefined, props.host)}
            </Text>
          </View>
        </If>

        <If when={useMobilePicker()}>
          <Sheet
            open={attachSheetOpen()}
            side="bottom"
            closeOnEscape
            closeOnBackdropPress
            closeOnSwipe
            grabber
            grabberClass="w-full pt-2 pb-1 items-center justify-center"
            grabberContent={<View class="w-[36px] h-[4px] rounded-full bg-border" />}
            backdropClass="bg-black/40"
            popupClass="flex-col w-full rounded-t-[24px] rounded-b-none overflow-hidden"
            popupStyle={glassOverlayStyle("sheet")}
            accessibilityLabel={trSession("composer-attachment-sheet-title", undefined, props.host)}
            onOpenChange={(e) => attachSheetOpen.set(e.open)}
          >
            <View
              testID="session-attach-sheet"
              class="flex-col w-full"
              style={{ paddingBottom: Math.max(16, safeArea().bottom) }}
            >
              <View class="flex-row items-center justify-between px-[16px] py-[8px] gap-2">
                <Text
                  class={`${TYPE.mobileBarTitle} font-semibold text-foreground truncate`}
                  style={scaleUiRole("mobileBarTitle", { numberOfLines: 1 })}
                >
                  {trSession("composer-attachment-sheet-title", undefined, props.host)}
                </Text>
                <BaseButton
                  testID="session-attach-sheet-close"
                  accessibilityLabel={trSession("composer-attachment-close-preview", undefined, props.host)}
                  onPress={() => attachSheetOpen.set(false)}
                  class={`w-[36px] h-[36px] flex-none items-center justify-center ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
                  style={{ boxShadow: glassShadow() }}
                >
                  <Icon name="close" size={16} tintColor={token("icon")} />
                </BaseButton>
              </View>

              <View class="w-full h-px bg-border/45" />

              <View class="flex-col px-[16px] pt-[12px] gap-[10px]">
                <BaseButton
                  testID="session-attach-photos"
                  accessibilityLabel={trSession("composer-attachment-photos", undefined, props.host)}
                  onPress={() => void pickPhotos()}
                  class={`w-full min-h-[58px] flex-row items-center gap-3 rounded-[16px] border-[0.5px] border-glass-edge bg-card/90 px-3.5 py-3 hover:bg-card active:bg-foreground/6 ${MOTION_CLASS.row}`}
                  style={{ boxShadow: glassShadow() }}
                >
                  <View class="w-[38px] h-[38px] flex-none items-center justify-center rounded-[10px] bg-primary/12">
                    <Icon name="layers" size={18} tintColor={token("icon-active")} />
                  </View>
                  <View class="flex-1 min-w-0 flex-col items-start gap-0.5">
                    <Text class={`${TYPE.mobileUi} font-medium text-foreground`} style={scaleUiRole("mobileUi", { numberOfLines: 1 })}>
                      {trSession("composer-attachment-photos", undefined, props.host)}
                    </Text>
                    <Text class={`${TYPE.mobileMeta} text-muted-foreground`} style={scaleUiRole("mobileMeta", { numberOfLines: 1 })}>
                      {trSession("composer-attachment-photos-hint", undefined, props.host)}
                    </Text>
                  </View>
                  <Icon name="chevron-right" size={16} tintColor={token("icon")} />
                </BaseButton>

                <BaseButton
                  testID="session-attach-files"
                  accessibilityLabel={trSession("composer-attachment-files", undefined, props.host)}
                  onPress={() => void pickFiles()}
                  class={`w-full min-h-[58px] flex-row items-center gap-3 rounded-[16px] border-[0.5px] border-glass-edge bg-card/90 px-3.5 py-3 hover:bg-card active:bg-foreground/6 ${MOTION_CLASS.row}`}
                  style={{ boxShadow: glassShadow() }}
                >
                  <View class="w-[38px] h-[38px] flex-none items-center justify-center rounded-[10px] bg-foreground/7">
                    <Icon name="file-text" size={18} tintColor={token("icon-active")} />
                  </View>
                  <View class="flex-1 min-w-0 flex-col items-start gap-0.5">
                    <Text class={`${TYPE.mobileUi} font-medium text-foreground`} style={scaleUiRole("mobileUi", { numberOfLines: 1 })}>
                      {trSession("composer-attachment-files", undefined, props.host)}
                    </Text>
                    <Text class={`${TYPE.mobileMeta} text-muted-foreground`} style={scaleUiRole("mobileMeta", { numberOfLines: 1 })}>
                      {trSession("composer-attachment-files-hint", undefined, props.host)}
                    </Text>
                  </View>
                  <Icon name="chevron-right" size={16} tintColor={token("icon")} />
                </BaseButton>
              </View>
            </View>
          </Sheet>
        </If>
      </View>
    </If>
  );
}
