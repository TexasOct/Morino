import {
  GLASS_CLASS,
  glassLiftedShadow,
  glassShadow,
  Icon,
  isTouchCompact,
  MOTION_CLASS,
  scaleMonoFont,
  scaleUiRole,
  TYPE,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { trCommon, trSession } from "../state/i18n";
import { dispatchSessionCommand } from "../state/store";
import type { PermissionPromptDto } from "../state/types";

/** Explicit agent permission prompt cards rendered in the composer shelf. */
export function PermissionBanner(props: {
  sessionKeyJson: () => string;
  permissions: () => PermissionPromptDto[];
  host?: HostContext;
}) {
  const pillHeight = () => (isTouchCompact() ? "h-[34px]" : "h-[28px]");

  return (
    <Each of={props.permissions()} key={(perm) => perm.requestId}>
      {(perm) => (
        <View
          testID={`session-permission-${perm().requestId}`}
          class={`w-full flex-col gap-2.5 border-[0.5px] border-glass-edge bg-card/92 p-3 ${
            isTouchCompact() ? "rounded-[16px]" : "rounded-[14px]"
          }`}
          style={{ boxShadow: glassLiftedShadow() }}
        >
          <View class="flex-row items-center gap-2 min-w-0">
            <View class="w-[26px] h-[26px] flex-none items-center justify-center rounded-[8px] bg-status-warning/14">
              <Icon name="alert-circle" size={14} tintColor={token("status-warning")} />
            </View>
            <Text
              class={`${TYPE.bodySmall} font-semibold text-foreground flex-1 min-w-0 truncate`}
              style={scaleUiRole("bodySmall", { numberOfLines: 1 })}
            >
              {trSession("composer-permission-title", undefined, props.host)}
            </Text>
            <If when={Boolean(perm().tool)}>
              <View
                class="flex-none rounded-full border-[0.5px] border-glass-edge bg-glass-fill px-2 py-0.5"
                style={{ boxShadow: glassShadow() }}
              >
                <Text
                  class="font-mono text-[11px] leading-[14px] text-muted-foreground"
                  style={scaleMonoFont(11, 14)}
                >
                  {perm().tool}
                </Text>
              </View>
            </If>
          </View>
          <If when={Boolean(perm().title)}>
            <View class="w-full rounded-[9px] border-[0.5px] border-border/45 bg-inset/85 px-2.5 py-2">
              <Text
                class={`${TYPE.bodySmall} text-foreground font-mono`}
                style={scaleMonoFont(isTouchCompact() ? 15 : 13, isTouchCompact() ? 20 : 18, {
                  userSelect: "text",
                })}
              >
                {perm().title}
              </Text>
            </View>
          </If>
          <View class="flex-row flex-wrap items-center justify-between gap-2">
            <View class="flex-1 min-w-0">
              <If when={Boolean(perm().status)}>
                <Text
                  class={`${TYPE.secondary} text-muted-foreground truncate`}
                  style={scaleUiRole("secondary", { numberOfLines: 1 })}
                >
                  {perm().status}
                </Text>
              </If>
            </View>
            <View class="flex-row flex-wrap items-center justify-end gap-1.5 flex-none">
              <BaseButton
                testID={`session-permission-cancel-${perm().requestId}`}
                accessibilityLabel={trCommon(props.host, "common-cancel", "Cancel")}
                disabled={!perm().enabled}
                onPress={() => {
                  dispatchSessionCommand(
                    {
                      type: "composerDecidePermission",
                      sessionKeyJson: props.sessionKeyJson(),
                      requestId: perm().requestId,
                      optionId: null,
                    },
                    props.host,
                  );
                }}
                class={`flex-none flex-row items-center justify-center px-3 ${GLASS_CLASS.pill} ${MOTION_CLASS.button} ${pillHeight()} ${
                  !perm().enabled ? "opacity-45" : "opacity-100"
                }`}
                style={{ boxShadow: glassShadow() }}
              >
                <Text class={`${TYPE.secondary} text-muted-foreground`} style={scaleUiRole("secondary")}>
                  {trCommon(props.host, "common-cancel", "Cancel")}
                </Text>
              </BaseButton>
              <Each of={perm().options} key={(opt) => opt.id}>
                {(opt) => {
                  const isAllowOnce = () => opt().kind === "allowOnce";
                  const isRejectAlways = () => opt().kind === "rejectAlways";
                  const btnClass = () => {
                    if (isAllowOnce()) {
                      return `flex-none flex-row items-center justify-center gap-1 rounded-full bg-primary px-3 ${MOTION_CLASS.button} ${pillHeight()}`;
                    }
                    if (isRejectAlways()) {
                      return `flex-none flex-row items-center justify-center rounded-full border-[0.5px] border-destructive/35 bg-destructive/12 hover:bg-destructive/18 px-3 ${MOTION_CLASS.button} ${pillHeight()}`;
                    }
                    return `flex-none flex-row items-center justify-center px-3 ${GLASS_CLASS.pill} ${MOTION_CLASS.button} ${pillHeight()}`;
                  };
                  return (
                    <BaseButton
                      testID={`session-permission-opt-${perm().requestId}-${opt().id}`}
                      accessibilityLabel={opt().label}
                      disabled={!perm().enabled}
                      onPress={() => {
                        dispatchSessionCommand(
                          {
                            type: "composerDecidePermission",
                            sessionKeyJson: props.sessionKeyJson(),
                            requestId: perm().requestId,
                            optionId: opt().id,
                          },
                          props.host,
                        );
                      }}
                      class={`${btnClass()} ${!perm().enabled ? "opacity-45" : "opacity-100"}`}
                      style={
                        !isAllowOnce() && !isRejectAlways()
                          ? { boxShadow: glassShadow() }
                          : undefined
                      }
                    >
                      <If when={isAllowOnce()}>
                        <Icon name="check" size={12} tintColor={token("primary-foreground")} />
                      </If>
                      <Text
                        class={`${TYPE.secondary} font-medium ${
                          isAllowOnce()
                            ? "text-primary-foreground"
                            : isRejectAlways()
                              ? "text-destructive"
                              : "text-foreground"
                        }`}
                        style={scaleUiRole("secondary")}
                      >
                        {opt().label}
                      </Text>
                    </BaseButton>
                  );
                }}
              </Each>
            </View>
          </View>
        </View>
      )}
    </Each>
  );
}
