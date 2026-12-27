import { Button, Card, isTouchCompact, ListRow, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { signal, Text, View } from "nsh";
import { Input } from "nsh/base";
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

  return (
    <If when={Boolean(currentExt())}>
      <Card
        testID="session-extension-prompt"
        surface="card"
        class={`w-full flex-col gap-2.5 border border-border/60 p-3 ${
          isTouchCompact() ? "rounded-[16px]" : "rounded-[12px]"
        }`}
      >
        <View class="flex-col gap-1">
          <Text class={`${TYPE.bodySmall} font-semibold text-foreground`}>
            {currentExt()?.title || trSession("session-extension-request", undefined, props.host)}
          </Text>
          <If when={Boolean(currentExt()?.message)}>
            <Text class={`${TYPE.bodySmall} text-muted-foreground`}>
              {currentExt()?.message ?? ""}
            </Text>
          </If>
          <If when={currentExt()?.deadlineRemainingMs != null}>
            <Text class={`${TYPE.secondary} text-muted-foreground`}>
              {trSession(
                "session-extension-expires",
                { count: Math.max(0, Math.ceil((currentExt()?.deadlineRemainingMs ?? 0) / 1000)) },
                props.host,
              )}
            </Text>
          </If>
        </View>

        <If when={currentExt()?.method === "select"}>
          <View class="flex-col gap-1">
            <Each of={currentExt()?.options ?? []} key={(opt) => opt}>
              {(opt) => (
                <ListRow
                  title={opt()}
                  selected={selectedOption() === opt()}
                  disabled={!currentExt()?.enabled}
                  onPress={() => {
                    selectedOption.set(opt());
                    respond("text", opt());
                  }}
                />
              )}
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
            class={`w-full rounded-[8px] border border-input bg-composer px-2.5 py-2 ${TYPE.bodySmall} text-foreground ${
              currentExt()?.method === "editor" ? "min-h-[84px]" : "h-[34px]"
            }`}
          />
        </If>

        <If when={Boolean(currentExt()?.status)}>
          <Text class={`${TYPE.secondary} text-muted-foreground`}>
            {currentExt()?.status ?? ""}
          </Text>
        </If>

        <View class="flex-row items-center justify-end gap-2">
          <Button
            testID="session-extension-decline"
            size="sm"
            variant="ghost"
            label={trSession("session-decline", undefined, props.host)}
            disabled={!currentExt()?.enabled}
            onPress={() => respond("cancel")}
          />
          <If when={currentExt()?.method === "confirm"}>
            <Button
              testID="session-extension-confirm"
              size="sm"
              variant="primary"
              label={trSession("session-submit", undefined, props.host)}
              disabled={!currentExt()?.enabled}
              onPress={() => respond("confirm", undefined, true)}
            />
          </If>
          <If when={currentExt()?.method === "input" || currentExt()?.method === "editor"}>
            <Button
              testID="session-extension-submit"
              size="sm"
              variant="primary"
              label={trSession("session-submit", undefined, props.host)}
              disabled={!currentExt()?.enabled}
              onPress={() => respond("text", draftValue())}
            />
          </If>
        </View>
      </Card>
    </If>
  );
}
