import { nativeComponent } from "nsh";

/**
 * Retained native Chromium browser view registered by the Rust host
 * (`morino_ui_browser::component::CHROMIUM_COMPONENT`).
 */
export const ChromiumNativeView = nativeComponent<
  { initialUrl: string },
  Record<"unavailable" | "address" | "title" | "navigation" | "loaded" | "error", unknown>
>("chromium-browser", {
  props: ["initialUrl"],
  events: ["unavailable", "address", "title", "navigation", "loaded", "error"],
});
