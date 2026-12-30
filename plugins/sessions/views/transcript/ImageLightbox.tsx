import {
  GLASS_CLASS,
  glassOverlayStyle,
  glassShadow,
  Icon,
  IconButton,
  isTouchCompact,
  MOTION_CLASS,
  RESPONSIVE,
  TYPE,
  useModalOcclusion,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Image, safeArea, Text, token, View, windowSize } from "nsh";
import { Button as BaseButton, Dialog as BaseDialog } from "nsh/base";
import { mobileIconHitSlop } from "../message/styles";
import { trCommon } from "../state/i18n";
import {
  activeLightbox,
  closeImageLightbox,
  getCachedImageDataUri,
} from "../state/store";

/**
 * Single window-level fullscreen image viewer shared across all split panes,
 * user attachment strips, composer attachments, and markdown images.
 */
export function ImageLightbox(props: { host?: HostContext }) {
  const payload = () => activeLightbox();
  const isOpen = () => Boolean(payload());
  useModalOcclusion(isOpen, "session-image-lightbox");

  const imageSrc = () => {
    const p = payload();
    if (!p) return null;
    if (p.src) return p.src;
    return getCachedImageDataUri(p.sessionKeyJson, p.sectionKey);
  };

  const maxImageWidth = () =>
    Math.max(200, windowSize().width - (isTouchCompact() ? 24 : 80));
  const maxImageHeight = () =>
    Math.max(
      200,
      windowSize().height -
        (isTouchCompact() ? safeArea().top + safeArea().bottom + 108 : 116),
    );

  return (
    <BaseDialog
      testID="session-image-lightbox"
      open={isOpen()}
      onOpenChange={(e) => {
        if (!e.open) closeImageLightbox();
      }}
      closeOnEscape
      closeOnBackdropPress
      closeOnSwipe={isTouchCompact()}
      accessibilityLabel={payload()?.label || "Image"}
      animation="fade"
      backdropClass="bg-black/85"
      class="m-0 flex-col w-full h-full max-w-full max-h-full rounded-none overflow-hidden"
      style={{
        width: windowSize().width,
        height: windowSize().height,
        backgroundColor: "transparent",
      }}
    >
      <View class="relative flex-1 w-full h-full min-w-0 min-h-0 flex-col">
        <View
          testID="session-lightbox-backdrop"
          class="absolute inset-0"
          onPress={closeImageLightbox}
        />

        <View
          class="flex-none w-full flex-row items-center justify-center"
          style={{
            paddingTop: isTouchCompact() ? Math.max(12, safeArea().top + 8) : 16,
            paddingLeft: isTouchCompact() ? Math.max(12, safeArea().left + 12) : 20,
            paddingRight: isTouchCompact() ? Math.max(12, safeArea().right + 12) : 20,
            pointerEvents: "box-none",
            zIndex: 2,
          }}
        >
          <View
            class={`w-full flex-row items-center justify-between gap-3 border-[0.5px] border-glass-edge ${
              isTouchCompact()
                ? "rounded-[18px] px-3.5 py-2"
                : "max-w-[960px] rounded-[14px] px-3.5 py-2"
            }`}
            style={glassOverlayStyle("menu")}
          >
            <Text
              role="header"
              class={`${TYPE.bodySmall} font-medium text-popover-foreground flex-1 min-w-0 truncate`}
              style={{ numberOfLines: 1 }}
            >
              {payload()?.label || "Image"}
            </Text>

            <If
              when={isTouchCompact()}
              else={
                <View class="flex-row items-center gap-1 flex-none">
                  <If when={Boolean(imageSrc() && props.host)}>
                    <IconButton
                      testID="session-lightbox-copy"
                      icon="copy"
                      size="md"
                      tone="muted"
                      label={trCommon(props.host, "media-image-copy", "Copy image")}
                      onPress={() => {
                        const src = imageSrc();
                        if (src && props.host) {
                          props.host.daemon.copyText(src);
                        }
                      }}
                    />
                  </If>
                  <IconButton
                    testID="session-lightbox-close"
                    icon="close"
                    size="md"
                    tone="muted"
                    label={trCommon(props.host, "common-close", "Close")}
                    onPress={closeImageLightbox}
                  />
                </View>
              }
            >
              <View class="flex-row items-center gap-2 flex-none">
                <If when={Boolean(imageSrc() && props.host)}>
                  <BaseButton
                    testID="session-lightbox-copy"
                    hitSlop={mobileIconHitSlop(36)}
                    accessibilityLabel={trCommon(props.host, "media-image-copy", "Copy image")}
                    onPress={() => {
                      const src = imageSrc();
                      if (src && props.host) {
                        props.host.daemon.copyText(src);
                      }
                    }}
                    class={`w-[36px] h-[36px] flex-none items-center justify-center focus-visible:outline-2 focus-visible:outline-ring ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
                    style={{ boxShadow: glassShadow() }}
                  >
                    <Icon name="copy" size={RESPONSIVE.mobileIconSm} tintColor={token("icon")} />
                  </BaseButton>
                </If>
                <BaseButton
                  testID="session-lightbox-close"
                  hitSlop={mobileIconHitSlop(36)}
                  accessibilityLabel={trCommon(props.host, "common-close", "Close")}
                  onPress={closeImageLightbox}
                  class={`w-[36px] h-[36px] flex-none items-center justify-center focus-visible:outline-2 focus-visible:outline-ring ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
                  style={{ boxShadow: glassShadow() }}
                >
                  <Icon name="close" size={RESPONSIVE.mobileIconSm} tintColor={token("icon")} />
                </BaseButton>
              </View>
            </If>
          </View>
        </View>

        <View
          class={`flex-1 min-w-0 min-h-0 items-center justify-center ${
            isTouchCompact() ? "p-3" : "p-6"
          }`}
          style={{
            paddingBottom: isTouchCompact() ? Math.max(16, safeArea().bottom + 12) : 24,
            pointerEvents: "box-none",
            zIndex: 1,
          }}
        >
          <View
            class="items-center justify-center"
            style={{
              maxWidth: maxImageWidth(),
              maxHeight: maxImageHeight(),
            }}
            onPress={() => {}}
          >
            <If
              when={Boolean(imageSrc())}
              else={
                <View
                  class="rounded-[14px] border-[0.5px] border-glass-edge px-5 py-4"
                  style={glassOverlayStyle("menu")}
                >
                  <Text class={`${TYPE.bodySmall} text-popover-foreground`}>
                    Image unavailable
                  </Text>
                </View>
              }
            >
              <Image
                src={imageSrc() ?? ""}
                style={{
                  objectFit: "contain",
                  width: maxImageWidth(),
                  height: maxImageHeight(),
                  maxWidth: maxImageWidth(),
                  maxHeight: maxImageHeight(),
                }}
              />
            </If>
          </View>
        </View>
      </View>
    </BaseDialog>
  );
}
