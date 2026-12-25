import { definePlugin } from "@morino/sdk";
import { effect, mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { CloseDialog } from "@/surface/close/CloseDialog";
import { FrameworkFeedback } from "@/surface/close/feedback";
import { dispatch } from "@/host/actions";
import { bindMainWindow, isWindowOpen, markWindowHidden } from "@/host/window";
import { activePanel } from "@/surface/store";
import { installBuiltinPlugins } from "@/plugins/catalog";
import { registerPlugin } from "@/plugins/registry";

installBuiltinPlugins();
registerPlugin(definePlugin({
  id: "window-test",
  name: "Window test",
  panels: [{
    kind: "window-guard", title: "Edited", icon: "dots", slot: "tiling", mountMode: "inline",
    render: () => <Text>Guarded panel content</Text>,
    canClose: () => ({ kind: "confirm", prompt: "Unsaved edits" }),
  }],
}));

let opened = false;
function Harness() {
  effect(() => {
    if (!opened) {
      opened = true;
      void dispatch({ type: "OpenPanel", kind: "window-guard" });
    }
  });
  return (
    <View class="relative flex-1">
      <Text>{activePanel()?.title ?? ""}</Text>
      <FrameworkFeedback />
      <CloseDialog />
    </View>
  );
}

mount(() => (
  <Window
    id="main"
    title="Window test"
    open={isWindowOpen()}
    closeOnPress={false}
    onClosePress={() => { void dispatch({ type: "RequestWindowClose", kind: "closeWindow" }); }}
    onOpenChange={(event) => { if (!event.open) markWindowHidden(); }}
    ref={bindMainWindow}
  >
    {Harness}
  </Window>
));
