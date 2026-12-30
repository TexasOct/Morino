import { Icon, LAYOUT, MOTION_CLASS } from "@morino/kit";
import { platform, signal, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import {
  isWindowForeground,
  isWindowMaximizedOrFullscreen,
  minimizeMainWindow,
  requestCloseMainWindow,
  toggleMaximizeMainWindow,
} from "@/host/window";
import { sidebarTooltip } from "@/shell/sidebar/SidebarControls";
import { t } from "@/state";

type WindowControlId = "minimize" | "maximize" | "close";

export function WindowControls() {
  const hovered = signal<WindowControlId | null>(null);
  const isWindows = platform.os === "windows";
  const maximized = () => isWindowMaximizedOrFullscreen();
  const foreground = () => isWindowForeground();
  const iconTint = (id: WindowControlId) => {
    if (id === "close" && hovered() === "close") return token("destructive-foreground");
    return token(hovered() === id || foreground() ? "icon-active" : "icon");
  };
  const iconSize = isWindows ? 14 : 13;
  const standardButtonClass = isWindows
    ? "w-[46px] h-full items-center justify-center rounded-none hover:bg-glass-fill-hover active:bg-foreground/15 transition-colors duration-[130ms] ease-out motion-reduce:transition-none"
    : `w-[28px] h-[28px] items-center justify-center rounded-full bg-glass-fill hover:bg-glass-fill-hover ${MOTION_CLASS.iconButton}`;
  const closeButtonClass = isWindows
    ? "w-[46px] h-full items-center justify-center rounded-none hover:bg-destructive active:bg-destructive/90 transition-colors duration-[130ms] ease-out motion-reduce:transition-none"
    : `w-[28px] h-[28px] items-center justify-center rounded-full bg-glass-fill hover:bg-destructive active:bg-destructive/90 ${MOTION_CLASS.iconButton}`;

  return (
    <View
      testID="window-controls"
      desktop={{ windowDrag: false }}
      class={isWindows
        ? "flex-row items-center flex-none h-full"
        : "flex-row items-center gap-1.5 flex-none h-full"}
      style={isWindows ? undefined : { paddingRight: LAYOUT.canvasInset }}
    >
      <View class="w-px h-4 bg-border/60 flex-none mr-1" />
      <BaseButton
        testID="window-control-minimize"
        desktop={{ windowDrag: false }}
        accessibilityLabel={t("window-control-minimize")}
        tooltip={sidebarTooltip(() => t("window-control-minimize"))}
        onPress={() => minimizeMainWindow()}
        onMouseEnter={() => hovered.set("minimize")}
        onMouseLeave={() => { if (hovered() === "minimize") hovered.set(null); }}
        class={standardButtonClass}
      >
        <Icon name="window-minimize" size={iconSize} tintColor={iconTint("minimize")} />
      </BaseButton>
      <BaseButton
        testID="window-control-maximize"
        desktop={{ windowDrag: false }}
        accessibilityLabel={t(maximized() ? "window-control-restore" : "window-control-maximize")}
        tooltip={sidebarTooltip(() => t(maximized() ? "window-control-restore" : "window-control-maximize"))}
        onPress={() => toggleMaximizeMainWindow()}
        onMouseEnter={() => hovered.set("maximize")}
        onMouseLeave={() => { if (hovered() === "maximize") hovered.set(null); }}
        class={standardButtonClass}
      >
        <Icon
          name={maximized() ? "window-restore" : "window-maximize"}
          size={iconSize}
          tintColor={iconTint("maximize")}
        />
      </BaseButton>
      <BaseButton
        testID="window-control-close"
        desktop={{ windowDrag: false }}
        accessibilityLabel={t("window-control-close")}
        tooltip={sidebarTooltip(() => t("window-control-close"))}
        onPress={() => requestCloseMainWindow()}
        onMouseEnter={() => hovered.set("close")}
        onMouseLeave={() => { if (hovered() === "close") hovered.set(null); }}
        class={closeButtonClass}
      >
        <Icon name="window-close" size={iconSize} tintColor={iconTint("close")} />
      </BaseButton>
    </View>
  );
}
