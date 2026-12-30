import { nativeComponent } from "nsh";

export interface BrowserNavigationEvent {
  loading: boolean;
  canGoBack: boolean;
  canGoForward: boolean;
}

/**
 * Retained cross-platform native WebView registered by the browser plugin
 * through `NativeViewRegistrar` (`morino_ui_browser::component::WEBVIEW_COMPONENT`).
 */
export const BrowserWebView = nativeComponent<
  { initialUrl: string },
  {
    unavailable: unknown;
    address: string;
    title: string;
    navigation: BrowserNavigationEvent;
    loaded: string;
    error: string;
    popup: string;
    close: unknown;
    focused: unknown;
  }
>("morino/browser-webview", {
  props: ["initialUrl"],
  events: [
    "unavailable",
    "address",
    "title",
    "navigation",
    "loaded",
    "error",
    "popup",
    "close",
    "focused",
  ],
});
