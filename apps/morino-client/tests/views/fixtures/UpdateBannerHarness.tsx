import { mount, signal, Text, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Window } from "nsh/desktop";
import type { UpdateSnapshot } from "morino-client/native";
import { UpdateBanner } from "@/shell/sidebar/SidebarControls";
import { attachLiveUpdates, setLocale } from "@/state";

const VERSION = "1.2.3-nightly.202612281200";
const TOTAL_BYTES = 30 * 1024 * 1024;
const DONE_BYTES = 14.4 * 1024 * 1024;

const snap = signal<UpdateSnapshot>({
  status: "available",
  version: VERSION,
  automatic: true,
  nightlyChannel: true,
  lastSuccess: "2026-12-28 18:00",
  downloaded: 0,
  total: null,
  canInstall: true,
  canOpenPage: true,
});

attachLiveUpdates(snap);

function setMode(mode: "available" | "downloading" | "ready" | "opening" | "failed" | "page-only") {
  if (mode === "available") {
    snap.set({
      status: "available",
      version: VERSION,
      automatic: true,
      nightlyChannel: true,
      lastSuccess: "2026-12-28 18:00",
      downloaded: 0,
      total: null,
      canInstall: true,
      canOpenPage: true,
    });
  } else if (mode === "page-only") {
    snap.set({
      status: "available",
      version: VERSION,
      automatic: true,
      nightlyChannel: true,
      lastSuccess: "2026-12-28 18:00",
      downloaded: 0,
      total: null,
      canInstall: false,
      canOpenPage: true,
    });
  } else if (mode === "downloading") {
    snap.set({
      status: "downloading",
      version: VERSION,
      automatic: true,
      nightlyChannel: true,
      lastSuccess: "2026-12-28 18:00",
      downloaded: Math.round(DONE_BYTES),
      total: TOTAL_BYTES,
      canInstall: true,
      canOpenPage: true,
    });
  } else if (mode === "ready") {
    snap.set({
      status: "ready",
      version: VERSION,
      automatic: true,
      nightlyChannel: true,
      lastSuccess: "2026-12-28 18:00",
      downloaded: 0,
      total: null,
      canInstall: true,
      canOpenPage: true,
    });
  } else if (mode === "opening") {
    snap.set({
      status: "opening",
      version: VERSION,
      automatic: true,
      nightlyChannel: true,
      lastSuccess: "2026-12-28 18:00",
      downloaded: 0,
      total: null,
      canInstall: true,
      canOpenPage: true,
    });
  } else {
    snap.set({
      status: "downloadFailed",
      version: VERSION,
      automatic: true,
      nightlyChannel: true,
      lastSuccess: "2026-12-28 18:00",
      downloaded: 0,
      total: null,
      canInstall: true,
      canOpenPage: true,
    });
  }
}

mount(() => (
  <Window id="update-banner-harness" title="Update banner harness" defaultSize={{ width: 900, height: 600 }}>
    <View class="flex-1 flex-row bg-pane">
      <View class="w-[256px] flex-none flex-col justify-between bg-shell border-r border-border/35">
        <View class="flex-col gap-1 p-3">
          <Text class="text-xs font-medium text-muted-foreground">当前工作区</Text>
          <Text class="text-sm text-foreground">Octarium</Text>
        </View>
        <View class="flex-col">
          <UpdateBanner />
          <View class="h-px bg-border/45" />
          <View class="h-[46px] px-[10px] flex-row items-center justify-between">
            <Text class="text-xs text-muted-foreground">⚙  📥  ☾</Text>
            <Text class="text-xs text-muted-foreground">全部主机 ⌃</Text>
          </View>
        </View>
      </View>
      <View class="flex-1 flex-row flex-wrap items-start content-start gap-2 p-4">
        <BaseButton testID="mode-available" onPress={() => setMode("available")}><Text>avail</Text></BaseButton>
        <BaseButton testID="mode-downloading" onPress={() => setMode("downloading")}><Text>dl</Text></BaseButton>
        <BaseButton testID="mode-ready" onPress={() => setMode("ready")}><Text>ready</Text></BaseButton>
        <BaseButton testID="mode-opening" onPress={() => setMode("opening")}><Text>open</Text></BaseButton>
        <BaseButton testID="mode-failed" onPress={() => setMode("failed")}><Text>fail</Text></BaseButton>
        <BaseButton testID="mode-page-only" onPress={() => setMode("page-only")}><Text>ios</Text></BaseButton>
        <BaseButton testID="locale-zh" onPress={() => void setLocale("zh-CN")}><Text>zh</Text></BaseButton>
        <BaseButton testID="locale-en" onPress={() => void setLocale("en-US")}><Text>en</Text></BaseButton>
      </View>
    </View>
  </Window>
));
