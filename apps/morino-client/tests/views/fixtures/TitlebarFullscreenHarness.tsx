import { mount, platform, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { CloseChoiceDialog } from "@/surface/close/CloseChoiceDialog";
import { Titlebar } from "@/shell/Titlebar";
import {
  bindMainWindow,
  isWindowOpen,
  markWindowHidden,
  openCloseChoice,
  setMainWindowMode,
  setWindowFocused,
  setWindowMode,
  titlebarHeight,
  windowControlInset,
} from "@/host/window";

function Harness() {
  return (
    <View class="relative flex-1 flex-col min-w-0 min-h-0">
      <Titlebar />
      <View class="flex-row gap-2 p-4">
        <View testID="enter-fullscreen" onPress={() => setMainWindowMode("fullScreen")}>
          <Text>enter fullscreen</Text>
        </View>
        <View testID="exit-fullscreen" onPress={() => setMainWindowMode("normal")}>
          <Text>exit fullscreen</Text>
        </View>
      </View>
      <CloseChoiceDialog />
    </View>
  );
}

mount(() => {
  const height = () => titlebarHeight();
  const systemWindowControls = platform.os === "macos";
  return (
    <Window
      id="main"
      title="Titlebar Fullscreen"
      open={isWindowOpen()}
      closeOnPress={false}
      onClosePress={() => openCloseChoice()}
      onOpenChange={(event) => { if (!event.open) markWindowHidden(); }}
      onFocusChange={(event) => setWindowFocused(event.focused)}
      onModeChange={(event) => setWindowMode(event.mode)}
      ref={bindMainWindow}
      titleBar={{
        style: "hidden",
        height: height(),
        controls: systemWindowControls ? "system" : "app",
        controlsOffset: systemWindowControls
          ? { x: 9, y: windowControlInset(height()) }
          : undefined,
      }}
      defaultSize={{ width: 1180, height: 780 }}
    >
      {Harness}
    </Window>
  );
});
