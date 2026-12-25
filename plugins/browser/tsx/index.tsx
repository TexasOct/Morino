// Browser plugin colocated under plugins/browser.
// Rust parity metrics from plugins/browser/src/view/browser.rs:
// - browser-body-toolbar: 36px high, px space::SM 8px, py space::XS 4px,
//   gap space::XS 4px, 1px hairline divider.
// - tool_button: 24x24px, shape::CONTROL 8px radius, COMPACT_ICON 12px.
// - address_field: 28px high, PICKER_SEARCH 9px radius, px 8px, 13.5px text.

import { Card, Icon } from "@morino/kit";
import { definePlugin, type MorinoPlugin } from "@morino/sdk";
import { signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { BrowserBackend, MorinoRuntime } from "morino-client/native";
import { ChromiumNativeView } from "./native";

// Plain Map tracks true RetainedLayer mounts without writing signals during render.
const mountCounts = new Map<string, number>();

function BrowserPanelBody(props: { resourceId: string; mountCount: number }) {
  const initialUrl = "https://morino.app";
  const urlInput = signal(initialUrl);
  const currentUrl = signal(initialUrl);
  const history = signal<string[]>([initialUrl]);
  const historyIndex = signal(0);
  const cefUnavailable = signal(false);
  const navError = signal<string | null>(null);
  const pageTitle = signal("Browser");
  const copied = signal(false);
  let copyResetTimer: number | undefined;

  const goTo = (raw: string, pushHistory = true) => {
    try {
      const state = BrowserBackend.navigate(props.resourceId, raw);
      navError.set(null);
      urlInput.set(state.url);
      currentUrl.set(state.url);
      if (state.title) pageTitle.set(state.title);
      if (!state.cefAvailable) cefUnavailable.set(true);
      if (pushHistory) {
        const sliced = history().slice(0, historyIndex() + 1);
        if (sliced[sliced.length - 1] !== state.url) {
          sliced.push(state.url);
          history.set(sliced);
          historyIndex.set(sliced.length - 1);
        }
      }
    } catch (err) {
      navError.set(err instanceof Error ? err.message : String(err));
    }
  };

  const canBack = () => historyIndex() > 0;
  const canForward = () => historyIndex() < history().length - 1;

  const goBack = () => {
    if (!canBack()) return;
    const nextIdx = historyIndex() - 1;
    historyIndex.set(nextIdx);
    const target = history()[nextIdx];
    if (target) goTo(target, false);
  };

  const goForward = () => {
    if (!canForward()) return;
    const nextIdx = historyIndex() + 1;
    historyIndex.set(nextIdx);
    const target = history()[nextIdx];
    if (target) goTo(target, false);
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

  return (
    <View
      testID={`browser-mounts-${props.mountCount}`}
      class="flex-1 flex-col min-w-0 min-h-0"
    >
      {/* Rust browser-body-toolbar: 36px high, px-2 (8px), py-1 (4px), gap-1 (4px), 1px hairline */}
      <View class="flex-none border-b border-border/40 bg-chrome/40">
        <View class="flex-row items-center gap-1 px-2 py-1" style={{ height: 36 }}>
          <BaseButton
            accessibilityLabel="Back"
            disabled={!canBack()}
            onPress={goBack}
            class={`h-6 w-6 items-center justify-center rounded-[8px] ${
              canBack() ? "hover:bg-hover/70" : "opacity-45"
            }`}
          >
            <Icon name="chevron-left" size={12} tintColor={token("muted-foreground")} />
          </BaseButton>
          <BaseButton
            accessibilityLabel="Forward"
            disabled={!canForward()}
            onPress={goForward}
            class={`h-6 w-6 items-center justify-center rounded-[8px] ${
              canForward() ? "hover:bg-hover/70" : "opacity-45"
            }`}
          >
            <Icon name="chevron-right" size={12} tintColor={token("muted-foreground")} />
          </BaseButton>
          <BaseButton
            accessibilityLabel="Reload"
            onPress={() => goTo(currentUrl(), false)}
            class="h-6 w-6 items-center justify-center rounded-[8px] hover:bg-hover/70"
          >
            <Icon name="refresh" size={12} tintColor={token("muted-foreground")} />
          </BaseButton>
          <View class="flex-1 min-w-0">
            <Input
              testID="browser-url-input"
              value={urlInput()}
              placeholder="https://..."
              accessibilityLabel="Browser URL"
              onChange={({ value }) => urlInput.set(value)}
              onSubmit={() => goTo(urlInput())}
              class="h-7 min-h-7 w-full rounded-[9px] bg-inset/60 px-2 text-[13.5px] text-foreground hover:bg-hover/60 focus:bg-pane"
            />
          </View>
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

      {/* Retained CEF native view slot (8px SM body inset) */}
      <View class="flex-1 flex-col min-w-0 min-h-0 p-2">
        <Card
          testID="chromium-native-slot"
          surface="inset"
          class="flex-1 flex-col min-w-0 min-h-0 overflow-hidden border-border/45"
        >
          <If
            when={!cefUnavailable()}
            else={
              <View class="flex-1 items-center justify-center p-6 gap-2.5">
                <View class="h-10 w-10 items-center justify-center rounded-[12px] bg-pane border border-border/45">
                  <Icon name="globe" size={20} tintColor={token("foreground")} />
                </View>
                <Text class="text-[14px] font-semibold text-foreground">{pageTitle()}</Text>
                <Text class="text-[12px] text-muted-foreground">{currentUrl()}</Text>
                <Text class="text-[11.5px] text-muted-foreground/80">
                  Chromium rendering is available in packaged app builds.
                </Text>
              </View>
            }
          >
            <ChromiumNativeView
              initialUrl={currentUrl()}
              class="flex-1 min-w-0 min-h-0"
              onUnavailable={() => cefUnavailable.set(true)}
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
    requiredCapabilities: ["cef-native-view", "browser-links-rpc"],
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
