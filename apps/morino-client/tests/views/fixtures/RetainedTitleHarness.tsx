import { mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { registerPlugin } from "@/plugins/registry";
import {
  getOpenPanels,
  resetFrameForTest,
  updatePanelDirty,
  updatePanelTitle,
} from "@/surface/store";
import { RetainedLayer } from "@/surface/views/RetainedLayer";

let mounts = 0;

registerPlugin({
  id: "retained-title-probe",
  name: "Retained Title Probe",
  panels: [
    {
      kind: "session",
      slot: "tiling",
      mountMode: "retained",
      title: "Probe",
      icon: "terminal",
      render(ctx) {
        mounts += 1;
        return (
          <View testID={`retained-probe-mounts-${mounts}`}>
            <Text>{ctx.instance().title}</Text>
          </View>
        );
      },
    },
  ],
});

resetFrameForTest();
const panelId = getOpenPanels()[0]?.id ?? "session-1";

function RetainedTitleHarness() {
  let step = 0;
  return (
    <View class="relative flex-1">
      <View
        testID="bump-retained-title"
        style={{ zIndex: 20 }}
        onPress={() => {
          step += 1;
          updatePanelTitle(panelId, `Spinner ${step}`);
          updatePanelDirty(panelId, step % 2 === 1);
        }}
      >
        <Text>Bump Title</Text>
      </View>
      <RetainedLayer />
    </View>
  );
}

mount(() => (
  <Window id="retained-title-harness" title="Retained Title Harness">
    <RetainedTitleHarness />
  </Window>
));
