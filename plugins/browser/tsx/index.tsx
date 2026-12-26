// Browser plugin colocated under plugins/browser.
// Uses the plugin's own cross-platform native WebView backend
// (`morino/browser-webview`) and typed backend module (`morino-ui-browser/native`).
//
// All browser navigation controls live in the custom pane header
// (`renderHeaderLeading` and `renderHeaderActions`); the body renders only the
// empty state, optional dismissible error banner, and the native WebView.

import { Icon } from "@morino/kit";
import { definePlugin, type MorinoPlugin, type PanelRenderContext } from "@morino/sdk";
import { type NativeComponentRef, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { MorinoRuntime } from "morino-client/native";
import { BrowserBackend } from "morino-ui-browser/native";
import { BrowserWebView, type BrowserNavigationEvent } from "./native";

const HEADER_URL_MIN = 140;
const HEADER_URL_MAX = 420;
const HEADER_URL_DEFAULT = 260;
const HEADER_URL_RESERVE = 360;
const COMPACT_ACTIONS_BREAKPOINT = 480;

// Plain Maps track per-instance mounts and controllers without writing signals during render.
const mountCounts = new Map<string, number>();
const controllers = new Map<string, BrowserTabController>();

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

class BrowserTabController {
  readonly resourceId: string;
  readonly urlInput = signal("");
  readonly currentUrl = signal("");
  readonly hasNavigated = signal(false);
  readonly editingUrl = signal(false);
  readonly loading = signal(false);
  readonly canBack = signal(false);
  readonly canForward = signal(false);
  readonly webviewUnavailable = signal(false);
  readonly navError = signal<string | null>(null);
  readonly copied = signal(false);
  readonly paneWidth = signal(0);

  webViewRef: NativeComponentRef | null = null;
  private copyResetTimer: number | undefined;

  constructor(resourceId: string) {
    this.resourceId = resourceId;
  }

  private sendCommand(name: string, args: unknown = null) {
    this.webViewRef?.command(name, args);
  }

  goTo(raw: string) {
    const trimmed = raw.trim();
    if (!trimmed) {
      this.navError.set(null);
      return;
    }
    try {
      const state = BrowserBackend.navigate(this.resourceId, trimmed);
      this.navError.set(null);
      this.editingUrl.set(false);
      this.urlInput.set(state.url);
      this.currentUrl.set(state.url);
      if (!state.webviewAvailable) {
        this.webviewUnavailable.set(true);
        return;
      }
      const alreadyMounted = this.webViewRef !== null;
      this.hasNavigated.set(true);
      if (alreadyMounted) {
        this.sendCommand("load", state.url);
      }
    } catch (err) {
      this.navError.set(err instanceof Error ? err.message : String(err));
    }
  }

  back() {
    this.sendCommand("back");
  }

  forward() {
    this.sendCommand("forward");
  }

  reloadOrStop() {
    if (this.loading()) {
      this.sendCommand("stop");
    } else if (this.hasNavigated()) {
      this.sendCommand("reload");
    }
  }

  openDevTools() {
    if (this.hasNavigated() && !this.webviewUnavailable()) {
      this.sendCommand("devTools");
    }
  }

  clearSiteData() {
    if (this.hasNavigated() && !this.webviewUnavailable()) {
      this.sendCommand("clearSiteData");
    }
  }

  copyUrl() {
    const url = this.currentUrl();
    if (!url) return;
    MorinoRuntime.copyText(url);
    this.copied.set(true);
    if (this.copyResetTimer !== undefined) clearTimeout(this.copyResetTimer);
    this.copyResetTimer = setTimeout(() => {
      this.copyResetTimer = undefined;
      this.copied.set(false);
    }, 1500);
  }

  syncUrlFromEngine(raw: string) {
    if (!raw || raw === "about:blank") return;
    this.currentUrl.set(raw);
    if (!this.editingUrl()) {
      this.urlInput.set(raw);
    }
  }

  dispose() {
    if (this.copyResetTimer !== undefined) {
      clearTimeout(this.copyResetTimer);
      this.copyResetTimer = undefined;
    }
    this.webViewRef = null;
  }
}

function getController(resourceId: string): BrowserTabController {
  let controller = controllers.get(resourceId);
  if (!controller) {
    controller = new BrowserTabController(resourceId);
    controllers.set(resourceId, controller);
  }
  return controller;
}

function disposeController(resourceId: string) {
  const controller = controllers.get(resourceId);
  if (controller) {
    controller.dispose();
    controllers.delete(resourceId);
  }
  mountCounts.delete(resourceId);
  BrowserBackend.closeInstance(resourceId);
}

function headerButtonClass(enabled: boolean): string {
  return `h-7 w-7 items-center justify-center rounded-full focus-visible:outline-2 focus-visible:outline-ring ${
    enabled ? "hover:bg-foreground/7" : "opacity-40"
  }`;
}

function BrowserHeaderLeading(props: { ctx: PanelRenderContext }) {
  const ctrl = getController(props.ctx.instance().id);
  const tr = (key: string) => props.ctx.host.i18n.tr(key);
  const addressWidth = () => {
    const w = ctrl.paneWidth();
    if (w <= 0) return HEADER_URL_DEFAULT;
    return Math.max(HEADER_URL_MIN, Math.min(HEADER_URL_MAX, w - HEADER_URL_RESERVE));
  };
  const navEnabled = () => ctrl.hasNavigated() && !ctrl.webviewUnavailable();
  const canBack = () => navEnabled() && ctrl.canBack();
  const canForward = () => navEnabled() && ctrl.canForward();

  return (
    <View
      testID="browser-header-leading"
      class="flex-row flex-none items-center gap-1 pl-1"
    >
      <BaseButton
        testID="browser-back"
        accessibilityLabel={tr("browser-back")}
        tooltip={tr("browser-back")}
        disabled={!canBack()}
        onPress={() => ctrl.back()}
        class={headerButtonClass(canBack())}
      >
        <Icon name="arrow-left" size={14} tintColor={token("muted-foreground")} />
      </BaseButton>
      <BaseButton
        testID="browser-forward"
        accessibilityLabel={tr("browser-forward")}
        tooltip={tr("browser-forward")}
        disabled={!canForward()}
        onPress={() => ctrl.forward()}
        class={headerButtonClass(canForward())}
      >
        <Icon name="arrow-right" size={14} tintColor={token("muted-foreground")} />
      </BaseButton>
      <BaseButton
        testID="browser-reload"
        accessibilityLabel={tr(ctrl.loading() ? "browser-stop" : "browser-reload")}
        tooltip={tr(ctrl.loading() ? "browser-stop" : "browser-reload")}
        disabled={!navEnabled()}
        onPress={() => ctrl.reloadOrStop()}
        class={headerButtonClass(navEnabled())}
      >
        <Icon
          name={ctrl.loading() ? "circle-x" : "refresh-cw"}
          size={13}
          tintColor={token("muted-foreground")}
        />
      </BaseButton>
      <View
        class="flex-none min-w-0 pl-0.5"
        style={{ width: addressWidth(), minWidth: HEADER_URL_MIN }}
      >
        <Input
          testID="browser-url-input"
          value={ctrl.urlInput()}
          placeholder={tr("browser-address")}
          accessibilityLabel={tr("browser-address")}
          onFocus={() => {
            void props.ctx.dispatch({
              type: "FocusPanel",
              resource: props.ctx.instance().id,
            });
          }}
          onChange={({ value }) => {
            ctrl.editingUrl.set(true);
            ctrl.urlInput.set(value);
          }}
          onBlur={() => ctrl.editingUrl.set(false)}
          onSubmit={() => ctrl.goTo(ctrl.urlInput())}
          class="h-[28px] min-h-[28px] w-full rounded-full bg-inset/70 px-3 text-[12.5px] text-foreground hover:bg-hover/60 focus:bg-pane"
        />
      </View>
    </View>
  );
}

function BrowserHeaderActions(props: { ctx: PanelRenderContext }) {
  const ctrl = getController(props.ctx.instance().id);
  const canCopy = () => ctrl.currentUrl().length > 0;
  const webviewReady = () => ctrl.hasNavigated() && !ctrl.webviewUnavailable();
  const showClearData = () => {
    const w = ctrl.paneWidth();
    return w === 0 || w >= COMPACT_ACTIONS_BREAKPOINT;
  };

  return (
    <View
      testID="browser-header-actions"
      class="flex-row flex-none items-center gap-0.5"
    >
      <BaseButton
        testID="browser-copy-url"
        accessibilityLabel={ctrl.copied() ? "URL copied" : "Copy URL"}
        tooltip={ctrl.copied() ? "URL copied" : "Copy URL"}
        disabled={!canCopy()}
        onPress={() => ctrl.copyUrl()}
        class={headerButtonClass(canCopy())}
      >
        <Icon
          name={ctrl.copied() ? "check" : "copy"}
          size={14}
          tintColor={token(ctrl.copied() ? "status-done" : "muted-foreground")}
        />
      </BaseButton>
      <If when={showClearData()}>
        <BaseButton
          testID="browser-clear-data"
          accessibilityLabel="Clear Site Data"
          tooltip="Clear Site Data"
          disabled={!webviewReady()}
          onPress={() => ctrl.clearSiteData()}
          class={headerButtonClass(webviewReady())}
        >
          <Icon name="trash" size={14} tintColor={token("muted-foreground")} />
        </BaseButton>
      </If>
      <BaseButton
        testID="browser-devtools"
        accessibilityLabel="Web Inspector"
        tooltip="Web Inspector"
        disabled={!webviewReady()}
        onPress={() => ctrl.openDevTools()}
        class={headerButtonClass(webviewReady())}
      >
        <Icon name="code" size={14} tintColor={token("muted-foreground")} />
      </BaseButton>
    </View>
  );
}

function BrowserPanelBody(props: { ctx: PanelRenderContext; mountCount: number }) {
  const ctrl = getController(props.ctx.instance().id);
  const tr = (key: string) => props.ctx.host.i18n.tr(key);

  return (
    <View
      testID={`browser-mounts-${props.mountCount}`}
      onLayout={(event) => ctrl.paneWidth.set(event.bounds.size.width)}
      class="flex-1 flex-col min-w-0 min-h-0"
    >
      <If when={ctrl.navError()}>
        {(err) => (
          <View
            testID="browser-error-banner"
            class="flex-none mx-2 mt-2 rounded-[10px] bg-inset px-3 py-2 border border-border/45 flex-row items-center gap-2"
          >
            <Icon name="alert-circle" size={13} tintColor={token("status-warning")} />
            <Text class="flex-1 min-w-0 text-[11.5px] text-status-warning">{err()}</Text>
            <BaseButton
              testID="browser-error-dismiss"
              accessibilityLabel="Dismiss"
              onPress={() => ctrl.navError.set(null)}
              class="h-6 w-6 flex-none items-center justify-center rounded-full hover:bg-foreground/7 focus-visible:outline-2 focus-visible:outline-ring"
            >
              <Icon name="close" size={12} tintColor={token("muted-foreground")} />
            </BaseButton>
          </View>
        )}
      </If>

      <View
        testID="browser-webview-slot"
        class="flex-1 flex-col min-w-0 min-h-0"
      >
        <If
          when={!ctrl.webviewUnavailable()}
          else={
            <View class="flex-1 items-center justify-center p-6 gap-2.5 bg-pane">
              <View class="h-10 w-10 items-center justify-center rounded-[12px] bg-inset border border-border/45">
                <Icon name="browser" size={20} tintColor={token("muted-foreground")} />
              </View>
              <Text class="text-[12.5px] text-muted-foreground">
                {tr("browser-unavailable")}
              </Text>
            </View>
          }
        >
          <If
            when={ctrl.hasNavigated()}
            else={
              <View
                testID="browser-empty-state"
                class="flex-1 items-center justify-center p-6 gap-3 bg-pane"
              >
                <View class="h-10 w-10 items-center justify-center rounded-[12px] bg-inset border border-border/45">
                  <Icon name="browser" size={20} tintColor={token("muted-foreground")} />
                </View>
                <Text class="text-[12.5px] text-muted-foreground">
                  {tr("browser-address")}
                </Text>
              </View>
            }
          >
            <BrowserWebView
              ref={(el) => {
                ctrl.webViewRef = el;
              }}
              initialUrl={ctrl.currentUrl()}
              class="flex-1 min-w-0 min-h-0"
              onUnavailable={() => ctrl.webviewUnavailable.set(true)}
              onAddress={(raw) => ctrl.syncUrlFromEngine(extractString(raw))}
              onLoaded={(raw) => {
                ctrl.navError.set(null);
                ctrl.syncUrlFromEngine(extractString(raw));
              }}
              onTitle={(raw) => {
                const title = extractString(raw).trim();
                if (title) props.ctx.setTitle(title);
              }}
              onNavigation={(raw) => {
                const nav = extractNavigation(raw);
                ctrl.loading.set(nav.loading);
                ctrl.canBack.set(nav.canGoBack);
                ctrl.canForward.set(nav.canGoForward);
              }}
              onError={(raw) => {
                const message = extractString(raw).trim();
                if (message) ctrl.navError.set(message);
              }}
              onPopup={(raw) => {
                const target = extractString(raw).trim();
                if (target && target !== "about:blank") {
                  ctrl.goTo(target);
                }
              }}
            />
          </If>
        </If>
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
      icon: "browser",
      closeOrderWeight: 50,
      requiresBackend: false,
      headerDivider: "hairline",
      renderHeaderLeading(ctx) {
        return <BrowserHeaderLeading ctx={ctx} />;
      },
      renderHeaderActions(ctx) {
        return <BrowserHeaderActions ctx={ctx} />;
      },
      onLifecycle(ctx, event) {
        if (event === "disposed") {
          disposeController(ctx.instance().id);
        }
      },
      render(ctx) {
        const id = ctx.instance().id;
        const count = (mountCounts.get(id) ?? 0) + 1;
        mountCounts.set(id, count);
        return <BrowserPanelBody ctx={ctx} mountCount={count} />;
      },
    },
  ],
  addMenu: [
    {
      id: "browser.new",
      panelKind: "browser",
      section: "profile",
      order: 20,
      icon: "browser",
      label: "Browser",
    },
  ],
});

export default browserPlugin;
