import { computed, type JSX } from "nsh";
import { Menu } from "nsh/base";
import { glassOverlayStyle, glassPopupMacos, MOTION_CLASS } from "@morino/kit";
import type { AddMenuService } from "@morino/sdk";
import { getAddMenuEntries } from "@/plugins/registry";
import { getMergedAddMenuEntries } from "@/surface/store";
import { ADD_MENU_POPUP_CLASS, AddMenuContent } from "@/surface/views/AddMenuContent";

/** Host implementation of `HostContext.addMenu`: the standard grouped `+` menu. */
export function renderHostAddMenu(options: Parameters<AddMenuService["render"]>[0]): JSX.Element {
  const entries = computed(() => getMergedAddMenuEntries(getAddMenuEntries()));
  return (
    <Menu
      placement="bottom"
      align="center"
      offset={8}
      trigger={options.trigger}
      popupClass={ADD_MENU_POPUP_CLASS}
      popupStyle={glassOverlayStyle("menu")}
      popupMacos={glassPopupMacos()}
      popupStartingClass={MOTION_CLASS.menuStartingDown}
      popupEndingClass={MOTION_CLASS.menuEndingDown}
    >
      <AddMenuContent
        entries={entries}
        placement={options.placement ?? "appendToStage"}
        testIdPrefix={options.testIdPrefix}
      />
    </Menu>
  );
}
