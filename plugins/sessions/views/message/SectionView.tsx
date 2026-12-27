import { ActionSheet, Icon, isTouchCompact, MOTION_CLASS, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Image, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Popover, TextView } from "nsh/base";
import { trSession } from "../state/i18n";
import {
  dispatchSessionCommand,
  getCachedImageDataUri,
  openImageLightbox,
} from "../state/store";
import type { SectionDto } from "../state/types";
import { CopyIconButton } from "./CopyButton";
import { markdownClasses, markdownStyles, MESSAGE_STYLE } from "./styles";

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

/** User-sent file and image attachment strip with overflow popover/sheet. */
export function UserAttachmentStrip(props: {
  sessionKeyJson: () => string;
  items: () => SectionDto[];
  host?: HostContext;
}) {
  const stackOpen = signal(false);
  const inlineItems = () => props.items().slice(0, MESSAGE_STYLE.inlineAttachmentLimit);
  const isStacked = () => props.items().length > MESSAGE_STYLE.inlineAttachmentLimit;

  const renderTile = (section: SectionDto) => {
    if (section.file) {
      return (
        <View
          class="flex-row items-center gap-1.5 rounded-[10px] border border-border/50 bg-inset px-2.5 py-1.5 max-w-[200px]"
        >
          <Icon name="file-text" size={14} tintColor={token("icon")} />
          <Text class={`${TYPE.secondary} text-foreground truncate`} style={{ numberOfLines: 1 }}>
            {section.file.name}
          </Text>
        </View>
      );
    }
    const uri = () => getCachedImageDataUri(props.sessionKeyJson(), section.key);
    return (
      <BaseButton
        testID={`session-attachment-${section.key}`}
        accessibilityLabel={section.imageLabel ?? "Image"}
        onPress={() =>
          openImageLightbox({
            sessionKeyJson: props.sessionKeyJson(),
            sectionKey: section.key,
            label: section.imageLabel ?? "Image",
          })
        }
        style={{ width: MESSAGE_STYLE.mediaTileSize, height: MESSAGE_STYLE.mediaTileSize }}
        class={`overflow-hidden rounded-[12px] border border-border/45 hover:border-foreground/25 transition-colors duration-[130ms] ease-out motion-reduce:transition-none bg-inset ${MOTION_CLASS.button}`}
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
    <Scroll class="max-h-[260px]" contentClass="gap-1.5 p-2">
      <Each of={props.items()} key={(s) => s.key}>
        {(s) => (
          <View class="flex-row items-center gap-2 rounded-[8px] px-2 py-1.5 bg-inset">
            <Icon
              name={s().file ? "file-text" : "file"}
              size={14}
              tintColor={token("icon")}
            />
            <Text class={`${TYPE.small} text-foreground flex-1 truncate`} style={{ numberOfLines: 1 }}>
              {s().file?.name ?? s().imageLabel ?? "Image"}
            </Text>
          </View>
        )}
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
              popupClass="w-[240px] rounded-[12px] border border-border/60 bg-popover shadow-md"
              trigger={
                <BaseButton
                  testID="session-attachment-stack"
                  style={{ width: MESSAGE_STYLE.mediaTileSize, height: MESSAGE_STYLE.mediaTileSize }}
                  class={`flex-col items-center justify-center gap-1 rounded-[12px] border border-border/50 hover:border-foreground/25 transition-colors duration-[130ms] ease-out motion-reduce:transition-none bg-inset ${MOTION_CLASS.button}`}
                >
                  <Icon name="layers" size={18} tintColor={token("icon")} />
                  <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                    {`+${props.items().length}`}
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
            class={`flex-col items-center justify-center gap-1 rounded-[12px] border border-border/50 bg-inset ${MOTION_CLASS.button}`}
          >
            <Icon name="layers" size={18} tintColor={token("icon")} />
            <Text class={`${TYPE.secondary} font-medium text-foreground`}>
              {`+${props.items().length}`}
            </Text>
          </BaseButton>
          <ActionSheet
            open={stackOpen()}
            onClose={() => stackOpen.set(false)}
            title={`${props.items().length} Attachments`}
          >
            {stackList()}
          </ActionSheet>
        </If>
      </If>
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
          <Text class={`${TYPE.secondary} font-medium text-muted-foreground`}>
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
      <Scroll horizontal scrollbar={false} contentClass="p-3">
        <Text
          class={`${isTouchCompact() ? "text-[13.5px] leading-[21px]" : "text-[12.5px] leading-[19px]"} text-foreground font-mono`}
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
        >
          {props.section().text}
        </Text>
      </If>
    </View>
  );
}
