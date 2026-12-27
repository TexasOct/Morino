import { Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Icon, type IconName } from "./Icon";
import { CONTROL_SIZE, ICON_SIZE, isTouchCompact } from "./responsive";
import { GLASS_CLASS, glassLiftedShadow, glassShadow, MOTION_CLASS, TYPE } from "./tokens";

export interface SegmentedItem<T extends string = string> {
  value: T;
  label: string;
  icon?: IconName;
  testID?: string;
  compactIconOnly?: boolean;
}

export interface SegmentedControlProps<T extends string = string> {
  items: readonly SegmentedItem<T>[];
  value: () => T;
  onChange: (value: T) => void;
  class?: string;
}

/** Unified responsive Dia glass segmented pill control. */
export function SegmentedControl<T extends string = string>(props: SegmentedControlProps<T>) {
  return (
    <View
      class={`flex-row items-stretch min-w-0 ${GLASS_CLASS.track} ${props.class ?? ""}`}
      style={{ padding: 2.5, gap: 2, boxShadow: glassShadow() }}
    >
      <Each of={props.items} key={(item) => item.value}>
        {(item) => {
          const active = () => props.value() === item().value;
          const showLabel = () =>
            !isTouchCompact() || !item().compactIconOnly || active();
          return (
            <BaseButton
              testID={item().testID}
              selected={active()}
              onPress={() => props.onChange(item().value)}
              class={`flex-1 min-w-0 flex-row items-center justify-center rounded-full ${MOTION_CLASS.button} ${
                active() ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"
              }`}
              style={{
                height: CONTROL_SIZE.segmentedHeight(),
                paddingLeft: 8,
                paddingRight: 8,
                gap: 6,
                boxShadow: active() ? glassLiftedShadow() : undefined,
              }}
            >
              <If when={Boolean(item().icon)}>
                <Icon
                  name={item().icon!}
                  size={ICON_SIZE.sm()}
                  tintColor={token(active() ? "foreground" : "muted-foreground")}
                />
              </If>
              <If when={showLabel()}>
                <Text
                  class={`${TYPE.segmented} truncate ${
                    active() ? "font-medium text-foreground" : "text-muted-foreground"
                  }`}
                  style={{ lineHeight: 18, numberOfLines: 1 }}
                >
                  {item().label}
                </Text>
              </If>
            </BaseButton>
          );
        }}
      </Each>
    </View>
  );
}
