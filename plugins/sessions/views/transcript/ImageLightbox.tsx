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
import {
  effect,
  Image,
  linkedSignal,
  PanResponder,
  platform,
  reduceMotion,
  safeArea,
  Scroll,
  Text,
  token,
  View,
  windowSize,
  type KeyEvent,
  type PressEvent,
  type ScrollEvent,
  type ScrollRef,
  type ViewRef,
  type WheelEvent,
} from "nsh";
import { Button as BaseButton, Dialog as BaseDialog } from "nsh/base";
import { mobileIconHitSlop } from "../message/styles";
import { trCommon } from "../state/i18n";
import {
  activeLightbox,
  closeImageLightbox,
  getCachedImageDataUri,
} from "../state/store";
import {
  anchoredZoomTarget,
  clampZoomScale,
  fitImageSize,
  LIGHTBOX_ARROW_PAN_STEP,
  LIGHTBOX_DOUBLE_TAP_ZOOM,
  LIGHTBOX_MAX_ZOOM,
  LIGHTBOX_MIN_ZOOM_DESKTOP,
  LIGHTBOX_MIN_ZOOM_MOBILE,
  LIGHTBOX_STEP_FACTOR,
  wheelZoomFactor,
  type LightboxPoint,
  type LightboxSize,
} from "./lightboxZoom";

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

  const payloadKey = () => {
    const p = payload();
    if (!p) return "";
    return `${p.src ?? ""}|${p.sessionKeyJson ?? ""}|${p.sectionKey ?? ""}`;
  };

  const minZoom = () =>
    platform.desktop ? LIGHTBOX_MIN_ZOOM_DESKTOP : LIGHTBOX_MIN_ZOOM_MOBILE;

  const viewport = (): LightboxSize => ({
    width: Math.max(1, windowSize().width),
    height: Math.max(1, windowSize().height),
  });

  const maxImageWidth = () =>
    Math.max(200, viewport().width - (isTouchCompact() ? 24 : 80));
  const maxImageHeight = () =>
    Math.max(
      200,
      viewport().height -
        (isTouchCompact() ? safeArea().top + safeArea().bottom + 108 : 116),
    );

  const naturalSize = linkedSignal<LightboxSize | null>(() => {
    payloadKey();
    return null;
  });
  const zoomScale = linkedSignal(() => {
    payloadKey();
    return 1;
  });
  const dragging = linkedSignal(() => {
    payloadKey();
    return false;
  });

  let scrollRef: ScrollRef | null = null;
  let stageRef: ViewRef | null = null;
  let desiredScale = 1;
  let scrollOffset: LightboxPoint = { x: 0, y: 0 };
  let dragStartOffset: LightboxPoint = { x: 0, y: 0 };

  const frameSize = () =>
    fitImageSize(naturalSize(), maxImageWidth(), maxImageHeight());

  const frameOrigin = (): LightboxPoint => {
    const vp = viewport();
    const fs = frameSize();
    return {
      x: Math.max(0, (vp.width - fs.width) / 2),
      y: Math.max(0, (vp.height - fs.height) / 2),
    };
  };

  const zoomPercentLabel = () => `${Math.round(zoomScale() * 100)}%`;

  const applyZoom = (
    rawScale: number,
    target?: LightboxPoint,
    animated = false,
  ) => {
    const next = clampZoomScale(rawScale, minZoom());
    const vp = viewport();
    const maxX = Math.max(0, vp.width * next - vp.width);
    const maxY = Math.max(0, vp.height * next - vp.height);
    desiredScale = next;
    zoomScale.set(next);
    if (target && next > 1) {
      scrollOffset = {
        x: Math.max(0, Math.min(maxX, target.x * next - vp.width / 2)),
        y: Math.max(0, Math.min(maxY, target.y * next - vp.height / 2)),
      };
      scrollRef?.zoomTo({
        scale: next,
        x: target.x,
        y: target.y,
        animated,
      });
    } else {
      scrollOffset = { x: maxX / 2, y: maxY / 2 };
      scrollRef?.zoomTo({ scale: next, animated });
    }
  };

  const resetZoom = (animated = !reduceMotion()) => {
    applyZoom(1, undefined, animated);
  };

  const stepZoom = (factor: number) => {
    const next = clampZoomScale(desiredScale * factor, minZoom());
    if (Math.abs(next - desiredScale) < 0.0001) return;
    const vp = viewport();
    const center =
      desiredScale > 1.001 && next > 1
        ? {
            x: (scrollOffset.x + vp.width / 2) / desiredScale,
            y: (scrollOffset.y + vp.height / 2) / desiredScale,
          }
        : undefined;
    applyZoom(next, center, !reduceMotion());
  };

  const panBy = (dx: number, dy: number) => {
    if (desiredScale <= 1.01) return;
    const vp = viewport();
    const maxX = Math.max(0, vp.width * desiredScale - vp.width);
    const maxY = Math.max(0, vp.height * desiredScale - vp.height);
    const nextX = Math.max(0, Math.min(maxX, scrollOffset.x + dx));
    const nextY = Math.max(0, Math.min(maxY, scrollOffset.y + dy));
    scrollOffset = { x: nextX, y: nextY };
    scrollRef?.scrollTo({ x: nextX, y: nextY, animated: false });
  };

  effect(() => {
    const key = payloadKey();
    desiredScale = 1;
    scrollOffset = { x: 0, y: 0 };
    if (!key) return;
    queueMicrotask(() => {
      scrollRef?.zoomTo({ scale: 1, animated: false });
      if (platform.desktop) {
        stageRef?.focus();
      }
    });
  });

  const handleScroll = (e: ScrollEvent) => {
    scrollOffset = { x: e.offset.x, y: e.offset.y };
    if (Number.isFinite(e.zoomScale) && e.zoomScale > 0) {
      desiredScale = e.zoomScale;
      zoomScale.set(e.zoomScale);
    }
  };

  const handleBackdropPress = (e: PressEvent) => {
    if (e.clickCount <= 1 && zoomScale() <= 1.02) {
      closeImageLightbox();
    }
  };

  const handleDoubleActivate = (localPos: LightboxPoint) => {
    const animated = !reduceMotion();
    if (Math.abs(desiredScale - 1) > 0.05) {
      applyZoom(1, undefined, animated);
      return;
    }
    const origin = frameOrigin();
    applyZoom(
      LIGHTBOX_DOUBLE_TAP_ZOOM,
      { x: origin.x + localPos.x, y: origin.y + localPos.y },
      animated,
    );
  };

  const handleImagePress = (e: PressEvent) => {
    if (e.clickCount >= 2) {
      handleDoubleActivate(e.position);
    }
  };

  const handleImageWheel = (e: WheelEvent) => {
    const factor = wheelZoomFactor(e.delta.y, e.deltaMode);
    if (factor === 1) return;
    const origin = frameOrigin();
    const nextScale = clampZoomScale(desiredScale * factor, minZoom());
    if (Math.abs(nextScale - desiredScale) < 0.0001) return;
    const target = anchoredZoomTarget(
      { x: origin.x + e.position.x, y: origin.y + e.position.y },
      { x: e.pagePosition.x, y: e.pagePosition.y },
      viewport(),
      nextScale,
    );
    applyZoom(nextScale, target, false);
  };

  const handleStageWheel = (e: WheelEvent) => {
    if (zoomScale() > 1.02) return;
    const factor = wheelZoomFactor(e.delta.y, e.deltaMode);
    if (factor === 1) return;
    const nextScale = clampZoomScale(desiredScale * factor, minZoom());
    if (Math.abs(nextScale - desiredScale) < 0.0001) return;
    applyZoom(nextScale, undefined, false);
  };

  const handleKeyDown = (e: KeyEvent) => {
    if (e.isComposing || e.modifiers.platform || e.modifiers.control || e.modifiers.alt) {
      return;
    }
    switch (e.key) {
      case "+":
      case "=":
        stepZoom(LIGHTBOX_STEP_FACTOR);
        break;
      case "-":
      case "_":
        stepZoom(1 / LIGHTBOX_STEP_FACTOR);
        break;
      case "0":
        resetZoom();
        break;
      case "ArrowLeft":
        panBy(-LIGHTBOX_ARROW_PAN_STEP, 0);
        break;
      case "ArrowRight":
        panBy(LIGHTBOX_ARROW_PAN_STEP, 0);
        break;
      case "ArrowUp":
        panBy(0, -LIGHTBOX_ARROW_PAN_STEP);
        break;
      case "ArrowDown":
        panBy(0, LIGHTBOX_ARROW_PAN_STEP);
        break;
      default:
        break;
    }
  };

  const panResponder = PanResponder.create({
    onMoveShouldSetPanResponder: (_e, g) =>
      platform.desktop &&
      desiredScale > 1.01 &&
      Math.hypot(g.dx, g.dy) >= 3,
    onPanResponderGrant: () => {
      dragStartOffset = { ...scrollOffset };
      dragging.set(true);
    },
    onPanResponderMove: (_e, g) => {
      const vp = viewport();
      const maxX = Math.max(0, vp.width * desiredScale - vp.width);
      const maxY = Math.max(0, vp.height * desiredScale - vp.height);
      const nextX = Math.max(0, Math.min(maxX, dragStartOffset.x - g.dx));
      const nextY = Math.max(0, Math.min(maxY, dragStartOffset.y - g.dy));
      scrollOffset = { x: nextX, y: nextY };
      scrollRef?.scrollTo({ x: nextX, y: nextY, animated: false });
    },
    onPanResponderRelease: () => dragging.set(false),
    onPanResponderTerminate: () => dragging.set(false),
    onPanResponderTerminationRequest: () => false,
  });

  const frameCursor = () => {
    if (!platform.desktop) return undefined;
    if (dragging()) return "grabbing" as const;
    if (zoomScale() > 1.01) return "grab" as const;
    return undefined;
  };

  return (
    <BaseDialog
      testID="session-image-lightbox"
      open={isOpen()}
      onOpenChange={(e) => {
        if (!e.open) closeImageLightbox();
      }}
      closeOnEscape
      closeOnBackdropPress
      closeOnSwipe={isTouchCompact() && zoomScale() <= 1.02}
      accessibilityLabel={payload()?.label || "Image"}
      animation="fade"
      backdropClass="bg-black/85"
      class="m-0 flex-col w-full h-full max-w-full max-h-full rounded-none overflow-hidden"
      style={{
        width: viewport().width,
        height: viewport().height,
        backgroundColor: "transparent",
      }}
    >
      <View
        ref={(el) => {
          stageRef = el;
        }}
        testID="session-lightbox-stage"
        focusable={platform.desktop}
        onKeyDown={platform.desktop ? handleKeyDown : undefined}
        onWheel={platform.desktop ? handleStageWheel : undefined}
        class="relative flex-1 w-full h-full min-w-0 min-h-0"
      >
        <If
          when={Boolean(imageSrc())}
          else={
            <>
              <View
                testID="session-lightbox-backdrop"
                class="absolute inset-0"
                onPress={closeImageLightbox}
              />
              <View
                class="absolute inset-0 items-center justify-center"
                style={{ pointerEvents: "box-none", zIndex: 1 }}
              >
                <View
                  class="rounded-[14px] border-[0.5px] border-glass-edge px-5 py-4"
                  style={glassOverlayStyle("dialog")}
                >
                  <Text class={`${TYPE.bodySmall} text-popover-foreground`}>
                    Image unavailable
                  </Text>
                </View>
              </View>
            </>
          }
        >
          <Scroll
            ref={(el) => {
              scrollRef = el;
            }}
            testID="session-lightbox-scroll"
            minimumZoomScale={minZoom()}
            maximumZoomScale={LIGHTBOX_MAX_ZOOM}
            bouncesZoom
            centerContent
            zoomable
            scrollbar={false}
            scrollEventThrottle={16}
            onScroll={handleScroll}
            class="absolute inset-0"
            style={{
              width: viewport().width,
              height: viewport().height,
              zIndex: 1,
            }}
          >
            <View
              testID="session-lightbox-content"
              class="relative items-center justify-center"
              style={{
                width: viewport().width,
                height: viewport().height,
              }}
              onPress={handleBackdropPress}
            >
              <View
                testID="session-lightbox-backdrop"
                class="absolute inset-0"
                onPress={handleBackdropPress}
              />
              <View
                testID="session-lightbox-image-frame"
                class="rounded-none overflow-hidden"
                style={{
                  width: frameSize().width,
                  height: frameSize().height,
                  borderRadius: 0,
                  cursor: frameCursor(),
                }}
                onPress={handleImagePress}
                onWheel={platform.desktop ? handleImageWheel : undefined}
                {...(platform.desktop ? panResponder.panHandlers : {})}
              >
                <Image
                  testID="session-lightbox-image"
                  src={imageSrc() ?? ""}
                  class="rounded-none"
                  style={{
                    borderRadius: 0,
                    objectFit: "contain",
                    width: frameSize().width,
                    height: frameSize().height,
                  }}
                  onLoad={(e) => {
                    if (e.size.width > 0 && e.size.height > 0) {
                      naturalSize.set(e.size);
                    }
                  }}
                />
              </View>
            </View>
          </Scroll>
        </If>

        <View
          class="absolute top-0 left-0 right-0 flex-row items-center justify-center"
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
            style={glassOverlayStyle("dialog")}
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
                  <If when={Boolean(imageSrc())}>
                    <IconButton
                      testID="session-lightbox-zoom-out"
                      icon="minus"
                      size="md"
                      tone="muted"
                      disabled={zoomScale() <= minZoom() + 0.005}
                      label={trCommon(props.host, "media-image-zoom-out", "Zoom out")}
                      onPress={() => stepZoom(1 / LIGHTBOX_STEP_FACTOR)}
                    />
                    <BaseButton
                      testID="session-lightbox-zoom-reset"
                      accessibilityLabel={trCommon(props.host, "media-image-fit", "Fit")}
                      onPress={() => resetZoom()}
                      class={`h-7 min-w-[46px] px-1.5 rounded-[7px] items-center justify-center hover:bg-hover active:bg-hover focus-visible:outline-2 focus-visible:outline-ring ${MOTION_CLASS.iconButton}`}
                    >
                      <Text
                        class={`${TYPE.bodySmall} text-popover-foreground`}
                        style={{ fontVariant: ["tabular-nums"] }}
                      >
                        {zoomPercentLabel()}
                      </Text>
                    </BaseButton>
                    <IconButton
                      testID="session-lightbox-zoom-in"
                      icon="plus"
                      size="md"
                      tone="muted"
                      disabled={zoomScale() >= LIGHTBOX_MAX_ZOOM - 0.005}
                      label={trCommon(props.host, "media-image-zoom-in", "Zoom in")}
                      onPress={() => stepZoom(LIGHTBOX_STEP_FACTOR)}
                    />
                    <View class="w-px h-4 bg-border/60 mx-0.5" />
                  </If>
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
                <If when={Boolean(imageSrc()) && Math.abs(zoomScale() - 1) > 0.03}>
                  <BaseButton
                    testID="session-lightbox-zoom-reset"
                    hitSlop={mobileIconHitSlop(36)}
                    accessibilityLabel={trCommon(props.host, "media-image-fit", "Fit")}
                    onPress={() => resetZoom()}
                    class={`h-[36px] px-2.5 flex-none items-center justify-center focus-visible:outline-2 focus-visible:outline-ring ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
                    style={{ boxShadow: glassShadow() }}
                  >
                    <Text
                      class={`${TYPE.bodySmall} text-popover-foreground`}
                      style={{ fontVariant: ["tabular-nums"] }}
                    >
                      {zoomPercentLabel()}
                    </Text>
                  </BaseButton>
                </If>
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
      </View>
    </BaseDialog>
  );
}
