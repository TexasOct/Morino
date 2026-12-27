import {
  BrandLogo,
  IconButton,
  isTouchCompact,
  Spinner,
  TYPE,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { effect, keymap, signal, Text, token, View, type BoxShadowLayer } from "nsh";
import { Input } from "nsh/base";
import { trSession } from "../state/i18n";
import {
  clearEmptyDraftText,
  dispatchSessionCommand,
  getEmptyDraftText,
  setEmptyDraftText,
  useDraftSnapshot,
} from "../state/store";

/**
 * Centered empty-workspace first-prompt draft surface matching the Dia
 * composer aesthetic across desktop and mobile. Text state lives in TSX;
 * Rust only receives `draftSubmit` and reports reset settlement via `resetSeq`.
 */
export function SessionDraftEmpty(props: { host: HostContext }) {
  const wsKey = () => props.host.workspace.active()?.key ?? null;
  const draft = useDraftSnapshot(wsKey);
  const composing = signal(false);
  const focused = signal(false);
  const measuredHeight = signal<number | null>(null);
  let lastResetSeq = 0;

  effect(() => {
    const snap = draft();
    if (snap.resetSeq > lastResetSeq) {
      lastResetSeq = snap.resetSeq;
      const resetKey = snap.resetWorkspaceKey;
      if (resetKey) {
        queueMicrotask(() => clearEmptyDraftText(resetKey));
      }
    }
  });

  const text = () => getEmptyDraftText(draft().workspaceKey ?? wsKey());
  const sendDisabled = () => !draft().connected || draft().busy || !text().trim() || composing();

  const submit = () => {
    const snap = draft();
    const key = snap.workspaceKey ?? wsKey();
    if (!key || sendDisabled()) return;
    dispatchSessionCommand(
      { type: "draftSubmit", workspaceKeyJson: key, text: text() },
      props.host,
    );
  };

  effect(() => {
    if (!focused() || composing()) return;
    return keymap.bind("mod+enter", submit, {
      when: "always",
      forFocus: true,
      overFocused: true,
    });
  });

  const minHeight = () => (isTouchCompact() ? 44 : 56);
  const maxHeight = () => (isTouchCompact() ? 140 : 180);
  const resolvedHeight = () => {
    const h = measuredHeight();
    if (h !== null && h > 0) {
      return Math.min(maxHeight(), Math.max(minHeight(), h + 2));
    }
    return minHeight();
  };
  const overflowing = () => {
    const h = measuredHeight();
    return h !== null && h > maxHeight();
  };

  const cardShadow = (): BoxShadowLayer[] =>
    focused()
      ? [
          { x: 0, y: 5, blur: 18, spread: 0, color: token("glass-shadow") },
          { x: 0, y: 1, blur: 0, spread: 0, color: token("glass-specular"), inset: true },
        ]
      : [
          { x: 0, y: 4, blur: 16, spread: 0, color: token("glass-shadow") },
          { x: 0, y: 1, blur: 0, spread: 0, color: token("glass-specular"), inset: true },
        ];

  const placeholder = () => trSession("session-composer-placeholder", undefined, props.host);

  return (
    <View
      testID="session-empty-draft"
      class="flex-1 w-full h-full flex-col items-center justify-center px-4 md:px-6"
    >
      <View
        class="w-full flex-col items-center gap-5"
        style={{ maxWidth: 680 }}
      >
        <View class="flex-col items-center gap-2">
          <BrandLogo size={isTouchCompact() ? 40 : 32} />
          <Text
            class={`${isTouchCompact() ? TYPE.display : TYPE.heading} font-semibold text-foreground text-center`}
          >
            {trSession("shell-create-session", undefined, props.host)}
          </Text>
          <Text class={`${TYPE.bodySmall} text-muted-foreground text-center`}>
            {placeholder()}
          </Text>
        </View>

        <View
          class={`w-full flex-col gap-2 border px-[14px] pt-[12px] pb-[10px] transition duration-[130ms] ease-out motion-reduce:transition-none ${
            focused()
              ? "bg-composer/92 border-foreground/25"
              : "bg-composer/84 border-composer-border/80"
          } ${isTouchCompact() ? "rounded-[22px]" : "rounded-[19px]"}`}
          style={{ boxShadow: cardShadow() }}
        >
          <Input
            testID="session-draft-input"
            value={text()}
            placeholder={placeholder()}
            accessibilityLabel={placeholder()}
            multiline
            readonly={draft().busy || !draft().connected}
            submitBehavior="newline"
            returnKeyType="default"
            scrollbar={overflowing()}
            onFocus={() => focused.set(true)}
            onBlur={() => focused.set(false)}
            onCompositionChange={(e: { composing: boolean }) => composing.set(e.composing)}
            onContentSizeChange={(e) => measuredHeight.set(Math.ceil(e.size.height))}
            onChange={(e) => {
              const key = draft().workspaceKey ?? wsKey();
              if (!key) return;
              setEmptyDraftText(key, e.value);
            }}
            style={{
              height: resolvedHeight(),
              placeholderColor: token("muted-foreground"),
              caretColor: token("foreground"),
            }}
            class={`w-full bg-transparent ${
              isTouchCompact() ? TYPE.mobileBody : "text-[14.5px] leading-[22px]"
            } text-foreground placeholder:text-muted-foreground`}
          />

          <View class="flex-row items-center justify-between gap-2 pt-1">
            <View class="flex-row items-center gap-2 min-w-0 flex-1">
              <If when={draft().busy}>
                <Spinner size={14} />
              </If>
            </View>
            <IconButton
              testID="session-draft-send"
              icon="arrow-up"
              label={trSession("session-send-accessibility", undefined, props.host)}
              size={isTouchCompact() ? "lg" : "md"}
              tone="default"
              disabled={sendDisabled()}
              onPress={submit}
            />
          </View>
        </View>
      </View>
    </View>
  );
}
