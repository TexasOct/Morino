import {
  BrandLogo,
  Icon,
  isTouchCompact,
  MOTION_CLASS,
  TYPE,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Text, token, View } from "nsh";
import { trSession } from "../state/i18n";

/**
 * Centered empty-workspace surface. The standard `+` add menu is the only
 * entry point: sessions and presets open from the menu instead of an inline
 * draft composer.
 */
export function SessionDraftEmpty(props: { host: HostContext }) {
  const openMenuLabel = () => trSession("session-empty-open-menu", undefined, props.host);

  return (
    <View
      testID="session-empty-draft"
      class="flex-1 w-full h-full flex-col items-center justify-center px-4 md:px-6"
    >
      <View
        class="w-full flex-col items-center gap-5"
        style={{ maxWidth: 680 }}
      >
        <View class="flex-col items-center gap-2">
          <BrandLogo size={isTouchCompact() ? 40 : 32} />
          <Text
            class={`${isTouchCompact() ? TYPE.display : TYPE.heading} font-semibold text-foreground text-center`}
          >
            {trSession("shell-create-session", undefined, props.host)}
          </Text>
          <Text class={`${TYPE.bodySmall} text-muted-foreground text-center`}>
            {trSession("session-empty-menu-hint", undefined, props.host)}
          </Text>
        </View>

        {props.host.addMenu.render({
          testIdPrefix: "session-empty-add",
          placement: "appendToStage",
          trigger: (
            <View
              testID="session-empty-open-menu"
              accessibilityLabel={openMenuLabel()}
              class={`flex-row items-center gap-1.5 rounded-full bg-primary px-4 shadow-sm active:opacity-80 ${MOTION_CLASS.button} ${
                isTouchCompact() ? "min-h-[44px]" : "h-[34px]"
              }`}
            >
              <Text
                class={`${TYPE.secondary} font-medium text-primary-foreground`}
              >
                {openMenuLabel()}
              </Text>
              <Icon
                name="chevron-down"
                size={14}
                tintColor={token("primary-foreground")}
              />
            </View>
          ),
        })}
      </View>
    </View>
  );
}
