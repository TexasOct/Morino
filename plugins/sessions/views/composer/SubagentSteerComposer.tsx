import {
  glassLiftedShadow,
  glassShadow,
  Icon,
  isTouchCompact,
  MOTION_CLASS,
  scaleUiFont,
  Spinner,
  StatusDot,
  TYPE,
  type StatusTone,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import {
  effect,
  keyboardFrame,
  keymap,
  platform,
  safeArea,
  Scroll,
  signal,
  Text,
  token,
  untracked,
  View,
  type BoxShadowLayer,
} from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { trSession } from "../state/i18n";
import {
  clearSubagentSteerDraft,
  dispatchSessionCommand,
  getSubagentSteerDraft,
  setSubagentSteerDraft,
  utf8ByteLength,
} from "../state/store";
import type { SubagentSteerDto, SubagentSteerReceiptDto } from "../state/types";

const WARN_BYTES = 6144;

function receiptTone(phase: SubagentSteerReceiptDto["phase"]): StatusTone {
  if (phase === "delivered") return "done";
  if (phase === "refused") return "error";
  if (phase === "unknown") return "warning";
  return "running";
}

function receiptText(
  receipt: SubagentSteerReceiptDto,
  host?: HostContext,
): string {
  switch (receipt.phase) {
    case "sending":
      return trSession("subagents-steer-sending", undefined, host);
    case "queued":
      return trSession("subagents-steer-queued", undefined, host);
    case "delivered":
      return trSession("subagents-steer-delivered", undefined, host);
    case "refused":
      return receipt.reason
        ? trSession("subagents-steer-refused", { reason: receipt.reason }, host)
        : trSession("subagents-steer-refused-generic", undefined, host);
    case "unknown":
      return trSession("subagents-steer-unknown", undefined, host);
    default:
      return "";
  }
}

function receiptTextClass(phase: SubagentSteerReceiptDto["phase"]): string {
  if (phase === "delivered") return "text-status-done";
  if (phase === "refused") return "text-status-error";
  if (phase === "unknown") return "text-status-warning";
  return "text-muted-foreground";
}

/**
 * Capability-gated simplified Dia steer composer for subagent panels.
 *
 * Strictly scoped to what subagent steering supports: plain text multiline
 * input up to `maxBytes` (8 KiB UTF-8), Send button / `mod+enter`, and
 * delivery receipt feedback with receipt-only status probing when unknown.
 * Hidden completely when `!steer.visible`.
 */
export function SubagentSteerComposer(props: {
  subagentKeyJson: () => string;
  steer: () => SubagentSteerDto;
  host?: HostContext;
}) {
  const inputFocused = signal(false);
  const composing = signal(false);
  const measuredHeight = signal<number | null>(null);

  let syncedKey = props.subagentKeyJson();
  const draftText = signal(untracked(() => getSubagentSteerDraft(syncedKey)));
  effect(() => {
    const nextKey = props.subagentKeyJson();
    if (nextKey === syncedKey) return;
    syncedKey = nextKey;
    draftText.set(untracked(() => getSubagentSteerDraft(nextKey)));
  });

  const text = () => draftText();
  const byteCount = () => utf8ByteLength(text());
  const overLimit = () => byteCount() > props.steer().maxBytes;
  const nearLimit = () => byteCount() > WARN_BYTES && !overLimit();
  const canSubmit = () =>
    props.steer().canSend &&
    !props.steer().sending &&
    text().trim().length > 0 &&
    !overLimit();
  const sendDisabledVisual = () => !canSubmit() && !props.steer().sending;

  const bottomInset = () => {
    if (!isTouchCompact()) return 8.25;
    const kb = keyboardFrame().height;
    if (kb > 0) return 8;
    const safeBottom = safeArea().bottom;
    if (platform.os === "ios") return Math.max(12, safeBottom);
    return 8 + Math.max(0, safeBottom);
  };

  const cardShadow = (): BoxShadowLayer[] =>
    inputFocused()
      ? [
          { x: 0, y: 5, blur: 18, spread: 0, color: token("glass-shadow") },
          { x: 0, y: 1, blur: 0, spread: 0, color: token("glass-specular"), inset: true },
        ]
      : [
          { x: 0, y: 4, blur: 16, spread: 0, color: token("glass-shadow") },
          { x: 0, y: 1, blur: 0, spread: 0, color: token("glass-specular"), inset: true },
        ];

  const send = () => {
    const key = props.subagentKeyJson();
    const message = text();
    if (!key || !canSubmit()) return;
    const res = dispatchSessionCommand(
      { type: "steerSubagent", subagentKeyJson: key, message },
      props.host,
    );
    if (res.ok) {
      draftText.set("");
      clearSubagentSteerDraft(key);
      measuredHeight.set(null);
    }
  };

  const probeReceipt = () => {
    const key = props.subagentKeyJson();
    const reqId = props.steer().receipt?.requestId;
    if (!key || !reqId || !props.steer().receipt?.canProbeReceipt) return;
    dispatchSessionCommand(
      { type: "probeSubagentSteerReceipt", subagentKeyJson: key, requestId: reqId },
      props.host,
    );
  };

  effect(() => {
    if (!inputFocused() || composing() || !props.steer().supported) return;
    return keymap.bind(
      "mod+enter",
      () => {
        if (canSubmit()) send();
      },
      { when: "always", forFocus: true, overFocused: true },
    );
  });

  const minInnerHeight = () => (isTouchCompact() ? 28 : 36);
  const maxInnerHeight = () => (isTouchCompact() ? 120 : 140);
  const inputHeight = () =>
    Math.max(minInnerHeight(), measuredHeight() ?? minInnerHeight());
  const overflowing = () => (measuredHeight() ?? 0) > maxInnerHeight();

  const receipt = () => props.steer().receipt;
  const hasFooterInfo = () =>
    overLimit() ||
    nearLimit() ||
    Boolean(props.steer().disabledReason) ||
    Boolean(receipt() && receipt()!.phase !== "idle");

  return (
    <If when={props.steer().visible}>
      <View
        class="w-full mx-auto flex-col flex-none px-[12px]"
        style={{ maxWidth: 656, paddingBottom: bottomInset() }}
      >
        <View
          testID="subagent-steer-composer"
          class={`w-full flex-col border-[0.5px] transition-colors duration-[130ms] ease-out motion-reduce:transition-none ${
            inputFocused()
              ? "bg-composer border-foreground/25"
              : "bg-composer border-glass-edge"
          } ${isTouchCompact() ? "rounded-[22px]" : "rounded-[19px]"}`}
          style={{ boxShadow: cardShadow() }}
        >
          <If when={props.steer().supported}>
            <View class={isTouchCompact() ? "px-[16px]" : "px-[14px]"}>
              <Scroll
                class="w-full flex-none"
                style={{
                  minHeight: minInnerHeight() + 20,
                  maxHeight: maxInnerHeight() + 20,
                }}
                contentClass="py-[10px]"
                scrollbar={overflowing()}
                bounces={false}
              >
                <Input
                  testID="subagent-steer-input"
                  value={text()}
                  placeholder={trSession("subagents-steer-placeholder", undefined, props.host)}
                  accessibilityLabel={trSession("subagents-steer-placeholder", undefined, props.host)}
                  multiline
                  readonly={!props.steer().canSend}
                  submitBehavior="newline"
                  returnKeyType="default"
                  scrollbar={false}
                  onFocus={() => inputFocused.set(true)}
                  onBlur={() => inputFocused.set(false)}
                  onCompositionChange={(e: { composing: boolean }) => composing.set(e.composing)}
                  onChange={(e) => {
                    draftText.set(e.value);
                    const key = props.subagentKeyJson();
                    if (key) setSubagentSteerDraft(key, e.value);
                  }}
                  onContentSizeChange={(e) => measuredHeight.set(Math.ceil(e.size.height))}
                  style={{
                    minHeight: minInnerHeight(),
                    height: inputHeight(),
                    ...scaleUiFont(isTouchCompact() ? 16 : 14.5, isTouchCompact() ? 24 : 22),
                    placeholderColor: token("muted-foreground"),
                    caretColor: token("foreground"),
                    selectionColor: token("text-selection"),
                  }}
                  class={`w-full bg-transparent ${
                    isTouchCompact() ? TYPE.mobileBody : "text-[14.5px] leading-[22px]"
                  } text-foreground placeholder:text-muted-foreground`}
                />
              </Scroll>
            </View>
          </If>

          <View
            class={`flex-row items-center justify-between gap-2 min-w-0 ${
              props.steer().supported
                ? isTouchCompact()
                  ? "px-[10px] pt-0 pb-[7px]"
                  : "px-[10px] pt-0 pb-[8px]"
                : "px-[12px] py-[8px]"
            }`}
          >
            <View class="flex-1 min-w-0 flex-row items-center gap-2">
              <If when={overLimit()}>
                <Text
                  testID="subagent-steer-limit-error"
                  class="text-[11px] leading-[15px] text-status-error tabular-nums truncate"
                  style={{ numberOfLines: 1 }}
                >
                  {trSession("subagents-steer-limit-exceeded", undefined, props.host)}
                </Text>
              </If>
              <If when={!overLimit() && nearLimit()}>
                <Text class="text-[11px] leading-[15px] text-status-warning tabular-nums">
                  {`${byteCount()}/${props.steer().maxBytes}`}
                </Text>
              </If>
              <If when={!overLimit() && Boolean(receipt()) && receipt()!.phase !== "idle"}>
                <View
                  testID="subagent-steer-receipt"
                  class="flex-1 min-w-0 flex-row items-center gap-1.5"
                >
                  <If when={receipt()!.phase === "sending" || receipt()!.phase === "queued"}>
                    <Spinner size={11} tintColor={token("icon-active")} />
                  </If>
                  <If when={receipt()!.phase !== "sending" && receipt()!.phase !== "queued"}>
                    <StatusDot tone={receiptTone(receipt()!.phase)} size={6} />
                  </If>
                  <Text
                    class={`text-[11px] leading-[15px] flex-1 min-w-0 truncate ${receiptTextClass(receipt()!.phase)}`}
                    style={{ numberOfLines: 1 }}
                  >
                    {receiptText(receipt()!, props.host)}
                  </Text>
                  <If when={receipt()!.canProbeReceipt}>
                    <BaseButton
                      testID="subagent-steer-probe"
                      accessibilityLabel={trSession("subagents-steer-check-status", undefined, props.host)}
                      onPress={probeReceipt}
                      class={`flex-none rounded-[6px] px-1.5 py-0.5 hover:bg-foreground/8 active:bg-foreground/12 ${MOTION_CLASS.button}`}
                    >
                      <Text class="text-[11px] leading-[14px] font-medium text-primary">
                        {trSession("subagents-steer-check-status", undefined, props.host)}
                      </Text>
                    </BaseButton>
                  </If>
                </View>
              </If>
              <If
                when={
                  !overLimit() &&
                  (!receipt() || receipt()!.phase === "idle") &&
                  Boolean(props.steer().disabledReason)
                }
              >
                <Text
                  testID="subagent-steer-disabled-hint"
                  class="text-[11px] leading-[15px] text-muted-foreground truncate"
                  style={{ numberOfLines: 1 }}
                >
                  {props.steer().disabledReason ?? ""}
                </Text>
              </If>
              <If when={!hasFooterInfo()}>
                <View class="flex-1" />
              </If>
            </View>

            <If when={props.steer().supported}>
              <BaseButton
                testID="subagent-steer-send"
                accessibilityLabel={trSession("subagents-steer-send", undefined, props.host)}
                disabled={!canSubmit()}
                onPress={send}
                class={`flex-none items-center justify-center rounded-full ${MOTION_CLASS.iconButton} disabled:active:scale-100 ${
                  isTouchCompact() ? "w-[44px] h-[44px]" : "w-[30px] h-[30px]"
                }`}
              >
                <View
                  testID="subagent-steer-send-surface"
                  class={`items-center justify-center rounded-full transition-[background-color,opacity] duration-[130ms] ease-out motion-reduce:transition-none ${
                    isTouchCompact() ? "w-[36px] h-[36px]" : "w-[30px] h-[30px]"
                  } ${
                    sendDisabledVisual()
                      ? "border-[0.5px] border-glass-edge bg-glass-fill opacity-55"
                      : "bg-primary opacity-100"
                  }`}
                  style={{
                    boxShadow: sendDisabledVisual() ? glassShadow() : glassLiftedShadow(),
                  }}
                >
                  <If
                    when={props.steer().sending}
                    else={
                      <Icon
                        name="arrow-up"
                        size={isTouchCompact() ? 18 : 16}
                        tintColor={token(sendDisabledVisual() ? "icon" : "primary-foreground")}
                      />
                    }
                  >
                    <Spinner size={15} tintColor={token("primary-foreground")} />
                  </If>
                </View>
              </BaseButton>
            </If>
          </View>
        </View>
      </View>
    </If>
  );
}
