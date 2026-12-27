import { Icon, isTouchCompact, MOTION_CLASS, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { cleanup, signal, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { trSession } from "../state/i18n";

/** Quiet copy button that briefly morphs to a green checkmark on copy. */
export function CopyIconButton(props: {
  testID?: string;
  label: string;
  onCopy: () => void;
}) {
  const copied = signal(false);
  let timer: ReturnType<typeof setTimeout> | null = null;
  cleanup(() => {
    if (timer !== null) clearTimeout(timer);
  });

  return (
    <BaseButton
      testID={props.testID}
      accessibilityLabel={props.label}
      onPress={() => {
        props.onCopy();
        copied.set(true);
        if (timer !== null) clearTimeout(timer);
        timer = setTimeout(() => {
          copied.set(false);
          timer = null;
        }, 1500);
      }}
      class={`group/copy items-center justify-center rounded-[6px] hover:bg-foreground/7 active:bg-foreground/12 focus-visible:bg-foreground/10 ${MOTION_CLASS.iconButton} ${
        isTouchCompact() ? "w-[34px] h-[34px] -my-[6px]" : "w-[26px] h-[26px]"
      }`}
    >
      <Icon
        name={copied() ? "check" : "copy"}
        size={15}
        tintColor={token(copied() ? "status-done" : "icon-active")}
        class={
          copied()
            ? "opacity-100"
            : isTouchCompact()
              ? "opacity-65"
              : "opacity-55 group-hover/copy:opacity-100 group-focus-visible/copy:opacity-100 transition-opacity duration-[130ms] ease-out motion-reduce:transition-none"
        }
      />
    </BaseButton>
  );
}

/** Shared reply metadata footer with optional timestamp and copy action. */
export function ReplyFooter(props: {
  rowId: () => string;
  timestamp: () => string | null;
  copyText: () => string | null;
  host?: HostContext;
}) {
  return (
    <If when={Boolean(props.copyText())}>
      <View
        testID={`session-reply-footer-${props.rowId()}`}
        class="flex-row items-center gap-1.5 pt-1"
      >
        <If when={Boolean(props.timestamp())}>
          <Text
            class={`${TYPE.secondary} text-muted-foreground`}
            style={{ fontVariant: ["tabular-nums"] }}
          >
            {props.timestamp() ?? ""}
          </Text>
        </If>
        <If when={Boolean(props.host)}>
          <CopyIconButton
            testID={`session-reply-copy-${props.rowId()}`}
            label={trSession("session-copy-reply", undefined, props.host)}
            onCopy={() => {
              const text = props.copyText();
              if (text && props.host) props.host.daemon.copyText(text);
            }}
          />
        </If>
      </View>
    </If>
  );
}
