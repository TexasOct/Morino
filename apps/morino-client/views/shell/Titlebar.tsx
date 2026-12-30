import { LAYOUT } from "@morino/kit";
import { platform, View } from "nsh";
import { titleBar as titleBarArea } from "nsh/desktop";
import {
  computeTitlebarLeftClearance,
  getWindowMode,
  titlebarHeight,
  usesCustomWindowControls,
} from "@/host/window";
import { DesktopTitlebar } from "@/shell/titlebar/DesktopTitlebar";
import { MobileTitlebar } from "@/shell/titlebar/MobileTitlebar";
import { WindowControls } from "@/shell/titlebar/WindowControls";
import { isCompactLayout, isSidebarDocked, sidebarWidth } from "@/state";

export { HostPill } from "@/shell/titlebar/HostPill";

/** Plugin-agnostic Dia titlebar with desktop and mobile-compact rows. */
export function Titlebar() {
  const leftClearance = () => {
    const area = titleBarArea();
    return computeTitlebarLeftClearance(
      platform.os,
      getWindowMode(),
      area?.left ?? 0,
      LAYOUT.canvasInset,
    );
  };
  const leftZoneMinWidth = () => {
    if (!isSidebarDocked()) return 0;
    return Math.max(0, sidebarWidth() - leftClearance());
  };

  return (
    <View
      testID="shell-titlebar"
      desktop={{ windowDrag: true }}
      class="flex-row items-center min-w-0"
      style={{ height: titlebarHeight() }}
    >
      <If
        when={isCompactLayout()}
        else={<DesktopTitlebar leftClearance={leftClearance} leftZoneMinWidth={leftZoneMinWidth} />}
      >
        <MobileTitlebar />
      </If>
      <If when={usesCustomWindowControls()}>
        <WindowControls />
      </If>
    </View>
  );
}
