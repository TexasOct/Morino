import { definePlugin } from "@morino/sdk";
import { mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { SurfaceCanvas } from "@/surface/views/SurfaceCanvas";
import { installBuiltinPlugins } from "@/plugins/catalog";
import { registerPlugin } from "@/plugins/registry";
import { openPanel, resetFrameForTest } from "@/surface/store";
import { TopTabStrip } from "@/shell/TopTabStrip";

installBuiltinPlugins();
resetFrameForTest();
registerPlugin(definePlugin({
  id: "tabs-inline-editor",
  name: "Tabs inline editor",
  panels: [
    {
      kind: "tab-rename",
      title: "Inline Tab Rename",
      icon: "dots",
      slot: "tiling",
      mountMode: "inline",
      tabInlineEditor: (ctx) => ({
        active: true,
        render: () => (
          <View testID="inline-editor-body">
            <Text>{ctx.instance().title}</Text>
          </View>
        ),
      }),
      tabMenuEntries: () => [
        { id: "custom", label: "Custom tab action", onSelect: () => {} },
      ],
      render: () => <Text>Rename body</Text>,
    },
  ],
}));
openPanel("tab-rename", null, "leaf-1", "tab:rename");

function Harness() {
  return (
    <View class="relative flex-1 flex-col">
      <View class="flex-row h-[50px]">
        <TopTabStrip />
      </View>
      <SurfaceCanvas />
    </View>
  );
}

mount(() => (
  <Window id="tabs-harness" title="Tabs harness" defaultSize={{ width: 900, height: 600 }}>
    <Harness />
  </Window>
));
