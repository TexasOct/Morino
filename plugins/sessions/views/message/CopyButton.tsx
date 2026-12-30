import { Icon, isTouchCompact, MOTION_CLASS, RESPONSIVE, scaleUiFont, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { cleanup, signal, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { trSession } from "../state/i18n";
import { mobileIconHitSlop, mobilePillHitSlop } from "./styles";

/** Quiet copy button that briefly morphs to a green checkmark on copy. */
export function CopyIconButton(props: {
  testID?: string;
  label: string;
  onCopy: () => void;
  compact?: boolean;
  showLabel?: boolean;
  host?: HostContext;
}) {
  const copied = signal(false);
  let timer: ReturnType<typeof setTimeout> | null = null;
  cleanup(() => {
    if (timer !== null) clearTimeout(timer);
  });

  const handlePress = () => {
    props.onCopy();
    copied.set(true);
    if (timer !== null) clearTimeout(timer);
    timer = setTimeout(() => {
      copied.set(false);
      timer = null;
    }, 1500);
  };

  const visualHeight = () =>
    props.showLabel
      ? isTouchCompact()
        ? 34
        : 24
      : isTouchCompact()
        ? 36
        : props.compact
          ? 24
          : 26;

  const buttonClass = () => {
    if (props.showLabel) {
      return `group/copy flex-row items-center justify-center gap-1.5 hover:bg-foreground/7 active:bg-foreground/12 focus-visible:bg-foreground/10 ${
        isTouchCompact() ? "min-h-[34px] rounded-[10px] px-2.5" : "h-[24px] rounded-[6px] px-2"
      } ${MOTION_CLASS.button}`;
    }
    return `group/copy items-center justify-center hover:bg-foreground/7 active:bg-foreground/12 focus-visible:bg-foreground/10 ${
      isTouchCompact()
        ? "w-[36px] h-[36px] rounded-[10px]"
        : props.compact
          ? "w-[24px] h-[24px] rounded-[6px]"
          : "w-[26px] h-[26px] rounded-[6px]"
    } ${MOTION_CLASS.iconButton}`;
  };

  return (
    <BaseButton
      testID={props.testID}
      accessibilityLabel={props.label}
      hitSlop={
        props.showLabel
          ? mobilePillHitSlop(visualHeight())
          : mobileIconHitSlop(visualHeight())
      }
      onPress={handlePress}
      class={buttonClass()}
    >
      <Icon
        name={copied() ? "check" : "copy"}
        size={isTouchCompact() ? RESPONSIVE.mobileIconSm : 14}
        tintColor={token(copied() ? "status-done" : "icon-active")}
        class={
          copied()
            ? "opacity-100"
            : isTouchCompact()
              ? "opacity-75"
              : "opacity-60 group-hover/copy:opacity-100 group-focus-visible/copy:opacity-100 transition-opacity duration-[130ms] ease-out motion-reduce:transition-none"
        }
      />
      <If when={Boolean(props.showLabel)}>
        <Text
          class={`${
            isTouchCompact() ? "text-[12.5px] leading-[17px]" : TYPE.secondary
          } font-medium ${copied() ? "text-status-done" : "text-muted-foreground"}`}
          style={
            isTouchCompact() ? scaleUiFont(12.5, 17) : scaleUiFont(11, 16)
          }
        >
          {copied()
            ? trSession("session-copied", undefined, props.host)
            : trSession("session-copy-text", undefined, props.host)}
        </Text>
      </If>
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
        class={`flex-row items-center gap-2 pt-1.5 ${
          isTouchCompact() ? "min-h-[40px]" : "min-h-[26px]"
        }`}
      >
        <If when={Boolean(props.timestamp())}>
          <Text
            class={`${
              isTouchCompact()
                ? "text-[12px] leading-[16px] text-muted-foreground/85"
                : `${TYPE.secondary} text-muted-foreground`
            }`}
            style={{ fontVariant: ["tabular-nums"] }}
          >
            {props.timestamp() ?? ""}
          </Text>
        </If>
        <If when={Boolean(props.host)}>
          <CopyIconButton
            testID={`session-reply-copy-${props.rowId()}`}
            label={trSession("session-copy-reply", undefined, props.host)}
            host={props.host}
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
