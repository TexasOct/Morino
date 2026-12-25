// Settings plugin descriptor. The Rust SettingsPlugin owns the complete
// interaction surface; TSX mounts it through the generic CorePanelHost bridge
// so navigation, search, controls, persistence, and responsive pruning stay
// identical to the Rust NSH host.

import { definePlugin, type MorinoPlugin } from "@morino/sdk";
import { CorePanelHost } from "morino-client/native";

export const settingsPlugin: MorinoPlugin = definePlugin({
  id: "settings",
  name: "Settings",
  rustBackend: {
    id: "settings",
    requiredCapabilities: ["preferences-store", "i18n-catalog"],
  },
  panels: [
    {
      kind: "settings",
      slot: "mainPage",
      mountMode: "inline",
      title: "Settings",
      icon: "settings",
      closeOrderWeight: 100,
      requiresBackend: false,
      occludesNative: true,
      headerDivider: "hairline",
      persisted: false,
      singleton: true,
      hideCompactHeader: () => true,
      render() {
        return <CorePanelHost kind="morino.settings" resourceKey="main" />;
      },
    },
  ],
});

export default settingsPlugin;
