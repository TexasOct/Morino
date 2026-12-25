import { mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { CloseChoiceDialog, QuitFailureDialog } from "@/surface/close/CloseChoiceDialog";
import { openCloseChoice } from "@/host/window";

function Harness() {
  return (
    <View class="relative flex-1">
      <View testID="open-close-choice" onPress={openCloseChoice}><Text>open</Text></View>
      <CloseChoiceDialog />
      <QuitFailureDialog />
    </View>
  );
}

mount(() => (
  <Window id="close-choice-harness" title="Close Choice">
    <Harness />
  </Window>
));
