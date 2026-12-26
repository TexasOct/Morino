// Browser plugin colocated under plugins/browser.
// Uses the plugin's own cross-platform native WebView backend
// (`morino/browser-webview`) and typed backend module (`morino-ui-browser/native`).
//
// Parity metrics from plugins/browser/src/view/browser.rs:
// - browser-body-toolbar: 36px high, px space::SM 8px, py space::XS 4px,
//   gap space::XS 4px, 1px hairline divider.
// - tool_button: 24x24px, shape::CONTROL 8px radius, COMPACT_ICON 12px.
// - address_field: 28px high, PICKER_SEARCH 9px radius, px 8px, 13.5px text.

import { Card, Icon } from "@morino/kit";
import { definePlugin, type MorinoPlugin } from "@morino/sdk";
import { type NativeComponentRef, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { MorinoRuntime } from "morino-client/native";
import { BrowserBackend } from "morino-ui-browser/native";
import { BrowserWebView, type BrowserNavigationEvent } from "./native";

// Plain Map tracks true RetainedLayer mounts without writing signals during render.
const mountCounts = new Map<string, number>();

function extractString(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function extractNavigation(value: unknown): BrowserNavigationEvent {
  if (!value || typeof value !== "object") {
    return { loading: false, canGoBack: false, canGoForward: false };
  }
  const obj = value as Record<string, unknown>;
  return {
    loading: obj.loading === true,
    canGoBack: obj.canGoBack === true,
    canGoForward: obj.canGoForward === true,
  };
}

function BrowserPanelBody(props: { resourceId: string; mountCount: number }) {
  const initialUrl = "https://morino.app";
  const urlInput = signal(initialUrl);
  const currentUrl = signal(initialUrl);
  const editingUrl = signal(false);
  const loading = signal(false);
  const canBack = signal(false);
  const canForward = signal(false);
  const webviewUnavailable = signal(false);
  const navError = signal<string | null>(null);
  const pageTitle = signal("Browser");
  const copied = signal(false);
  let copyResetTimer: number | undefined;
  let webViewRef: NativeComponentRef | null = null;

  const sendCommand = (name: string, args: unknown = null) => {
    webViewRef?.command(name, args);
  };

  const goTo = (raw: string) => {
    try {
      const state = BrowserBackend.navigate(props.resourceId, raw);
      navError.set(null);
      editingUrl.set(false);
      urlInput.set(state.url);
      currentUrl.set(state.url);
      if (state.title) pageTitle.set(state.title);
      if (!state.webviewAvailable) {
        webviewUnavailable.set(true);
        return;
      }
      sendCommand("load", state.url);
    } catch (err) {
      navError.set(err instanceof Error ? err.message : String(err));
    }
  };

  const copyUrl = () => {
    MorinoRuntime.copyText(currentUrl());
    copied.set(true);
    if (copyResetTimer !== undefined) clearTimeout(copyResetTimer);
    copyResetTimer = setTimeout(() => {
      copyResetTimer = undefined;
      copied.set(false);
    }, 1500);
  };

  const syncUrlFromEngine = (raw: string) => {
    if (!raw) return;
    currentUrl.set(raw);
    if (!editingUrl()) {
      urlInput.set(raw);
    }
  };

  return (
    <View
      testID={`browser-mounts-${props.mountCount}`}
      class="flex-1 flex-col min-w-0 min-h-0"
    >
      {/* browser-body-toolbar: 36px high, px-2 (8px), py-1 (4px), gap-1 (4px), 1px hairline */}
      <View class="flex-none border-b border-border/40 bg-chrome/40">
        <View class="flex-row items-center gap-1 px-2 py-1" style={{ height: 36 }}>
          <BaseButton
            accessibilityLabel="Back"
            disabled={!canBack() || webviewUnavailable()}
            onPress={() => sendCommand("back")}
            class={`h-6 w-6 items-center justify-center rounded-[8px] ${
              canBack() && !webviewUnavailable() ? "hover:bg-hover/70" : "opacity-45"
            }`}
          >
            <Icon name="chevron-left" size={12} tintColor={token("muted-foreground")} />
          </BaseButton>
          <BaseButton
            accessibilityLabel="Forward"
            disabled={!canForward() || webviewUnavailable()}
            onPress={() => sendCommand("forward")}
            class={`h-6 w-6 items-center justify-center rounded-[8px] ${
              canForward() && !webviewUnavailable() ? "hover:bg-hover/70" : "opacity-45"
            }`}
          >
            <Icon name="chevron-right" size={12} tintColor={token("muted-foreground")} />
          </BaseButton>
          <BaseButton
            accessibilityLabel={loading() ? "Stop" : "Reload"}
            disabled={webviewUnavailable()}
            onPress={() => sendCommand(loading() ? "stop" : "reload")}
            class={`h-6 w-6 items-center justify-center rounded-[8px] ${
              !webviewUnavailable() ? "hover:bg-hover/70" : "opacity-45"
            }`}
          >
            <Icon
              name={loading() ? "circle-x" : "refresh"}
              size={12}
              tintColor={token("muted-foreground")}
            />
          </BaseButton>
          <BaseButton
            accessibilityLabel="Hard Reload"
            disabled={webviewUnavailable()}
            onPress={() => sendCommand("hardReload")}
            class={`h-6 px-1.5 items-center justify-center rounded-[8px] ${
              !webviewUnavailable() ? "hover:bg-hover/70" : "opacity-45"
            }`}
          >
            <Text class="text-[10px] font-medium text-muted-foreground">↻!</Text>
          </BaseButton>
          <View class="flex-1 min-w-0">
            <Input
              testID="browser-url-input"
              value={urlInput()}
              placeholder="https://..."
              accessibilityLabel="Browser URL"
              onChange={({ value }) => {
                editingUrl.set(true);
                urlInput.set(value);
              }}
              onBlur={() => editingUrl.set(false)}
              onSubmit={() => goTo(urlInput())}
              class="h-7 min-h-7 w-full rounded-[9px] bg-inset/60 px-2 text-[13.5px] text-foreground hover:bg-hover/60 focus:bg-pane"
            />
          </View>
          <BaseButton
            accessibilityLabel="Web Inspector"
            disabled={webviewUnavailable()}
            onPress={() => sendCommand("devTools")}
            class={`h-6 w-6 items-center justify-center rounded-[8px] ${
              !webviewUnavailable() ? "hover:bg-hover/70" : "opacity-45"
            }`}
          >
            <Icon name="code" size={12} tintColor={token("muted-foreground")} />
          </BaseButton>
          <BaseButton
            accessibilityLabel="Clear Site Data"
            disabled={webviewUnavailable()}
            onPress={() => sendCommand("clearSiteData")}
            class={`h-6 w-6 items-center justify-center rounded-[8px] ${
              !webviewUnavailable() ? "hover:bg-hover/70" : "opacity-45"
            }`}
          >
            <Icon name="trash" size={12} tintColor={token("muted-foreground")} />
          </BaseButton>
          <BaseButton
            accessibilityLabel={copied() ? "URL copied" : "Copy URL"}
            onPress={copyUrl}
            class={`flex-row items-center gap-1 h-6 px-2 rounded-[8px] border ${
              copied()
                ? "bg-inset border-status-done/45"
                : "bg-inset/55 border-border/40 hover:bg-hover/70"
            }`}
          >
            <Icon
              name={copied() ? "check" : "globe"}
              size={12}
              tintColor={token(copied() ? "status-done" : "muted-foreground")}
            />
            <Text
              class={`text-[11px] font-medium ${
                copied() ? "text-status-done" : "text-muted-foreground"
              }`}
            >
              {copied() ? "Copied" : "Copy URL"}
            </Text>
          </BaseButton>
          <BaseButton
            testID="browser-go-button"
            accessibilityLabel="Go"
            onPress={() => goTo(urlInput())}
            class="h-7 px-[9px] items-center justify-center rounded-[8px] bg-primary hover:opacity-90 active:opacity-80 focus-visible:outline-2 focus-visible:outline-ring"
          >
            <Text class="text-[11px] font-medium text-primary-foreground">Go</Text>
          </BaseButton>
        </View>
      </View>

      <If when={navError()}>
        {(err) => (
          <View class="mx-2 mt-2 rounded-[12px] bg-inset px-3 py-2 border border-border/45 flex-row items-center gap-2">
            <Icon name="alert-circle" size={12} tintColor={token("status-warning")} />
            <Text class="text-[11px] text-status-warning">{err()}</Text>
          </View>
        )}
      </If>

      {/* Retained native WebView slot (8px SM body inset) */}
      <View class="flex-1 flex-col min-w-0 min-h-0 p-2">
        <Card
          testID="browser-webview-slot"
          surface="inset"
          class="flex-1 flex-col min-w-0 min-h-0 overflow-hidden border-border/45"
        >
          <If
            when={!webviewUnavailable()}
            else={
              <View class="flex-1 items-center justify-center p-6 gap-2.5">
                <View class="h-10 w-10 items-center justify-center rounded-[12px] bg-pane border border-border/45">
                  <Icon name="globe" size={20} tintColor={token("foreground")} />
                </View>
                <Text class="text-[14px] font-semibold text-foreground">{pageTitle()}</Text>
                <Text class="text-[12px] text-muted-foreground">{currentUrl()}</Text>
                <Text class="text-[11.5px] text-muted-foreground/80">
                  WebView rendering is unavailable on this platform.
                </Text>
              </View>
            }
          >
            <BrowserWebView
              ref={(el) => {
                webViewRef = el;
              }}
              initialUrl={initialUrl}
              class="flex-1 min-w-0 min-h-0"
              onUnavailable={() => webviewUnavailable.set(true)}
              onAddress={(raw) => syncUrlFromEngine(extractString(raw))}
              onLoaded={(raw) => {
                navError.set(null);
                syncUrlFromEngine(extractString(raw));
              }}
              onTitle={(raw) => {
                const title = extractString(raw).trim();
                if (title) pageTitle.set(title);
              }}
              onNavigation={(raw) => {
                const nav = extractNavigation(raw);
                loading.set(nav.loading);
                canBack.set(nav.canGoBack);
                canForward.set(nav.canGoForward);
              }}
              onError={(raw) => {
                const message = extractString(raw).trim();
                if (message) navError.set(message);
              }}
              onPopup={(raw) => {
                const target = extractString(raw).trim();
                if (target && target !== "about:blank") {
                  goTo(target);
                }
              }}
            />
          </If>
        </Card>
      </View>
    </View>
  );
}

export const browserPlugin: MorinoPlugin = definePlugin({
  id: "browser",
  name: "Browser",
  rustBackend: {
    id: "browser",
    requiredCapabilities: ["webview-native-view", "browser-links-rpc"],
  },
  panels: [
    {
      kind: "browser",
      slot: "tiling",
      mountMode: "retained",
      title: "Browser",
      icon: "globe",
      closeOrderWeight: 50,
      requiresBackend: false,
      headerDivider: "hairline",
      render(ctx) {
        const id = ctx.instance().id;
        const count = (mountCounts.get(id) ?? 0) + 1;
        mountCounts.set(id, count);
        return <BrowserPanelBody resourceId={id} mountCount={count} />;
      },
    },
  ],
  addMenu: [
    {
      id: "browser.new",
      panelKind: "browser",
      section: "profile",
      order: 20,
      icon: "globe",
      label: "Browser",
    },
  ],
});

export default browserPlugin;
