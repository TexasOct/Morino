import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { FrameworkFeedback } from "@/surface/close/feedback";
import { bindCommands } from "@/host/commands";
import { registerPlugin, unregisterPlugin } from "@/plugins/registry";

function ActionHarness() {
  const result = signal("Ready");
  registerPlugin({
    id: "test-ui", name: "Test UI",
    commands: [{
      id: "test.prompts", title: "Show prompts", shortcut: "mod+shift+9",
      async run(host) {
        await host.actions.dispatch({ type: "ShowToast", message: "Saved", level: "success" });
        const first = host.actions.dispatch({ type: "RequestModal", title: "First prompt", message: "Continue?", confirmLabel: "Proceed" });
        const second = host.dialog.confirm("Second prompt", "Continue again?");
        result.set(`Answers ${await first} ${await second}`);
      },
    }],
  });
  bindCommands();
  return (
    <View class="relative flex-1">
      <Text>{result()}</Text>
      <View testID="unregister" onPress={() => { unregisterPlugin("test-ui"); result.set("Removed"); }}><Text>Remove</Text></View>
      <FrameworkFeedback />
    </View>
  );
}

mount(() => <Window id="test-actions" title="Actions">{ActionHarness}</Window>);
