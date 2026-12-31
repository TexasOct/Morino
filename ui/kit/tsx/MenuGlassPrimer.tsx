import { cleanup, platform, signal, View, type ViewRef } from "nsh";
import { isOverlayGlassActive } from "./tokens";

const IS_MAC_LIQUID_GLASS =
  platform.os === "macos" && parseInt(platform.version, 10) >= 26;

/**
 * Primes a macOS 26+ `NshPopupPanel` into active Liquid Glass on first layout.
 *
 * AppKit draws `NSGlassEffectView` inactive until its hosting `NSPanel` becomes
 * key. Calling `focus()` then immediately `blur()` moves key status onto the
 * panel while keeping first responder on the panel itself (matching NSH's
 * leave-item behavior), so hover never flashes the glass tint or rim highlight.
 */
export function MenuGlassPrimer() {
  if (!IS_MAC_LIQUID_GLASS || !isOverlayGlassActive()) {
    return null;
  }
  const active = signal(true);
  let nodeRef: ViewRef | null = null;
  let primed = false;
  let fallbackTimer: ReturnType<typeof setTimeout> | null = null;

  const clearTimer = () => {
    if (fallbackTimer !== null) {
      clearTimeout(fallbackTimer);
      fallbackTimer = null;
    }
  };
  cleanup(clearTimer);

  return (
    <If when={active()}>
      <View
        ref={(node) => {
          nodeRef = node;
        }}
        focusable
        accessibilityElementsHidden
        class="absolute top-0 left-0 w-px h-px opacity-0"
        onLayout={() => {
          if (primed || !nodeRef) return;
          primed = true;
          nodeRef.focus();
          fallbackTimer = setTimeout(() => {
            fallbackTimer = null;
            active.set(false);
          }, 120);
        }}
        onFocus={() => {
          nodeRef?.blur();
        }}
        onBlur={() => {
          clearTimer();
          active.set(false);
        }}
      />
    </If>
  );
}
