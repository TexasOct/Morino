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
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Image, safeArea, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { mobileIconHitSlop } from "../message/styles";
import { trCommon } from "../state/i18n";
import {
  activeLightbox,
  closeImageLightbox,
  getCachedImageDataUri,
} from "../state/store";

/** Full-screen modal image viewer shared by user attachment strips and markdown images. */
export function ImageLightbox(props: { host?: HostContext }) {
  const payload = () => activeLightbox();
  const imageSrc = () => {
    const p = payload();
    if (!p) return null;
    if (p.src) return p.src;
    return getCachedImageDataUri(p.sessionKeyJson, p.sectionKey);
  };

  return (
    <If when={Boolean(payload())}>
      <View
        testID="session-image-lightbox"
        class="absolute inset-0 items-center justify-center p-4"
        style={
          isTouchCompact()
            ? {
                zIndex: 80,
                paddingTop: Math.max(16, safeArea().top + 8),
                paddingBottom: Math.max(16, safeArea().bottom + 8),
              }
            : { zIndex: 80 }
        }
        onKeyDown={(e) => {
          if (e.key === "Escape") closeImageLightbox();
        }}
      >
        <View
          class="absolute inset-0 bg-black/75"
          onPress={closeImageLightbox}
        />
        <View
          class={`relative w-full max-w-[960px] max-h-[90%] flex-col overflow-hidden ${
            isTouchCompact() ? "rounded-[20px]" : "rounded-[16px]"
          }`}
          style={glassOverlayStyle("dialog")}
        >
          <View class="flex-row items-center justify-between gap-3 border-b border-border/45 px-4 py-2.5">
            <Text
              class={`${TYPE.bodySmall} font-medium text-popover-foreground flex-1 truncate`}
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
                    class={`w-[36px] h-[36px] flex-none items-center justify-center ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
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
                  class={`w-[36px] h-[36px] flex-none items-center justify-center ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
                  style={{ boxShadow: glassShadow() }}
                >
                  <Icon name="close" size={RESPONSIVE.mobileIconSm} tintColor={token("icon")} />
                </BaseButton>
              </View>
            </If>
          </View>

          <View class="flex-1 min-h-[240px] items-center justify-center bg-inset p-4">
            <If
              when={Boolean(imageSrc())}
              else={
                <Text class={`${TYPE.bodySmall} text-muted-foreground`}>
                  Image unavailable
                </Text>
              }
            >
              <Image
                src={imageSrc() ?? ""}
                style={{ objectFit: "contain", maxHeight: 520 }}
                class="w-full h-full"
              />
            </If>
          </View>
        </View>
      </View>
    </If>
  );
}
