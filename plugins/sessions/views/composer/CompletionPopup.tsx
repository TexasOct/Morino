import { Button, Icon, MOTION_CLASS, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Scroll, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { trSession } from "../state/i18n";
import { dispatchSessionCommand } from "../state/store";
import type { CompletionDto } from "../state/types";

/** Floating `/` slash-command and `@` workspace-file completion popup above the composer. */
export function CompletionPopup(props: {
  sessionKeyJson: () => string;
  completion: () => CompletionDto | null;
  host?: HostContext;
}) {
  return (
    <If when={Boolean(props.completion() && props.completion()!.items.length > 0)}>
      <View
        testID="session-composer-completion"
        class="w-full flex-col overflow-hidden rounded-[12px] border border-border/60 bg-popover shadow-md mb-2"
      >
        <If when={Boolean(props.completion()?.warning)}>
          <View class="flex-row items-center justify-between gap-2 border-b border-border/40 bg-inset px-3 py-1.5">
            <Text class={`${TYPE.secondary} text-muted-foreground flex-1`}>
              {props.completion()?.warning ?? ""}
            </Text>
            <Button
              testID="session-completion-retry"
              size="sm"
              variant="ghost"
              label={trSession("composer-retry-connection", undefined, props.host)}
              onPress={() => {
                dispatchSessionCommand(
                  { type: "composerRetryDiscovery", sessionKeyJson: props.sessionKeyJson() },
                  props.host,
                );
              }}
            />
          </View>
        </If>
        <Scroll class="max-h-[220px]" contentClass="gap-0.5 p-1">
          <Each of={props.completion()?.items ?? []} key={(item) => item.id}>
            {(item) => (
              <BaseButton
                testID={`session-completion-item-${item().index}`}
                selected={item().selected}
                disabled={Boolean(props.completion()?.acceptDisabled)}
                onPress={() => {
                  dispatchSessionCommand(
                    {
                      type: "composerSelectCompletion",
                      sessionKeyJson: props.sessionKeyJson(),
                      index: item().index,
                    },
                    props.host,
                  );
                }}
                class={`w-full flex-row items-center gap-2 rounded-[8px] px-2.5 py-1.5 ${MOTION_CLASS.row} ${
                  item().selected ? "bg-selected-row" : "hover:bg-hover/70"
                }`}
              >
                <Icon
                  name={
                    item().trigger === "@"
                      ? item().isDirectory
                        ? "folder"
                        : "file-text"
                      : "code"
                  }
                  size={14}
                  tintColor={token(item().selected ? "icon-active" : "icon")}
                />
                <Text
                  class={`${TYPE.bodySmall} font-medium text-foreground flex-none`}
                >
                  {item().primaryLabel}
                </Text>
                <If when={Boolean(item().description)}>
                  <Text
                    class={`${TYPE.secondary} text-muted-foreground flex-1 min-w-0 truncate`}
                    style={{ numberOfLines: 1 }}
                  >
                    {item().description}
                  </Text>
                </If>
              </BaseButton>
            )}
          </Each>
        </Scroll>
      </View>
    </If>
  );
}
