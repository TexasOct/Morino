import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { MorinoHost, MorinoPreferences } from "morino-client/native";
import {
  bindLocaleState,
  bindPreferencesState,
  getPreferences,
  getSystemEnvironment,
  hostProfile,
  initAppStore,
  isLiveResize,
  quantizeWindowGeometry,
  t,
} from "@/state";

const fontCount = signal(-1);

function Harness() {
  bindPreferencesState();
  bindLocaleState();
  return (
    <View class="flex-1 flex-col gap-2 p-4">
      <Text testID="prefs-ui-family">{getPreferences().uiFontFamily}</Text>
      <Text testID="prefs-terminal-family">{getPreferences().terminalFontFamily}</Text>
      <Text testID="prefs-file-family">{getPreferences().fileFontFamily}</Text>
      <Text testID="prefs-line-height">{String(getPreferences().lineHeightScale)}</Text>
      <Text testID="locale-title">{t("settings-title")}</Text>
      <Text testID="host-profile">{`${hostProfile().host}|${quantizeWindowGeometry(1180.4)}`}</Text>
      <Text testID="live-resize">{String(isLiveResize())}</Text>
      <Text testID="env-lang">{getSystemEnvironment().preferredLanguage}</Text>
      <Text testID="font-count">{String(fontCount())}</Text>
      <View testID="set-fonts" onPress={() => { void MorinoPreferences.setFonts("Inter", 15, "JetBrains Mono", 14); }}>
        <Text>set fonts</Text>
      </View>
      <View testID="reset-fonts" onPress={() => { void MorinoPreferences.setFonts("", 13, "", 12); }}>
        <Text>reset fonts</Text>
      </View>
      <View testID="set-zh" onPress={() => { void MorinoPreferences.setLocale("zh-CN"); }}>
        <Text>zh</Text>
      </View>
      <View testID="set-en" onPress={() => { void MorinoPreferences.setLocale("en-US"); }}>
        <Text>en</Text>
      </View>
      <View testID="load-fonts" onPress={() => { void MorinoHost.fontFamilies().then((list) => fontCount.set(list.length)); }}>
        <Text>fonts list</Text>
      </View>
    </View>
  );
}

initAppStore(false);
mount(() => (
  <Window id="preferences-harness" title="Preferences" defaultSize={{ width: 640, height: 420 }}>
    <Harness />
  </Window>
));
