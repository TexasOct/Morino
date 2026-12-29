import { Icon, type IconName } from "morino-ui-kit/native";
import { Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { CONTROL_SIZE, GLASS_CLASS, glassLiftedShadow, glassShadow, ICON_SIZE, isTouchCompact, MOTION_CLASS, TYPE } from "./tokens";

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
  disabled?: () => boolean;
  class?: string;
}

/** Unified responsive Dia glass segmented pill control. */
export function SegmentedControl<T extends string = string>(props: SegmentedControlProps<T>) {
  const disabled = () => props.disabled?.() === true;
  const compact = () => isTouchCompact();
  const compactMulti = () => compact() && props.items.length >= 3;
  return (
    <View
      class={`flex-row items-stretch min-w-0 overflow-hidden ${GLASS_CLASS.track} ${props.class ?? ""}`}
      style={{ padding: 2.5, gap: 2, boxShadow: glassShadow() }}
    >
      <Each of={props.items} key={(item) => item.value}>
        {(item) => {
          const active = () => props.value() === item().value;
          const iconOnly = () =>
            compact() && Boolean(item().compactIconOnly) && Boolean(item().icon) && !active();
          const showLabel = () => !iconOnly();
          const showIcon = () =>
            Boolean(item().icon) && (!compactMulti() || Boolean(item().compactIconOnly));
          return (
            <BaseButton
              testID={item().testID}
              selected={active()}
              disabled={disabled()}
              onPress={() => {
                if (!disabled()) props.onChange(item().value);
              }}
              class={`min-w-0 overflow-hidden flex-row items-center justify-center rounded-full ${MOTION_CLASS.button} ${
                active() ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"
              } ${disabled() ? "opacity-45" : ""}`}
              style={{
                flexGrow: iconOnly() ? 0 : 1,
                flexShrink: iconOnly() ? 0 : 1,
                flexBasis: iconOnly() ? "auto" : compactMulti() ? "auto" : 0,
                minWidth: iconOnly() ? CONTROL_SIZE.segmentedHeight() : 0,
                height: CONTROL_SIZE.segmentedHeight(),
                paddingLeft: compact() ? (compactMulti() ? 8 : 6) : 8,
                paddingRight: compact() ? (compactMulti() ? 8 : 6) : 8,
                gap: compact() ? 4 : 6,
                boxShadow: active() ? glassLiftedShadow() : undefined,
              }}
            >
              <If when={showIcon()}>
                <View class="flex-none">
                  <Icon
                    name={item().icon!}
                    size={ICON_SIZE.sm()}
                    tintColor={token(active() ? "icon-active" : "icon")}
                  />
                </View>
              </If>
              <If when={showLabel()}>
                <Text
                  class={`${compactMulti() ? "text-[13px] leading-[18px]" : TYPE.segmented} min-w-0 shrink truncate ${
                    active() ? "font-medium text-foreground" : "text-muted-foreground"
                  }`}
                  style={{ numberOfLines: 1 }}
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
