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

function extractFavicons(value: unknown): { url: string; icons: string[] } | null {
  if (Array.isArray(value)) {
    const icons = value
      .filter((item): item is string => typeof item === "string")
      .map((item) => item.trim())
      .filter(Boolean);
    return { url: "", icons: [...new Set(icons)].slice(0, 4) };
  }
  if (!value || typeof value !== "object") return null;
  const obj = value as Record<string, unknown>;
  const url = typeof obj.url === "string" ? obj.url.trim() : "";
  const rawIcons = Array.isArray(obj.icons) ? obj.icons : [];
  const icons = rawIcons
    .filter((item): item is string => typeof item === "string")
    .map((item) => item.trim())
    .filter(Boolean);
  return { url, icons: [...new Set(icons)].slice(0, 4) };
}

function originKey(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const sep = trimmed.indexOf(":");
  if (sep <= 0) return null;
  const scheme = trimmed.slice(0, sep).toLowerCase();
  if (scheme === "http" || scheme === "https") {
    const afterScheme = trimmed.indexOf("://");
    if (afterScheme < 0) return null;
    const rest = trimmed.slice(afterScheme + 3);
    const authority = rest.split(/[/?#]/, 1)[0] ?? "";
    return authority ? `${scheme}://${authority.toLowerCase()}` : null;
  }
  if (scheme === "file") {
    const afterScheme = trimmed.indexOf("://");
    if (afterScheme < 0) return null;
    const rest = trimmed.slice(afterScheme + 3);
    const path = rest.split(/[?#]/, 1)[0] ?? "";
    return path ? `file://${path}` : null;
  }
  return null;
}

class BrowserTabController {
  readonly resourceKey: string;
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
  private lastSyncedUrl = "";
  private lastSyncedTitle = "";
  private lastSyncedIconsKey = "";

  constructor(resourceKey: string) {
    this.resourceKey = resourceKey;
    try {
      const saved = BrowserBackend.state(resourceKey);
      if (saved?.url && saved.url !== "about:blank") {
        this.urlInput.set(saved.url);
        this.currentUrl.set(saved.url);
        this.lastSyncedUrl = saved.url;
        this.lastSyncedTitle = saved.title.trim();
        if (saved.webviewAvailable) {
          this.hasNavigated.set(true);
        } else {
          this.webviewUnavailable.set(true);
        }
      }
    } catch {
      // Isolated previews may omit the native BrowserBackend module.
    }
  }

  private sendCommand(name: string, args: unknown = null) {
    this.webViewRef?.command(name, args);
  }

  private syncPanelState(
    ctx: PanelRenderContext,
    patch: {
      url?: string;
      title?: string;
      icons?: string[];
      clearTitle?: boolean;
      clearIcons?: boolean;
    },
  ) {
    if (!ctx.instance().nativeChrome && patch.title) {
      ctx.setTitle(patch.title);
    }
    void ctx.dispatch({
      type: "SendToPanel",
      resource: ctx.instance().id,
      action: "syncState",
      payload: patch,
    });
  }

  goTo(raw: string, ctx: PanelRenderContext) {
    const trimmed = raw.trim();
    if (!trimmed) {
      this.navError.set(null);
      return;
    }
    try {
      const prevUrl = this.currentUrl();
      const state = BrowserBackend.navigate(this.resourceKey, trimmed);
      const originChanged =
        prevUrl.length > 0 && originKey(prevUrl) !== originKey(state.url);
      this.navError.set(null);
      this.editingUrl.set(false);
      this.urlInput.set(state.url);
      this.currentUrl.set(state.url);
      this.lastSyncedUrl = state.url;
      if (originChanged) {
        this.lastSyncedTitle = "";
        this.lastSyncedIconsKey = "";
      }
      this.syncPanelState(ctx, {
        url: state.url,
        clearTitle: originChanged,
        clearIcons: originChanged,
      });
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

  syncUrlFromEngine(raw: string, ctx: PanelRenderContext) {
    if (!raw || raw === "about:blank") return;
    const prevUrl = this.currentUrl();
    const originChanged =
      prevUrl.length > 0 && originKey(prevUrl) !== originKey(raw);
    this.currentUrl.set(raw);
    if (!this.editingUrl()) {
      this.urlInput.set(raw);
    }
    if (raw !== this.lastSyncedUrl) {
      this.lastSyncedUrl = raw;
      if (originChanged) {
        this.lastSyncedTitle = "";
        this.lastSyncedIconsKey = "";
      }
      this.syncPanelState(ctx, {
        url: raw,
        clearTitle: originChanged,
        clearIcons: originChanged,
      });
    }
  }

  syncTitleFromEngine(raw: string, ctx: PanelRenderContext) {
    const title = raw.trim();
    if (!title || title === this.lastSyncedTitle) return;
    this.lastSyncedTitle = title;
    this.syncPanelState(ctx, { title });
  }

  syncFaviconsFromEngine(raw: unknown, ctx: PanelRenderContext) {
    const parsed = extractFavicons(raw);
    if (!parsed) return;
    const activeUrl = this.currentUrl();
    if (
      parsed.url &&
      activeUrl &&
      originKey(parsed.url) !== originKey(activeUrl)
    ) {
      return;
    }
    const key = parsed.icons.join("\n");
    if (key === this.lastSyncedIconsKey) return;
    this.lastSyncedIconsKey = key;
    this.syncPanelState(ctx, { icons: parsed.icons });
  }

  dispose() {
    if (this.copyResetTimer !== undefined) {
      clearTimeout(this.copyResetTimer);
      this.copyResetTimer = undefined;
    }
    this.webViewRef = null;
  }
}

function getController(resourceKey: string): BrowserTabController {
  let controller = controllers.get(resourceKey);
  if (!controller) {
    controller = new BrowserTabController(resourceKey);
    controllers.set(resourceKey, controller);
  }
  return controller;
}

function disposeController(resourceKey: string) {
  const controller = controllers.get(resourceKey);
  if (controller) {
    controller.dispose();
    controllers.delete(resourceKey);
  }
  mountCounts.delete(resourceKey);
}

function headerButtonClass(enabled: boolean): string {
  return `h-7 w-7 items-center justify-center rounded-full focus-visible:outline-2 focus-visible:outline-ring ${
    enabled ? "hover:bg-foreground/7" : "opacity-40"
  }`;
}

function BrowserHeaderLeading(props: { ctx: PanelRenderContext }) {
  const ctrl = getController(props.ctx.instance().resourceKey);
  const tr = (key: string) => props.ctx.host.i18n.tr(key);
  const navEnabled = () => ctrl.hasNavigated() && !ctrl.webviewUnavailable();
  const canBack = () => navEnabled() && ctrl.canBack();
  const canForward = () => navEnabled() && ctrl.canForward();

  return (
    <View
      testID="browser-header-leading"
      class="flex-row flex-1 min-w-0 items-center gap-1 pl-1"
    >
      <BaseButton
        testID="browser-back"
        accessibilityLabel={tr("browser-back")}
        tooltip={tr("browser-back")}
        disabled={!canBack()}
        onPress={() => ctrl.back()}
        class={headerButtonClass(canBack())}
      >
        <Icon name="arrow-left" size={14} tintColor={token("icon")} />
      </BaseButton>
      <BaseButton
        testID="browser-forward"
        accessibilityLabel={tr("browser-forward")}
        tooltip={tr("browser-forward")}
        disabled={!canForward()}
        onPress={() => ctrl.forward()}
        class={headerButtonClass(canForward())}
      >
        <Icon name="arrow-right" size={14} tintColor={token("icon")} />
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
          tintColor={token("icon")}
        />
      </BaseButton>
      <View class="flex-1 min-w-0 pl-0.5" style={{ minWidth: HEADER_URL_MIN }}>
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
          onSubmit={() => ctrl.goTo(ctrl.urlInput(), props.ctx)}
          class="h-[28px] min-h-[28px] w-full rounded-full bg-inset/70 px-3 text-[12.5px] text-foreground hover:bg-hover/60 focus:bg-pane"
        />
      </View>
    </View>
  );
}

function BrowserHeaderActions(props: { ctx: PanelRenderContext }) {
  const ctrl = getController(props.ctx.instance().resourceKey);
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
          tintColor={token(ctrl.copied() ? "status-done" : "icon")}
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
          <Icon name="trash" size={14} tintColor={token("icon")} />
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
        <Icon name="code" size={14} tintColor={token("icon")} />
      </BaseButton>
    </View>
  );
}

function BrowserPanelBody(props: { ctx: PanelRenderContext; mountCount: number }) {
  const ctrl = getController(props.ctx.instance().resourceKey);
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
              <Icon name="close" size={12} tintColor={token("icon")} />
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
            <View class="flex-1 items-center justify-center p-6 gap-2.5">
              <View class="h-10 w-10 items-center justify-center rounded-[12px] bg-inset border border-border/45">
                <Icon name="browser" size={20} tintColor={token("icon")} />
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
                class="flex-1 items-center justify-center p-6 gap-3"
              >
                <View class="h-10 w-10 items-center justify-center rounded-[12px] bg-inset border border-border/45">
                  <Icon name="browser" size={20} tintColor={token("icon")} />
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
              onAddress={(raw) => ctrl.syncUrlFromEngine(extractString(raw), props.ctx)}
              onLoaded={(raw) => {
                ctrl.navError.set(null);
                ctrl.syncUrlFromEngine(extractString(raw), props.ctx);
              }}
              onTitle={(raw) => {
                ctrl.syncTitleFromEngine(extractString(raw), props.ctx);
              }}
              onFavicon={(raw) => {
                ctrl.syncFaviconsFromEngine(raw, props.ctx);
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
                  ctrl.goTo(target, props.ctx);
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
      hideHeaderIdentity: true,
      headerLeadingExpands: true,
      renderHeaderLeading(ctx) {
        return <BrowserHeaderLeading ctx={ctx} />;
      },
      renderHeaderActions(ctx) {
        return <BrowserHeaderActions ctx={ctx} />;
      },
      onLifecycle(ctx, event) {
        if (event === "disposed") {
          disposeController(ctx.instance().resourceKey);
        }
      },
      render(ctx) {
        const key = ctx.instance().resourceKey;
        const count = (mountCounts.get(key) ?? 0) + 1;
        mountCounts.set(key, count);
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
