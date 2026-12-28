import {
  FileIcon,
  FolderIcon,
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
        class={`w-full flex-col overflow-hidden border-[0.5px] border-glass-edge bg-popover mb-2 ${
          isTouchCompact() ? "rounded-[16px]" : "rounded-[14px]"
        }`}
        style={{ boxShadow: glassLiftedShadow() }}
      >
        <If when={Boolean(props.completion()?.warning)}>
          <View class="flex-row items-center justify-between gap-2 border-b border-border/45 bg-inset/80 px-3 py-1.5">
            <View class="flex-row items-center gap-1.5 flex-1 min-w-0">
              <Icon name="alert-circle" size={13} tintColor={token("status-warning")} />
              <Text class={`${TYPE.secondary} text-muted-foreground flex-1 min-w-0`} style={scaleUiRole("secondary")}>
                {props.completion()?.warning ?? ""}
              </Text>
            </View>
            <BaseButton
              testID="session-completion-retry"
              accessibilityLabel={trSession("composer-retry-connection", undefined, props.host)}
              onPress={() => {
                dispatchSessionCommand(
                  { type: "composerRetryDiscovery", sessionKeyJson: props.sessionKeyJson() },
                  props.host,
                );
              }}
              class={`flex-none flex-row items-center justify-center gap-1 px-2.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button} ${
                isTouchCompact() ? "h-[30px]" : "h-[24px]"
              }`}
              style={{ boxShadow: glassShadow() }}
            >
              <Icon name="refresh-cw" size={11} tintColor={token("icon")} />
              <Text class={`${TYPE.caption} font-medium text-foreground`} style={scaleUiRole("caption")}>
                {trSession("composer-retry-connection", undefined, props.host)}
              </Text>
            </BaseButton>
          </View>
        </If>
        <Scroll
          class="max-h-[220px]"
          contentClass="gap-[2px] p-[5px]"
          fadingEdgeLength={{ start: 10, end: 10 }}
        >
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
                class={`w-full flex-row items-center gap-2 border-[0.5px] ${MOTION_CLASS.row} ${
                  isTouchCompact()
                    ? "min-h-[44px] rounded-[12px] px-3 py-2"
                    : "rounded-[8px] px-2.5 py-1.5"
                } ${
                  item().selected
                    ? "bg-selected-row border-glass-edge"
                    : "border-transparent hover:bg-foreground/6"
                }`}
                style={item().selected ? { boxShadow: glassShadow() } : undefined}
              >
                <If
                  when={item().trigger === "@"}
                  else={
                    <View class="w-[22px] h-[22px] flex-none items-center justify-center rounded-[6px] bg-foreground/6">
                      <Icon
                        name="code"
                        size={12}
                        tintColor={token(item().selected ? "icon-active" : "icon")}
                      />
                    </View>
                  }
                >
                  <View class="w-[22px] h-[22px] flex-none items-center justify-center">
                    <If
                      when={item().isDirectory}
                      else={
                        <FileIcon
                          name={item().primaryLabel}
                          size={isTouchCompact() ? 16 : 15}
                        />
                      }
                    >
                      <FolderIcon
                        name={item().primaryLabel}
                        expanded={false}
                        size={isTouchCompact() ? 16 : 15}
                      />
                    </If>
                  </View>
                </If>
                <Text
                  class={`${isTouchCompact() ? TYPE.mobileUi : TYPE.bodySmall} font-medium text-foreground flex-none`}
                  style={scaleUiRole(isTouchCompact() ? "mobileUi" : "bodySmall")}
                >
                  {item().primaryLabel}
                </Text>
                <If when={Boolean(item().description)}>
                  <Text
                    class={`${TYPE.secondary} text-muted-foreground flex-1 min-w-0 truncate`}
                    style={scaleUiRole("secondary", { numberOfLines: 1 })}
                  >
                    {item().description}
                  </Text>
                </If>
                <If when={!isTouchCompact() && item().selected}>
                  <View class="flex-none pl-1">
                    <Icon
                      name="corner-down-left"
                      size={11}
                      tintColor={token("muted-foreground")}
                    />
                  </View>
                </If>
              </BaseButton>
            )}
          </Each>
        </Scroll>
      </View>
    </If>
  );
}
