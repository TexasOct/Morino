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
import { Button as BaseButton, Popover } from "nsh/base";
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

export function ComposerPanel(props: {
  sessionKeyJson: () => string;
  composer: () => ComposerSnapshotDto | null;
  agentMarkKey?: () => string | null;
  host?: HostContext;
}) {
  const inputFocused = signal(false);
  const attachOpen = signal(false);
  const hasEditorText = signal(false);
  let editorHandle: SourceEditorHandle | null = null;
  let pickerInFlight = false;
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

  const runPickPhotos = async (key: string) => {
    if (pickerInFlight) return;
    pickerInFlight = true;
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
    } catch (err) {
      console.warn("[composer] pickImages failed:", err);
    } finally {
      pickerInFlight = false;
    }
  };

  const runPickFiles = async (key: string) => {
    if (pickerInFlight) return;
    pickerInFlight = true;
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
    } catch (err) {
      console.warn("[composer] pickFiles failed:", err);
    } finally {
      pickerInFlight = false;
    }
  };

  const pickPhotos = () => {
    const key = props.sessionKeyJson();
    attachOpen.set(false);
    void runPickPhotos(key);
  };

  const pickFiles = () => {
    const key = props.sessionKeyJson();
    attachOpen.set(false);
    void runPickFiles(key);
  };

  const pickAttachments = () => {
    if (props.composer()?.attachDisabled) return;
    const key = props.sessionKeyJson();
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

  const showStop = () => Boolean(props.composer()?.stopVisible);

  const showSend = () => Boolean(props.composer());

  const hasReadyAttachments = () =>
    Boolean(
      props.composer()?.attachments.some(
        (att) => !att.loading && !att.failedMessage,
      ),
    );
  const hasContent = () => hasEditorText() || hasReadyAttachments();
  const sendEmpty = () => !hasContent() && !props.composer()?.sendPending;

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
              onHasTextChange={(has) => hasEditorText.set(has)}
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
            <If
              when={useMobilePicker()}
              else={
                <BaseButton
                  testID="session-composer-attach"
                  accessibilityLabel={trSession("composer-attachment-add", undefined, props.host)}
                  disabled={props.composer()!.attachDisabled}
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
              }
            >
              <View class="flex-none">
                <Popover
                  open={attachOpen()}
                  onOpenChange={(e) => {
                    if (e.open && (props.composer()?.attachDisabled || pickerInFlight)) {
                      attachOpen.set(false);
                      return;
                    }
                    attachOpen.set(e.open);
                  }}
                  placement="top"
                  align="start"
                  offset={8}
                  closeOnPressOutside
                  closeOnEscape
                  popupClass="w-[264px] rounded-[18px] p-[6px] overflow-hidden transition-[opacity,transform] duration-[100ms] ease-out motion-reduce:transition-none"
                  popupStartingClass="opacity-0 translate-y-[4px] scale-[0.97]"
                  popupStyle={glassOverlayStyle("popover")}
                  trigger={
                    <BaseButton
                      testID="session-composer-attach"
                      accessibilityLabel={trSession("composer-attachment-add", undefined, props.host)}
                      disabled={props.composer()!.attachDisabled}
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
                  }
                >
                  <View testID="session-attach-sheet" class="w-full flex-col gap-[2px]">
                    <BaseButton
                      testID="session-attach-photos"
                      accessibilityLabel={trSession("composer-attachment-photos", undefined, props.host)}
                      onPress={pickPhotos}
                      class={`w-full min-h-[54px] flex-row items-center gap-3 rounded-[12px] px-2.5 py-2 hover:bg-foreground/[0.06] active:bg-foreground/[0.1] ${MOTION_CLASS.row}`}
                      style={{ borderCurve: "continuous" }}
                    >
                      <View
                        class="w-[34px] h-[34px] flex-none items-center justify-center rounded-[9px] bg-primary/14"
                        style={{ borderCurve: "continuous" }}
                      >
                        <Icon name="image" size={18} tintColor={token("primary")} />
                      </View>
                      <View class="flex-1 min-w-0 flex-col items-start gap-0.5">
                        <Text
                          class={`${TYPE.mobileUi} font-medium text-foreground`}
                          style={scaleUiRole("mobileUi", { numberOfLines: 1 })}
                        >
                          {trSession("composer-attachment-photos", undefined, props.host)}
                        </Text>
                        <Text
                          class={`${TYPE.mobileMeta} text-muted-foreground`}
                          style={scaleUiRole("mobileMeta", { numberOfLines: 1 })}
                        >
                          {trSession("composer-attachment-photos-hint", undefined, props.host)}
                        </Text>
                      </View>
                      <Icon name="chevron-right" size={14} tintColor={token("muted-foreground")} />
                    </BaseButton>

                    <View class="mx-2.5 h-px bg-border/35" />

                    <BaseButton
                      testID="session-attach-files"
                      accessibilityLabel={trSession("composer-attachment-files", undefined, props.host)}
                      onPress={pickFiles}
                      class={`w-full min-h-[54px] flex-row items-center gap-3 rounded-[12px] px-2.5 py-2 hover:bg-foreground/[0.06] active:bg-foreground/[0.1] ${MOTION_CLASS.row}`}
                      style={{ borderCurve: "continuous" }}
                    >
                      <View
                        class="w-[34px] h-[34px] flex-none items-center justify-center rounded-[9px] bg-foreground/[0.08]"
                        style={{ borderCurve: "continuous" }}
                      >
                        <Icon name="file-text" size={18} tintColor={token("icon-active")} />
                      </View>
                      <View class="flex-1 min-w-0 flex-col items-start gap-0.5">
                        <Text
                          class={`${TYPE.mobileUi} font-medium text-foreground`}
                          style={scaleUiRole("mobileUi", { numberOfLines: 1 })}
                        >
                          {trSession("composer-attachment-files", undefined, props.host)}
                        </Text>
                        <Text
                          class={`${TYPE.mobileMeta} text-muted-foreground`}
                          style={scaleUiRole("mobileMeta", { numberOfLines: 1 })}
                        >
                          {trSession("composer-attachment-files-hint", undefined, props.host)}
                        </Text>
                      </View>
                      <Icon name="chevron-right" size={14} tintColor={token("muted-foreground")} />
                    </BaseButton>
                  </View>
                </Popover>
              </View>
            </If>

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
                    }`}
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
                  disabled={props.composer()!.sendDisabled || props.composer()!.sendPending || sendEmpty()}
                  onPress={() => {
                    if (!editorHandle?.sendNow()) {
                      dispatchSessionCommand(
                        { type: "composerSend", sessionKeyJson: props.sessionKeyJson() },
                        props.host,
                      );
                    }
                  }}
                  class={`items-center justify-center rounded-full ${MOTION_CLASS.iconButton} disabled:active:scale-100 ${
                    isTouchCompact() ? "w-[44px] h-[44px]" : "w-[30px] h-[30px]"
                  }`}
                >
                  <View
                    testID="session-composer-send-surface"
                    class={`items-center justify-center rounded-full transition-[background-color,opacity] duration-[130ms] ease-out motion-reduce:transition-none ${
                      isTouchCompact() ? "w-[36px] h-[36px]" : "w-[30px] h-[30px]"
                    } ${
                      sendEmpty()
                        ? "border-[0.5px] border-glass-edge bg-glass-fill opacity-55"
                        : "bg-primary opacity-100"
                    }`}
                    style={{
                      boxShadow: sendEmpty() ? glassShadow() : glassLiftedShadow(),
                    }}
                  >
                    <If
                      when={props.composer()!.sendPending}
                      else={
                        <Icon
                          name="arrow-up"
                          size={isTouchCompact() ? 18 : 16}
                          tintColor={token(sendEmpty() ? "icon" : "primary-foreground")}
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
      </View>
    </If>
  );
}
