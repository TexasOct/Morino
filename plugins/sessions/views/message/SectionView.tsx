import {
  ActionSheet,
  Button,
  createSheetTransition,
  Dialog,
  GLASS_CLASS,
  glassOverlayStyle,
  glassPopupMacos,
  glassShadow,
  Icon,
  isTouchCompact,
  MOTION_CLASS,
  RESPONSIVE,
  scaleMonoFont,
  scaleUiFont,
  TYPE,
  unifiedMonoFontScale,
  unifiedMonoFontStack,
  unifiedUiFontScale,
  unifiedUiFontStack,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { SmoothMarkdown, SmoothText } from "morino-ui-text/native";
import { effect, Image, safeArea, Scroll, signal, Text, token, untracked, View, windowSize } from "nsh";
import { Button as BaseButton, Popover, Sheet } from "nsh/base";
import { trCommon, trSession } from "../state/i18n";
import {
  dispatchSessionCommand,
  getCachedImageDataUri,
  openImageLightbox,
} from "../state/store";
import type { SectionDto } from "../state/types";
import { CopyIconButton } from "./CopyButton";
import {
  countLines,
  isInputSection,
  parseStructuredParams,
  truncateLines,
  type ParamPrimitiveKind,
} from "./params";
import {
  MESSAGE_STYLE,
  MOBILE_STREAM_TYPO,
  mobileIconHitSlop,
  mobilePillHitSlop,
} from "./styles";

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

  const fileSheetHeight = () =>
    Math.round(Math.max(320, Math.min(680, windowSize().height * 0.72)));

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
              class={`w-full flex-row items-center gap-2.5 rounded-[10px] px-2.5 hover:bg-foreground/6 active:bg-foreground/10 transition-colors duration-[130ms] ease-out motion-reduce:transition-none ${
                isTouchCompact() ? "min-h-[48px] py-2" : "py-1.5"
              }`}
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
            title={trSession(
              "session-attachment-stack",
              { count: props.items().length },
              props.host,
            )}
          >
            {stackList()}
          </ActionSheet>
        </If>
      </If>

      <If
        when={isTouchCompact()}
        else={
          <Dialog
            testID="session-file-preview-dialog"
            open={Boolean(selectedFile())}
            onOpenChange={(open) => {
              if (!open) selectedFile.set(null);
            }}
            title={selectedFile()?.name ?? ""}
            headerExtra={
              <If when={Boolean(props.host)}>
                <CopyIconButton
                  label={trSession("session-copy-text", undefined, props.host)}
                  host={props.host}
                  onCopy={() => {
                    const text = selectedFile()?.text;
                    if (text !== undefined && props.host) props.host.daemon.copyText(text);
                  }}
                />
              </If>
            }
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
            <Scroll
              class="max-h-[420px] w-full rounded-[10px] border border-border/45 bg-inset"
              contentClass="p-3"
            >
              <SmoothText
                text={selectedFile()?.text ?? ""}
                textClass={`${TYPE.small} text-foreground font-mono`}
                mono
                fontSize={12 * unifiedMonoFontScale()}
                lineHeight={18 * unifiedMonoFontScale()}
                fontFamily={unifiedMonoFontStack()}
              />
            </Scroll>
          </Dialog>
        }
      >
        <Sheet
          open={Boolean(selectedFile())}
          side="bottom"
          closeOnEscape
          closeOnBackdropPress
          closeOnSwipe
          grabber
          grabberClass="w-full pt-2.5 pb-1.5 items-center justify-center"
          grabberContent={<View class="w-[36px] h-[4px] rounded-full bg-border" />}
          backdropClass="bg-black/40"
          popupClass="flex-col w-full rounded-t-[24px] rounded-b-none overflow-hidden"
          popupStyle={glassOverlayStyle("sheet", {
            height: fileSheetHeight(),
            maxHeight: Math.round(windowSize().height * 0.86),
          })}
          accessibilityLabel={selectedFile()?.name ?? ""}
          onOpenChange={(e) => {
            if (!e.open) selectedFile.set(null);
          }}
        >
          <View
            testID="session-file-preview-sheet"
            class="flex-1 flex-col w-full min-h-0"
            style={{ paddingBottom: Math.max(16, safeArea().bottom) }}
          >
            <View class="flex-row flex-none items-center justify-between gap-2.5 px-[16px] pt-[4px] pb-[12px]">
              <View class="flex-row items-center flex-1 min-w-0 gap-2.5">
                <View class="w-[32px] h-[32px] flex-none items-center justify-center rounded-[10px] bg-foreground/6">
                  <Icon name="file-text" size={RESPONSIVE.mobileIconMd} tintColor={token("icon-active")} />
                </View>
                <Text
                  class={`${TYPE.mobileBarTitle} font-semibold text-foreground flex-1 min-w-0 truncate`}
                  style={{ numberOfLines: 1 }}
                >
                  {selectedFile()?.name ?? ""}
                </Text>
              </View>
              <View class="flex-row items-center gap-1.5 flex-none">
                <If when={Boolean(props.host)}>
                  <CopyIconButton
                    testID="session-file-preview-copy"
                    label={trSession("session-copy-text", undefined, props.host)}
                    host={props.host}
                    onCopy={() => {
                      const text = selectedFile()?.text;
                      if (text !== undefined && props.host) props.host.daemon.copyText(text);
                    }}
                  />
                </If>
                <BaseButton
                  testID="session-file-preview-close"
                  accessibilityLabel={trCommon(props.host, "common-close", "Close")}
                  hitSlop={mobileIconHitSlop(36)}
                  onPress={() => selectedFile.set(null)}
                  class={`w-[36px] h-[36px] flex-none items-center justify-center ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
                  style={{ boxShadow: glassShadow() }}
                >
                  <Icon name="close" size={RESPONSIVE.mobileIconSm} tintColor={token("icon")} />
                </BaseButton>
              </View>
            </View>
            <View class="w-full h-px bg-border/45 flex-none" />
            <Scroll
              class="flex-1 min-h-0"
              contentClass="p-[16px]"
              fadingEdgeLength={{ start: 8, end: 8 }}
            >
              <View class="w-full rounded-[14px] border border-border/45 bg-inset p-3.5">
                <SmoothText
                  text={selectedFile()?.text ?? ""}
                  textClass="text-[13px] leading-[20px] text-foreground font-mono"
                  mono
                  fontSize={13 * unifiedMonoFontScale()}
                  lineHeight={20 * unifiedMonoFontScale()}
                  fontFamily={unifiedMonoFontStack()}
                />
              </View>
            </Scroll>
          </View>
        </Sheet>
      </If>
    </View>
  );
}

function paramValueToneClass(kind: ParamPrimitiveKind): string {
  switch (kind) {
    case "number":
    case "boolean":
      return "text-primary";
    case "null":
      return "text-muted-foreground";
    default:
      return "text-foreground";
  }
}

/** Framed Dia code/terminal section card with structured JSON parameter inspection and copy feedback. */
export function CodeSectionCard(props: {
  section: () => SectionDto;
  compact?: boolean;
  inSheet?: boolean;
  defaultStructured?: boolean;
  host?: HostContext;
}) {
  const modeOverride = signal<"fields" | "raw" | null>(null);
  const expandedAll = signal(false);
  let lastKey = untracked(() => props.section().key);

  effect(() => {
    const key = props.section().key;
    if (key !== lastKey) {
      lastKey = key;
      untracked(() => {
        modeOverride.set(null);
        expandedAll.set(false);
      });
    }
  });

  const codeText = () => props.section().formatted ?? props.section().text;
  const parsedParams = () => parseStructuredParams(props.section());
  const showingFields = () => {
    const params = parsedParams();
    if (!params) return false;
    const override = modeOverride();
    if (override !== null) return override === "fields";
    return Boolean(props.defaultStructured);
  };

  const totalLines = () => countLines(codeText());
  const canCap = () =>
    Boolean(props.compact && !props.inSheet) &&
    totalLines() > MESSAGE_STYLE.compactCodePreviewLines;
  const displayedCode = () =>
    canCap() && !expandedAll()
      ? truncateLines(codeText(), MESSAGE_STYLE.compactCodePreviewLines)
      : codeText();

  const label = () => props.section().label;
  const language = () => props.section().codeLanguage;
  const showLanguageBadge = () => Boolean(language() && language() !== label());
  const showHeader = () =>
    Boolean(label() || language() || parsedParams() || props.host);

  const monoMetric = () => {
    if (props.inSheet) return { size: 13, lineHeight: 20 };
    if (isTouchCompact()) return MOBILE_STREAM_TYPO.codeBlock;
    return { size: 12.5, lineHeight: 19 };
  };

  return (
    <View
      class={`w-full min-w-0 flex-col overflow-hidden border transition-colors duration-[130ms] ease-out motion-reduce:transition-none ${
        props.inSheet
          ? "rounded-[16px] border-[0.5px] border-glass-edge bg-card/90"
          : "rounded-[12px] border-border/60 hover:border-foreground/20 bg-inset"
      }`}
      style={props.inSheet ? { boxShadow: glassShadow() } : undefined}
    >
      <If when={showHeader()}>
        <View
          class={`flex-row items-center justify-between gap-2 border-b border-border/45 ${
            props.inSheet ? "px-3.5 py-2" : "px-3 py-1.5"
          }`}
        >
          <View class="flex-row items-center gap-2 min-w-0 flex-1 overflow-hidden">
            <If when={Boolean(label() || language())}>
              <Text
                class={`${TYPE.secondary} shrink min-w-0 font-medium text-muted-foreground truncate`}
                style={scaleUiFont(
                  props.inSheet ? 12.5 : isTouchCompact() ? MOBILE_STREAM_TYPO.codeLabel.size : 11,
                  props.inSheet ? 17 : isTouchCompact() ? MOBILE_STREAM_TYPO.codeLabel.lineHeight : 16,
                  { numberOfLines: 1 },
                )}
              >
                {label() || language() || ""}
              </Text>
            </If>
            <If when={showLanguageBadge()}>
              <View class="flex-none rounded-[5px] bg-glass-fill px-1.5 py-[1px]">
                <Text
                  class="font-mono text-[10.5px] leading-[14px] text-muted-foreground"
                  style={scaleMonoFont(10.5, 14)}
                >
                  {language() ?? ""}
                </Text>
              </View>
            </If>
          </View>
          <View class="flex-row items-center gap-1.5 flex-none">
            <If when={Boolean(parsedParams())}>
              <BaseButton
                testID={`session-section-mode-toggle-${props.section().key}`}
                hitSlop={mobilePillHitSlop(props.inSheet ? 28 : 24)}
                accessibilityLabel={
                  showingFields()
                    ? trSession("session-activity-detail-raw", undefined, props.host)
                    : trSession("session-activity-detail-formatted", undefined, props.host)
                }
                onPress={() => modeOverride.set(showingFields() ? "raw" : "fields")}
                class={`rounded-full bg-glass-fill hover:bg-glass-fill-hover active:bg-glass-fill-hover ${
                  props.inSheet ? "min-h-[28px] px-2.5 justify-center" : "h-[22px] px-2 justify-center"
                } ${MOTION_CLASS.button}`}
              >
                <Text
                  class={`${
                    props.inSheet ? "text-[12px] leading-[16px]" : "text-[10.5px] leading-[14px]"
                  } font-medium text-foreground/85`}
                  style={
                    props.inSheet
                      ? scaleUiFont(12, 16)
                      : scaleUiFont(10.5, 14)
                  }
                >
                  {showingFields()
                    ? trSession("session-activity-detail-raw", undefined, props.host)
                    : trSession("session-activity-detail-formatted", undefined, props.host)}
                </Text>
              </BaseButton>
            </If>
            <If when={Boolean(props.host)}>
              <CopyIconButton
                compact={!props.inSheet}
                label={trSession("session-copy-code", undefined, props.host)}
                host={props.host}
                onCopy={() => props.host?.daemon.copyText(codeText())}
              />
            </If>
          </View>
        </View>
      </If>

      <If
        when={showingFields()}
        else={
          <View class="w-full min-w-0 flex-col">
            <Scroll
              testID={`session-code-scroll-${props.section().key}`}
              horizontal
              scrollbar={false}
              class="w-full min-w-0 overflow-hidden"
              contentClass={props.inSheet ? "p-3.5" : isTouchCompact() ? "p-2.5" : "p-3"}
            >
              <SmoothText
                text={displayedCode()}
                textClass={`${
                  props.inSheet
                    ? "text-[13px] leading-[20px]"
                    : isTouchCompact()
                      ? "text-[12px] leading-[18px]"
                      : "text-[12.5px] leading-[19px]"
                } text-foreground font-mono`}
                mono
                shrinkWrap
                fontSize={monoMetric().size * unifiedMonoFontScale()}
                lineHeight={monoMetric().lineHeight * unifiedMonoFontScale()}
                fontFamily={unifiedMonoFontStack()}
              />
            </Scroll>
            <If when={canCap()}>
              <BaseButton
                testID={`session-code-expand-${props.section().key}`}
                hitSlop={mobilePillHitSlop(30)}
                onPress={() => expandedAll.update((v) => !v)}
                class={`w-full flex-row items-center justify-center gap-1 border-t border-border/40 bg-glass-fill hover:bg-glass-fill-hover active:bg-glass-fill-hover ${
                  isTouchCompact() ? "min-h-[36px] px-3" : "h-[28px] px-3"
                } ${MOTION_CLASS.button}`}
              >
                <Icon
                  name={expandedAll() ? "chevron-up" : "chevron-down"}
                  size={13}
                  tintColor={token("icon")}
                />
                <Text
                  class={`${TYPE.secondary} font-medium text-muted-foreground`}
                  style={scaleUiFont(11, 16)}
                >
                  {expandedAll()
                    ? trSession("session-code-collapse", undefined, props.host)
                    : trSession(
                        "session-code-show-all",
                        { lines: totalLines() },
                        props.host,
                      )}
                </Text>
              </BaseButton>
            </If>
          </View>
        }
      >
        <View
          testID={`session-section-params-${props.section().key}`}
          class="w-full min-w-0 flex-col"
        >
          <Each
            of={(parsedParams()?.fields ?? []).map((field, index) => ({ ...field, index }))}
            key={(item) => item.key}
          >
            {(item) => (
              <View class="w-full min-w-0 flex-col">
                <If when={item().index > 0}>
                  <View class="w-full h-px bg-border/35" />
                </If>
                <If
                  when={item().multiline || item().complex}
                  else={
                    <View
                      class={`w-full min-w-0 flex-row items-start gap-3 ${
                        props.inSheet ? "px-3.5 py-2.5" : "px-3 py-2"
                      }`}
                    >
                      <Text
                        class={`min-w-[76px] max-w-[42%] flex-none overflow-hidden font-mono text-muted-foreground ${
                          props.inSheet ? "text-[12.5px] leading-[18.5px]" : "text-[11.5px] leading-[17.5px]"
                        }`}
                        style={scaleMonoFont(
                          props.inSheet ? 12.5 : 11.5,
                          props.inSheet ? 18.5 : 17.5,
                        )}
                      >
                        {item().key}
                      </Text>
                      <View class="flex-1 min-w-0 overflow-hidden">
                        <SmoothText
                          text={item().value}
                          textClass={`w-full min-w-0 font-mono ${paramValueToneClass(item().primitiveKind)} ${
                            props.inSheet ? "text-[13px] leading-[19px]" : "text-[12px] leading-[18px]"
                          }`}
                          mono
                          fontSize={(props.inSheet ? 13 : 12) * unifiedMonoFontScale()}
                          lineHeight={(props.inSheet ? 19 : 18) * unifiedMonoFontScale()}
                          fontFamily={unifiedMonoFontStack()}
                        />
                      </View>
                    </View>
                  }
                >
                  <View
                    class={`w-full min-w-0 flex-col gap-1.5 ${
                      props.inSheet ? "px-3.5 py-2.5" : "px-3 py-2"
                    }`}
                  >
                    <View class="flex-row items-center justify-between gap-2 min-w-0 overflow-hidden">
                      <Text
                        class={`font-mono text-muted-foreground flex-1 min-w-0 overflow-hidden truncate ${
                          props.inSheet ? "text-[12.5px] leading-[18px]" : "text-[11.5px] leading-[17px]"
                        }`}
                        style={scaleMonoFont(
                          props.inSheet ? 12.5 : 11.5,
                          props.inSheet ? 18 : 17,
                          { numberOfLines: 1 },
                        )}
                      >
                        {item().key}
                      </Text>
                      <If when={Boolean(props.host)}>
                        <CopyIconButton
                          compact
                          label={trSession("session-copy-text", undefined, props.host)}
                          host={props.host}
                          onCopy={() => props.host?.daemon.copyText(item().value)}
                        />
                      </If>
                    </View>
                    <Scroll
                      testID={`session-param-scroll-${props.section().key}-${item().key}`}
                      horizontal
                      scrollbar={false}
                      class={`w-full min-w-0 overflow-hidden rounded-[8px] border border-border/35 ${
                        props.inSheet ? "bg-inset" : "bg-secondary/45"
                      }`}
                      contentClass="p-2"
                    >
                      <SmoothText
                        text={item().value}
                        textClass={`font-mono text-foreground ${
                          props.inSheet ? "text-[12.5px] leading-[19px]" : "text-[12px] leading-[18px]"
                        }`}
                        mono
                        shrinkWrap
                        fontSize={(props.inSheet ? 12.5 : 12) * unifiedMonoFontScale()}
                        lineHeight={19 * unifiedMonoFontScale()}
                        fontFamily={unifiedMonoFontStack()}
                      />
                    </Scroll>
                  </View>
                </If>
              </View>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

/** Renders a single projected section (`markdown`, `code`, `terminal`, or `plain`). */
export function SectionView(props: {
  sessionKeyJson: () => string;
  section: () => SectionDto;
  compact: boolean;
  inSheet?: boolean;
  defaultStructured?: boolean;
  host?: HostContext;
}) {
  const defaultStructured = () =>
    props.defaultStructured !== undefined
      ? props.defaultStructured
      : isInputSection(props.section(), trSession("session-input", undefined, props.host));

  return (
    <View class={props.inSheet ? "w-full min-w-0" : "w-full min-w-0 overflow-hidden"}>
      <If when={props.section().kind === "markdown"}>
        <SmoothMarkdown
          markdown={props.section().text}
          streaming={props.section().streaming}
          compact={props.compact}
          selectable
          tableScrollbar
          copyCodeLabel={
            props.compact
              ? undefined
              : trSession("session-copy-code", undefined, props.host)
          }
          uiFontFamily={unifiedUiFontStack()}
          monoFontFamily={unifiedMonoFontStack()}
          fontScale={unifiedUiFontScale()}
          onLinkPress={(e) => handleMarkdownLink(e.value.url, props.host)}
          onImagePress={(e) => {
            openImageLightbox({
              sessionKeyJson: props.sessionKeyJson(),
              sectionKey: props.section().key,
              label: e.value.alt || "Image",
              src: e.value.src,
            });
          }}
          onCopyCode={(e) => props.host?.daemon.copyText(e.value.code)}
        />
      </If>
      <If when={props.section().kind === "code" || props.section().kind === "terminal"}>
        <CodeSectionCard
          section={props.section}
          compact={props.compact}
          inSheet={props.inSheet}
          defaultStructured={defaultStructured()}
          host={props.host}
        />
      </If>
      <If when={props.section().kind === "plain" && !props.section().hasImage && !props.section().file}>
        <View class="w-full min-w-0 overflow-hidden">
          <SmoothText
            text={props.section().text}
            textClass={
              props.compact
                ? `${TYPE.bodySmall} w-full min-w-0 text-muted-foreground`
                : `${TYPE.body} w-full min-w-0 text-foreground`
            }
            fontSize={
              (props.compact
                ? isTouchCompact()
                  ? MOBILE_STREAM_TYPO.plainCompact.size
                  : 13
                : isTouchCompact()
                  ? MOBILE_STREAM_TYPO.body.size
                  : 14.5) * unifiedUiFontScale()
            }
            lineHeight={
              (props.compact
                ? isTouchCompact()
                  ? MOBILE_STREAM_TYPO.plainCompact.lineHeight
                  : 18
                : isTouchCompact()
                  ? MOBILE_STREAM_TYPO.body.lineHeight
                  : 23.2) * unifiedUiFontScale()
            }
            fontFamily={unifiedUiFontStack()}
          />
        </View>
      </If>
    </View>
  );
}
