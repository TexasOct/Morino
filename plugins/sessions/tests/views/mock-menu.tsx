import { Menu, MenuItem } from "nsh/base";
import { Text } from "nsh";
import type { AddMenuService } from "@morino/sdk";

/** Minimal host add-menu for plugin-only fixtures; real host coverage lives in app tests. */
export function renderMockAddMenu(options: Parameters<AddMenuService["render"]>[0]) {
  return (
    <Menu
      trigger={options.trigger}
      popupClass="min-w-[180px] rounded-[12px] border border-border/70 bg-popover p-[5px] shadow-lg"
    >
      <MenuItem testID={`${options.testIdPrefix}-mock-new-session`} onSelect={() => {}}>
        <Text class="text-popover-foreground">New Session</Text>
      </MenuItem>
    </Menu>
  );
}
