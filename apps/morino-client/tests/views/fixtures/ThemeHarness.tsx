import { mount, Text, token, View } from "nsh";
import { Window } from "nsh/desktop";
import { applyPreferencesSnapshot } from "@/state";

applyPreferencesSnapshot({
  appearance: "light",
  settingsShortcut: "cmd+,",
  sidebarShortcut: "cmd+b",
  inspectorShortcut: "cmd+shift+i",
  saveShortcut: "cmd+s",
  preset: "blue",
  themeIntensity: 5,
  locale: "system",
  materialEnabled: false,
  materialIntensity: 72,
  uiFontFamily: "system-ui",
  uiFontStack: "system-ui",
  uiFontScale: 1,
  uiFontSize: 13,
  terminalFontFamily: "Hack Nerd Font Mono",
  terminalFontStack: "\"Hack Nerd Font Mono\", monospace",
  terminalFontSize: 12,
  fileFontFamily: "Hack Nerd Font Mono",
  fileFontStack: "\"Hack Nerd Font Mono\", monospace",
  fileFontSize: 12,
  lineHeightScale: 1.2,
  syntaxLight: "",
  syntaxDark: "",
});

mount(() => (
  <Window id="theme-harness" title="Theme harness" defaultSize={{ width: 420, height: 220 }}>
    <View class="flex-1 flex-col bg-pane p-4">
      <Text testID="theme-primary">{token("primary")}</Text>
      <Text testID="theme-pane">{token("pane")}</Text>
      <Text testID="theme-border">{token("border")}</Text>
    </View>
  </Window>
));
