import {
  GLASS_CLASS,
  glassLiftedShadow,
  glassShadow,
  Icon,
  isTouchCompact,
  MOTION_CLASS,
  scaleUiRole,
  TYPE,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { trSession } from "../state/i18n";
import { dispatchSessionCommand } from "../state/store";
import type { ExtensionPromptDto } from "../state/types";

/** Renders agent extension prompts (`select`, `confirm`, `input`, `editor`) in the composer shelf. */
export function ExtensionPrompt(props: {
  sessionKeyJson: () => string;
  extension: () => ExtensionPromptDto | null;
  host?: HostContext;
}) {
  const draftValue = signal("");
  const selectedOption = signal<string | null>(null);
  let lastVersion = -1;

  const currentExt = () => {
    const ext = props.extension();
    if (ext && ext.version !== lastVersion) {
      lastVersion = ext.version;
      draftValue.set(ext.prefill ?? "");
      selectedOption.set(null);
    }
    return ext;
  };

  const respond = (
    answerKind: "text" | "confirm" | "cancel",
    value?: string,
    confirmed?: boolean,
  ) => {
    const ext = currentExt();
    if (!ext || !ext.enabled) return;
    dispatchSessionCommand(
      {
        type: "composerRespondExtension",
        sessionKeyJson: props.sessionKeyJson(),
        version: ext.version,
        answerKind,
        value: value ?? null,
        confirmed: confirmed ?? null,
      },
      props.host,
    );
  };

  const pillHeight = () => (isTouchCompact() ? "h-[34px]" : "h-[28px]");

  return (
    <If when={Boolean(currentExt())}>
      <View
        testID="session-extension-prompt"
        class={`w-full flex-col gap-2.5 border-[0.5px] border-glass-edge bg-card/92 p-3 ${
          isTouchCompact() ? "rounded-[16px]" : "rounded-[14px]"
        }`}
        style={{ boxShadow: glassLiftedShadow() }}
      >
        <View class="flex-col gap-1.5">
          <View class="flex-row items-center gap-2 min-w-0">
            <View class="w-[26px] h-[26px] flex-none items-center justify-center rounded-[8px] bg-primary/12">
              <Icon name="keyboard" size={14} tintColor={token("primary")} />
            </View>
            <Text
              class={`${TYPE.bodySmall} font-semibold text-foreground flex-1 min-w-0 truncate`}
              style={scaleUiRole("bodySmall", { numberOfLines: 1 })}
            >
              {currentExt()?.title || trSession("session-extension-request", undefined, props.host)}
            </Text>
            <If when={currentExt()?.deadlineRemainingMs != null}>
              <View
                class="flex-none rounded-full border-[0.5px] border-glass-edge bg-glass-fill px-2 py-0.5"
                style={{ boxShadow: glassShadow() }}
              >
                <Text
                  class={`${TYPE.caption} text-muted-foreground`}
                  style={scaleUiRole("caption", { fontVariant: ["tabular-nums"] })}
                >
                  {trSession(
                    "session-extension-expires",
                    { count: Math.max(0, Math.ceil((currentExt()?.deadlineRemainingMs ?? 0) / 1000)) },
                    props.host,
                  )}
                </Text>
              </View>
            </If>
          </View>
          <If when={Boolean(currentExt()?.message)}>
            <Text class={`${TYPE.bodySmall} text-muted-foreground`} style={scaleUiRole("bodySmall")}>
              {currentExt()?.message ?? ""}
            </Text>
          </If>
        </View>

        <If when={currentExt()?.method === "select"}>
          <View class="flex-col gap-1">
            <Each of={currentExt()?.options ?? []} key={(opt) => opt}>
              {(opt) => {
                const isSelected = () => selectedOption() === opt();
                return (
                  <BaseButton
                    selected={isSelected()}
                    disabled={!currentExt()?.enabled}
                    onPress={() => {
                      selectedOption.set(opt());
                      respond("text", opt());
                    }}
                    class={`w-full flex-row items-center gap-2 border-[0.5px] ${MOTION_CLASS.row} ${
                      isTouchCompact()
                        ? "min-h-[44px] rounded-[12px] px-3 py-2"
                        : "rounded-[9px] px-2.5 py-2"
                    } ${
                      isSelected()
                        ? "bg-selected-row border-glass-edge"
                        : "bg-inset/60 border-transparent hover:bg-foreground/6"
                    } ${!currentExt()?.enabled ? "opacity-45" : "opacity-100"}`}
                    style={isSelected() ? { boxShadow: glassShadow() } : undefined}
                  >
                    <Text
                      class={`${isTouchCompact() ? TYPE.mobileUi : TYPE.bodySmall} text-foreground flex-1 min-w-0 truncate`}
                      style={scaleUiRole(isTouchCompact() ? "mobileUi" : "bodySmall", { numberOfLines: 1 })}
                    >
                      {opt()}
                    </Text>
                    <If when={isSelected()}>
                      <Icon name="check" size={14} tintColor={token("primary")} />
                    </If>
                  </BaseButton>
                );
              }}
            </Each>
          </View>
        </If>

        <If when={currentExt()?.method === "input" || currentExt()?.method === "editor"}>
          <Input
            testID="session-extension-input"
            value={draftValue()}
            placeholder={
              currentExt()?.placeholder ||
              trSession("session-extension-response-placeholder", undefined, props.host)
            }
            multiline={currentExt()?.method === "editor"}
            readonly={!currentExt()?.enabled}
            onChange={(e) => draftValue.set(e.value)}
            onSubmit={() => {
              if (currentExt()?.method === "input" && currentExt()?.enabled) {
                respond("text", draftValue());
              }
            }}
            style={{ ...scaleUiRole("bodySmall"), placeholderColor: token("muted-foreground") }}
            class={`w-full border-[0.5px] border-border/60 bg-composer px-3 py-2 ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground outline-none transition-colors duration-[130ms] ease-out motion-reduce:transition-none focus:border-ring/65 ${
              isTouchCompact() ? "rounded-[12px]" : "rounded-[10px]"
            } ${currentExt()?.method === "editor" ? "min-h-[84px]" : "h-[36px]"}`}
          />
        </If>

        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="flex-1 min-w-0">
            <If when={Boolean(currentExt()?.status)}>
              <Text
                class={`${TYPE.secondary} text-muted-foreground truncate`}
                style={scaleUiRole("secondary", { numberOfLines: 1 })}
              >
                {currentExt()?.status ?? ""}
              </Text>
            </If>
          </View>
          <View class="flex-row flex-wrap items-center justify-end gap-1.5 flex-none">
            <BaseButton
              testID="session-extension-decline"
              accessibilityLabel={trSession("session-decline", undefined, props.host)}
              disabled={!currentExt()?.enabled}
              onPress={() => respond("cancel")}
              class={`flex-none flex-row items-center justify-center px-3 ${GLASS_CLASS.pill} ${MOTION_CLASS.button} ${pillHeight()} ${
                !currentExt()?.enabled ? "opacity-45" : "opacity-100"
              }`}
              style={{ boxShadow: glassShadow() }}
            >
              <Text class={`${TYPE.secondary} text-muted-foreground`} style={scaleUiRole("secondary")}>
                {trSession("session-decline", undefined, props.host)}
              </Text>
            </BaseButton>
            <If when={currentExt()?.method === "confirm"}>
              <BaseButton
                testID="session-extension-confirm"
                accessibilityLabel={trSession("session-submit", undefined, props.host)}
                disabled={!currentExt()?.enabled}
                onPress={() => respond("confirm", undefined, true)}
                class={`flex-none flex-row items-center justify-center rounded-full bg-primary px-3.5 ${MOTION_CLASS.button} ${pillHeight()} ${
                  !currentExt()?.enabled ? "opacity-45" : "opacity-100"
                }`}
              >
                <Text class={`${TYPE.secondary} font-medium text-primary-foreground`} style={scaleUiRole("secondary")}>
                  {trSession("session-submit", undefined, props.host)}
                </Text>
              </BaseButton>
            </If>
            <If when={currentExt()?.method === "input" || currentExt()?.method === "editor"}>
              <BaseButton
                testID="session-extension-submit"
                accessibilityLabel={trSession("session-submit", undefined, props.host)}
                disabled={!currentExt()?.enabled}
                onPress={() => respond("text", draftValue())}
                class={`flex-none flex-row items-center justify-center rounded-full bg-primary px-3.5 ${MOTION_CLASS.button} ${pillHeight()} ${
                  !currentExt()?.enabled ? "opacity-45" : "opacity-100"
                }`}
              >
                <Text class={`${TYPE.secondary} font-medium text-primary-foreground`} style={scaleUiRole("secondary")}>
                  {trSession("session-submit", undefined, props.host)}
                </Text>
              </BaseButton>
            </If>
          </View>
        </View>
      </View>
    </If>
  );
}
