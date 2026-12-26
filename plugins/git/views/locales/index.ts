import { definePluginI18n } from "@morino/sdk";
import { enUS } from "./en-US";
import { zhCN } from "./zh-CN";

export const gitI18n = definePluginI18n({
  defaultLocale: "en-US",
  locales: {
    "en-US": enUS,
    "zh-CN": zhCN,
  },
});
