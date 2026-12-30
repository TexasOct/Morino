import { glassOverlayStyle, IconButton, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Image, Text, View } from "nsh";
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
        style={{ zIndex: 80 }}
        onKeyDown={(e) => {
          if (e.key === "Escape") closeImageLightbox();
        }}
      >
        <View
          class="absolute inset-0 bg-black/75"
          onPress={closeImageLightbox}
        />
        <View
          class="relative w-full max-w-[960px] max-h-[90%] flex-col overflow-hidden rounded-[16px]"
          style={glassOverlayStyle("dialog")}
        >
          <View class="flex-row items-center justify-between gap-3 border-b border-border/45 px-4 py-2.5">
            <Text
              class={`${TYPE.bodySmall} font-medium text-popover-foreground flex-1 truncate`}
              style={{ numberOfLines: 1 }}
            >
              {payload()?.label || "Image"}
            </Text>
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
