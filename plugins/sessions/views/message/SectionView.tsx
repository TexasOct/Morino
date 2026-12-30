import {
  ActionSheet,
  Button,
  createSheetTransition,
  Dialog,
  glassOverlayStyle,
  glassPopupMacos,
  Icon,
  isTouchCompact,
  MOTION_CLASS,
  scaleMonoFont,
  scaleUiFont,
  TYPE,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Image, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Popover, TextView } from "nsh/base";
import { trCommon, trSession } from "../state/i18n";
import {
  dispatchSessionCommand,
  getCachedImageDataUri,
  openImageLightbox,
} from "../state/store";
import type { SectionDto } from "../state/types";
import { CopyIconButton } from "./CopyButton";
import { markdownClasses, markdownStyles, MESSAGE_STYLE, MOBILE_STREAM_TYPO } from "./styles";

/** Routes Markdown links to external browser or workspace file opener. */
export function handleMarkdownLink(url: string, host?: HostContext) {
  if (url.startsWith("https://") || url.startsWith("http://") || url.startsWith("mailto:")) {
    dispatchSessionCommand({ type: "openExternalUrl", url }, host);
    return;
  }
  if (url.startsWith("#")) return;
  const cleaned = url.startsWith("file://") ? url.slice("file://".length) : url;
  dispatchSessionCommand({ type: "openFileLink", path: cleaned }, host);
}

/** User-sent file and image attachment strip matching the 64×64 square tile design. */
export function UserAttachmentStrip(props: {
  sessionKeyJson: () => string;
  items: () => SectionDto[];
  host?: HostContext;
}) {
  const stackOpen = signal(false);
  const stackSheet = createSheetTransition(stackOpen);
  const selectedFile = signal<{ name: string; text: string } | null>(null);
  const inlineItems = () => props.items().slice(0, MESSAGE_STYLE.inlineAttachmentLimit);
  const isStacked = () => props.items().length > MESSAGE_STYLE.inlineAttachmentLimit;
  const tileRadiusClass = () =>
    isTouchCompact() ? "rounded-[14px]" : "rounded-[10px]";

  const openSection = (section: SectionDto) => {
    if (section.file) {
      selectedFile.set({ name: section.file.name, text: section.file.text });
      return;
    }
    openImageLightbox({
      sessionKeyJson: props.sessionKeyJson(),
      sectionKey: section.key,
      label: section.imageLabel ?? "Image",
    });
  };

  const renderTile = (section: SectionDto) => {
    if (section.file) {
      const file = section.file;
      return (
        <BaseButton
          testID={`session-file-${section.key}`}
          accessibilityLabel={file.name}
          onPress={() => selectedFile.set({ name: file.name, text: file.text })}
          style={{ width: MESSAGE_STYLE.mediaTileSize, height: MESSAGE_STYLE.mediaTileSize }}
          class={`flex-col items-center justify-center gap-1 p-1.5 border border-border/45 hover:border-foreground/25 transition-colors duration-[130ms] ease-out motion-reduce:transition-none bg-inset ${tileRadiusClass()} ${MOTION_CLASS.button}`}
        >
          <Icon name="file-text" size={18} tintColor={token("icon")} />
          <Text
            class="w-full text-[11px] leading-[14px] text-muted-foreground text-center truncate"
            style={{ numberOfLines: 1 }}
          >
            {file.name}
          </Text>
        </BaseButton>
      );
    }
    const uri = () => getCachedImageDataUri(props.sessionKeyJson(), section.key);
    return (
      <BaseButton
        testID={`session-attachment-${section.key}`}
        accessibilityLabel={section.imageLabel ?? "Image"}
        onPress={() => openSection(section)}
        style={{ width: MESSAGE_STYLE.mediaTileSize, height: MESSAGE_STYLE.mediaTileSize }}
        class={`overflow-hidden border border-border/45 hover:border-foreground/25 transition-colors duration-[130ms] ease-out motion-reduce:transition-none bg-inset ${tileRadiusClass()} ${MOTION_CLASS.button}`}
      >
        <If
          when={Boolean(uri())}
          else={
            <View class="flex-1 items-center justify-center">
              <Icon name="file" size={18} tintColor={token("icon")} />
            </View>
          }
        >
          <Image src={uri() ?? ""} style={{ objectFit: "cover" }} class="w-full h-full" />
        </If>
      </BaseButton>
    );
  };

  const stackList = () => (
    <Scroll class="max-h-[320px]" contentClass="gap-1 p-2">
      <Each of={props.items()} key={(s) => s.key}>
        {(s) => {
          const thumb = () =>
            s().file ? null : getCachedImageDataUri(props.sessionKeyJson(), s().key);
          return (
            <BaseButton
              testID={`session-stack-item-${s().key}`}
              onPress={() => {
                if (isTouchCompact()) {
                  stackSheet.closeThen(() => openSection(s()));
                } else {
                  stackOpen.set(false);
                  openSection(s());
                }
              }}
              class="w-full flex-row items-center gap-2.5 rounded-[10px] px-2 py-1.5 hover:bg-foreground/6 active:bg-foreground/10 transition-colors duration-[130ms] ease-out motion-reduce:transition-none"
            >
              <View class="w-[40px] h-[40px] flex-none overflow-hidden rounded-[8px] bg-inset border border-border/40 items-center justify-center">
                <If
                  when={Boolean(thumb())}
                  else={
                    <Icon
                      name={s().file ? "file-text" : "file"}
                      size={16}
                      tintColor={token("icon")}
                    />
                  }
                >
                  <Image src={thumb() ?? ""} style={{ objectFit: "cover" }} class="w-full h-full" />
                </If>
              </View>
              <Text
                class={`${TYPE.small} text-foreground flex-1 min-w-0 text-left`}
                style={{ numberOfLines: 2 }}
              >
                {s().file?.name ?? s().imageLabel ?? "Image"}
              </Text>
            </BaseButton>
          );
        }}
      </Each>
    </Scroll>
  );

  return (
    <View class="flex-row flex-wrap items-end justify-end gap-1.5">
      <If
        when={isStacked()}
        else={
          <>
            <Each of={inlineItems()} key={(s) => s.key}>
              {(s) => renderTile(s())}
            </Each>
          </>
        }
      >
        <If
          when={isTouchCompact()}
          else={
            <Popover
              open={stackOpen()}
              onOpenChange={(e) => stackOpen.set(e.open)}
              placement="bottom"
              align="end"
              offset={6}
              popupClass={`w-[260px] rounded-[14px] ${MOTION_CLASS.menuPopup}`}
              popupStyle={glassOverlayStyle("popover")}
              popupMacos={glassPopupMacos()}
              popupStartingClass={MOTION_CLASS.menuStartingDown}
              popupEndingClass={MOTION_CLASS.menuEndingDown}
              trigger={
                <BaseButton
                  testID="session-attachment-stack"
                  style={{ width: MESSAGE_STYLE.mediaTileSize, height: MESSAGE_STYLE.mediaTileSize }}
                  class={`flex-col items-center justify-center gap-1 border border-border/50 hover:border-foreground/25 transition-colors duration-[130ms] ease-out motion-reduce:transition-none bg-inset ${tileRadiusClass()} ${MOTION_CLASS.button}`}
                >
                  <Icon name="layers" size={18} tintColor={token("icon")} />
                  <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                    {String(props.items().length)}
                  </Text>
                </BaseButton>
              }
            >
              {stackList()}
            </Popover>
          }
        >
          <BaseButton
            testID="session-attachment-stack-mobile"
            onPress={() => stackOpen.set(true)}
            style={{ width: MESSAGE_STYLE.mediaTileSize, height: MESSAGE_STYLE.mediaTileSize }}
            class={`flex-col items-center justify-center gap-1 border border-border/50 bg-inset ${tileRadiusClass()} ${MOTION_CLASS.button}`}
          >
            <Icon name="layers" size={18} tintColor={token("icon")} />
            <Text class={`${TYPE.secondary} font-medium text-foreground`}>
              {String(props.items().length)}
            </Text>
          </BaseButton>
          <ActionSheet
            open={stackOpen()}
            onClose={stackSheet.close}
            onDismissed={stackSheet.onDismissed}
            title={`${props.items().length} Attachments`}
          >
            {stackList()}
          </ActionSheet>
        </If>
      </If>

      <Dialog
        testID="session-file-preview-dialog"
        open={Boolean(selectedFile())}
        onOpenChange={(open) => {
          if (!open) selectedFile.set(null);
        }}
        title={selectedFile()?.name ?? ""}
        class="w-[560px]"
        footer={
          <Button
            size="sm"
            variant="secondary"
            label={trCommon(props.host, "common-close", "Close")}
            onPress={() => selectedFile.set(null)}
          />
        }
      >
        <Scroll class="max-h-[420px] w-full rounded-[10px] border border-border/45 bg-inset" contentClass="p-3">
          <Text
            class={`${TYPE.small} text-foreground font-mono`}
            style={scaleMonoFont(isTouchCompact() ? 12.5 : 12, isTouchCompact() ? 18 : 18)}
          >
            {selectedFile()?.text ?? ""}
          </Text>
        </Scroll>
      </Dialog>
    </View>
  );
}

/** Framed Dia code/terminal section card with checkmark copy feedback. */
export function CodeSectionCard(props: { section: () => SectionDto; host?: HostContext }) {
  const codeText = () => props.section().formatted ?? props.section().text;
  return (
    <View class="w-full min-w-0 flex-col overflow-hidden rounded-[12px] border border-border/60 hover:border-foreground/20 transition-colors duration-[130ms] ease-out motion-reduce:transition-none bg-card">
      <If when={Boolean(props.section().label || props.section().codeLanguage)}>
        <View class="flex-row items-center justify-between gap-2 border-b border-border/45 px-3 py-1.5">
          <Text
            class={`${TYPE.secondary} font-medium text-muted-foreground`}
            style={scaleUiFont(
              isTouchCompact() ? MOBILE_STREAM_TYPO.codeLabel.size : 11,
              isTouchCompact() ? MOBILE_STREAM_TYPO.codeLabel.lineHeight : 16,
            )}
          >
            {props.section().label || props.section().codeLanguage || ""}
          </Text>
          <If when={Boolean(props.host)}>
            <CopyIconButton
              label={trSession("session-copy-code", undefined, props.host)}
              onCopy={() => props.host?.daemon.copyText(codeText())}
            />
          </If>
        </View>
      </If>
      <Scroll horizontal scrollbar={false} class="w-full min-w-0" contentClass={isTouchCompact() ? "p-2.5" : "p-3"}>
        <Text
          class={`${isTouchCompact() ? "text-[12px] leading-[18px]" : "text-[12.5px] leading-[19px]"} text-foreground font-mono`}
          style={scaleMonoFont(
            isTouchCompact() ? MOBILE_STREAM_TYPO.codeBlock.size : 12.5,
            isTouchCompact() ? MOBILE_STREAM_TYPO.codeBlock.lineHeight : 19,
          )}
        >
          {codeText()}
        </Text>
      </Scroll>
    </View>
  );
}

/** Renders a single projected section (`markdown`, `code`, `terminal`, or `plain`). */
export function SectionView(props: {
  sessionKeyJson: () => string;
  section: () => SectionDto;
  compact: boolean;
  host?: HostContext;
}) {
  return (
    <View class="w-full min-w-0">
      <If when={props.section().kind === "markdown"}>
        <TextView
          markdown={props.section().text}
          options={{ streaming: props.section().streaming }}
          classes={markdownClasses(props.compact, isTouchCompact())}
          styles={markdownStyles(props.compact, isTouchCompact())}
          tableScrollbar
          selectable
          codeBlockActions={
            props.compact
              ? []
              : [{ id: "copy", label: trSession("session-copy-code", undefined, props.host) }]
          }
          onLinkPress={(e) => handleMarkdownLink(e.url, props.host)}
          onImagePress={(e) => {
            openImageLightbox({
              sessionKeyJson: props.sessionKeyJson(),
              sectionKey: props.section().key,
              label: e.image.alt || "Image",
              src: e.image.src,
            });
          }}
        />
      </If>
      <If when={props.section().kind === "code" || props.section().kind === "terminal"}>
        <CodeSectionCard section={props.section} host={props.host} />
      </If>
      <If when={props.section().kind === "plain" && !props.section().hasImage && !props.section().file}>
        <Text
          class={
            props.compact
              ? `${TYPE.bodySmall} text-muted-foreground`
              : `${TYPE.body} text-foreground`
          }
          style={
            props.compact
              ? scaleUiFont(
                  isTouchCompact() ? MOBILE_STREAM_TYPO.plainCompact.size : 13,
                  isTouchCompact() ? MOBILE_STREAM_TYPO.plainCompact.lineHeight : 18,
                )
              : scaleUiFont(
                  isTouchCompact() ? MOBILE_STREAM_TYPO.body.size : 14.5,
                  isTouchCompact() ? MOBILE_STREAM_TYPO.body.lineHeight : 23.2,
                )
          }
        >
          {props.section().text}
        </Text>
      </If>
    </View>
  );
}
