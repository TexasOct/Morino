import { Icon } from "morino-ui-kit/native";
import { token, View } from "nsh";
import {
  ColorArea,
  ColorEyeDropper,
  ColorField,
  ColorPicker as BaseColorPicker,
  ColorSlider,
  ColorSwatch,
} from "nsh/base";
import { TYPE } from "./tokens";

export interface HostColorPickerProps {
  value: string;
  accessibilityLabel?: string;
  hexLabel?: string;
  eyedropperLabel?: string;
  testID?: string;
  onChange: (hex: string) => void;
  onChangeEnd?: (hex: string) => void;
}

/** Styled HSB + Hex color picker panel wrapping `nsh/base`'s color primitives. */
export function ColorPicker(props: HostColorPickerProps) {
  return (
    <BaseColorPicker
      testID={props.testID}
      value={props.value}
      format="hex"
      onChange={(event) => props.onChange(event.formatted)}
      onChangeEnd={(event) => props.onChangeEnd?.(event.formatted)}
      class="flex-col gap-2.5 w-full"
    >
      <View class="relative w-full h-[132px]">
        <ColorArea
          accessibilityLabel={props.accessibilityLabel ?? "Color spectrum"}
          class="w-full h-full"
          panelClass="w-full h-full rounded-[8px] overflow-hidden"
          thumbClass="w-4 h-4 rounded-full border-2 border-white shadow-md focus-visible:outline-2 focus-visible:outline-ring"
          fillThumb
        />
        <View
          class="absolute inset-0 rounded-[8px] border border-border/50"
          style={{ pointerEvents: "none" }}
        />
      </View>
      <ColorSlider
        colorSpace="hsb"
        channel="hue"
        accessibilityLabel="Hue"
        class="w-full h-6 justify-center px-2"
        trackClass="h-3 rounded-full overflow-hidden"
        thumbClass="w-4 h-4 rounded-full border-2 border-white shadow-md focus-visible:outline-2 focus-visible:outline-ring"
        fillThumb
      />
      <View class="flex-row items-center gap-2">
        <ColorSwatch
          accessibilityLabel="Selected color preview"
          class="w-7 h-7 rounded-[8px] border border-border shrink-0"
        />
        <ColorField
          format="hex"
          accessibilityLabel={props.hexLabel ?? "Hex color"}
          placeholder="#1a7f49"
          class="flex-1 min-w-0 h-8 rounded-[8px] border border-input bg-composer px-2.5 font-mono text-[12px] text-foreground focus:border-ring"
        />
        <ColorEyeDropper
          accessibilityLabel={props.eyedropperLabel ?? "Pick screen color"}
          class="w-8 h-8 rounded-[8px] border border-border bg-card items-center justify-center hover:bg-hover disabled:hidden focus-visible:outline-2 focus-visible:outline-ring"
        >
          <Icon name="palette" size={14} tintColor={token("icon")} />
        </ColorEyeDropper>
      </View>
    </BaseColorPicker>
  );
}

export { ColorSwatch };
