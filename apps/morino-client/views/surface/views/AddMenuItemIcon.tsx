import { Icon } from "@morino/kit";
import { token, View } from "nsh";
import { CoreAddMenuIcon } from "morino-client/native";
import { asIconName } from "@morino/kit";

export interface AddMenuIconEntry {
  id: string;
  panelKind: string;
  icon: string;
  iconKind?: string;
}

/** Renders a `+` add-menu item icon, delegating custom brand SVGs to Rust. */
export function AddMenuItemIcon(props: { entry: AddMenuIconEntry; size?: number }) {
  return (
    <View class="w-[18px] h-[18px] items-center justify-center flex-none">
      <If
        when={props.entry.iconKind === "element"}
        else={
          <Icon
            name={asIconName(props.entry.icon)}
            size={props.size ?? 14}
            tintColor={token("muted-foreground")}
          />
        }
      >
        <CoreAddMenuIcon panelKind={props.entry.panelKind} entryId={props.entry.id} />
      </If>
    </View>
  );
}
