import { definePlugin } from "@morino/sdk";
import { mount, Text, View, windowSize } from "nsh";
import { Window } from "nsh/desktop";
import { Sidebar } from "@/shell/sidebar/Sidebar";
import { SurfaceCanvas } from "@/surface/views/SurfaceCanvas";
import { installBuiltinPlugins } from "@/plugins/catalog";
import { registerPlugin } from "@/plugins/registry";
import {
  openPanel,
  resetFrameForTest,
  retirePanel,
  setFrameViewportMetrics,
  splitLeaf,
} from "@/surface/store";

installBuiltinPlugins();
resetFrameForTest();
registerPlugin(definePlugin({
  id: "content-test",
  name: "Content test",
  panels: [
    { kind: "content-a", title: "A", icon: "dots", slot: "tiling", mountMode: "inline", render: () => <Text>Content A</Text> },
    { kind: "content-b", title: "B", icon: "dots", slot: "tiling", mountMode: "inline", render: () => <Text>Content B</Text> },
  ],
}));
retirePanel("session-1");
openPanel("content-a", null, "leaf-1", "content:a");
splitLeaf("leaf-1", "horizontal", "content-b", null, "second", "content:b");

setFrameViewportMetrics(() => ({
  width: Math.max(0, windowSize().width - 256),
  height: Math.max(0, windowSize().height - 50),
  compact: windowSize().width <= 760,
}));

function Harness() {
  return (
    <View class="flex-1 flex-row min-w-0 min-h-0">
      <Sidebar />
      <SurfaceCanvas />
    </View>
  );
}

mount(() => (
  <Window id="main" title="Content test" defaultSize={{ width: 1180, height: 780 }}>
    {Harness}
  </Window>
));
