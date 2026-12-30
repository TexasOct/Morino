import { glassOverlayStyle, isTouchCompact, TYPE } from "./tokens";
import type { JSX } from "nsh";
import { effect, platform, Text, View, windowSize } from "nsh";
import { Dialog as BaseDialog } from "nsh/base";

type ModalOcclusionHandler = (active: boolean, reason: string) => void;
let modalOcclusionHandler: ModalOcclusionHandler | null = null;
let nextModalId = 1;

/** Registers a host callback notified when a modal dialog opens or closes. */
export function registerModalOcclusionHandler(handler: ModalOcclusionHandler) {
  modalOcclusionHandler = handler;
}

/** Coordinates native view occlusion custody for a modal overlay's open state. */
export function useModalOcclusion(open: () => boolean, occlusionReason?: string) {
  const reason = occlusionReason ?? `dialog:${nextModalId++}`;
  effect(() => {
    const active = open();
    let cancelled = false;
    if (active) queueMicrotask(() => { if (!cancelled) modalOcclusionHandler?.(true, reason); });
    return () => {
      cancelled = true;
      if (active) queueMicrotask(() => modalOcclusionHandler?.(false, reason));
    };
  });
}

/** Titled modal dialog that coordinates occlusion custody with native views. */
export function Dialog(props: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  description?: string;
  icon?: JSX.Element;
  headerExtra?: JSX.Element;
  class?: string;
  testID?: string;
  occlusionReason?: string;
  closeOnEscape?: boolean;
  closeOnBackdropPress?: boolean;
  closeOnSwipe?: boolean;
  children: JSX.Element;
  footer?: JSX.Element;
}) {
  useModalOcclusion(() => props.open, props.occlusionReason);

  const compact = () => isTouchCompact();
  return (
    <BaseDialog
      testID={props.testID}
      open={props.open}
      onOpenChange={(e) => props.onOpenChange(e.open)}
      closeOnEscape={props.closeOnEscape}
      closeOnBackdropPress={props.closeOnBackdropPress}
      closeOnSwipe={props.closeOnSwipe}
      accessibilityLabel={props.title}
      accessibilityDescription={props.description}
      animation="fade"
      backdropClass={platform.desktop ? "bg-black/22" : "bg-black/42"}
      style={glassOverlayStyle(
        "dialog",
        compact()
          ? {
              width: Math.min(420, Math.max(280, windowSize().width - 32)),
              maxHeight: Math.round(windowSize().height * 0.88),
            }
          : undefined,
      )}
      class={`m-auto w-[420px] max-w-full gap-4 transition duration-200 ease-out ${
        compact() ? "rounded-[20px] p-4" : "rounded-[16px] p-5"
      } ${props.class ?? ""}`}
    >
      <View class="flex-row items-start justify-between gap-3">
        <View class="flex-row items-start gap-3 flex-1 min-w-0">
          <If when={Boolean(props.icon)}>
            <View class="flex-none">{props.icon}</View>
          </If>
          <View class="gap-1 flex-1 min-w-0">
            <Text role="header" class={`${TYPE.heading} font-semibold text-popover-foreground`}>
              {props.title}
            </Text>
            <If when={props.description}>
              <Text class={`${TYPE.bodySmall} text-muted-foreground`}>{props.description}</Text>
            </If>
          </View>
        </View>
        <If when={Boolean(props.headerExtra)}>
          <View class="flex-none">{props.headerExtra}</View>
        </If>
      </View>
      <View class="gap-3">{props.children}</View>
      <If when={props.footer}>
        <View class={`flex-row justify-end ${compact() ? "gap-2.5" : "gap-2"}`}>{props.footer}</View>
      </If>
    </BaseDialog>
  );
}
