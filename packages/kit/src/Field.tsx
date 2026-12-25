import { TYPE } from "./tokens";
import type { InputRef } from "nsh";
import { Text, View } from "nsh";
import { Input } from "nsh/base";

/** Labeled input field with help and error copy. */
export function Field(props: {
  label?: string;
  value: string;
  placeholder?: string;
  error?: string | null;
  help?: string;
  accessibilityLabel?: string;
  testID?: string;
  class?: string;
  onChange: (value: string) => void;
  onSubmit?: () => void;
  ref?: (input: InputRef) => void;
}) {
  const note = () => props.error ?? props.help;
  return (
    <View class={`gap-1 ${props.class ?? ""}`}>
      <If when={props.label}>
        <Text class={`${TYPE.small} font-medium text-foreground`}>{props.label}</Text>
      </If>
      <Input
        ref={props.ref}
        testID={props.testID}
        value={props.value}
        placeholder={props.placeholder}
        accessibilityLabel={props.accessibilityLabel ?? props.label ?? props.placeholder}
        onChange={({ value }) => props.onChange(value)}
        onSubmit={() => props.onSubmit?.()}
        class={`h-8 rounded-(--radius) border bg-composer px-2.5 ${TYPE.bodySmall} text-foreground ${
          props.error ? "border-destructive" : "border-input focus-visible:border-ring"
        }`}
      />
      <If when={note()}>
        <Text class={`${TYPE.secondary} ${props.error ? "text-destructive" : "text-muted-foreground"}`}>
          {note()}
        </Text>
      </If>
    </View>
  );
}
