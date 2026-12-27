import { Badge, Button, Card, Icon, isTouchCompact, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Text, token, View } from "nsh";
import { trCommon, trSession } from "../state/i18n";
import { dispatchSessionCommand } from "../state/store";
import type { PermissionPromptDto } from "../state/types";

/** Explicit agent permission prompt cards rendered in the composer shelf. */
export function PermissionBanner(props: {
  sessionKeyJson: () => string;
  permissions: () => PermissionPromptDto[];
  host?: HostContext;
}) {
  return (
    <Each of={props.permissions()} key={(perm) => perm.requestId}>
      {(perm) => (
        <Card
          testID={`session-permission-${perm().requestId}`}
          surface="card"
          class={`w-full flex-col gap-2.5 border border-border/60 p-3 ${
            isTouchCompact() ? "rounded-[16px]" : "rounded-[12px]"
          }`}
        >
          <View class="flex-row items-center gap-2">
            <Icon name="alert-circle" size={16} tintColor={token("status-warning")} />
            <Text class={`${TYPE.bodySmall} font-semibold text-foreground`}>
              {trSession("composer-permission-title", undefined, props.host)}
            </Text>
            <If when={Boolean(perm().tool)}>
              <Badge tone="warning" label={perm().tool} />
            </If>
          </View>
          <If when={Boolean(perm().title)}>
            <Text class={`${TYPE.bodySmall} text-foreground font-mono`}>
              {perm().title}
            </Text>
          </If>
          <If when={Boolean(perm().status)}>
            <Text class={`${TYPE.secondary} text-muted-foreground`}>
              {perm().status}
            </Text>
          </If>
          <View class="flex-row flex-wrap items-center justify-end gap-2">
            <Button
              testID={`session-permission-cancel-${perm().requestId}`}
              size="sm"
              variant="ghost"
              label={trCommon(props.host, "common-cancel", "Cancel")}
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
            />
            <Each of={perm().options} key={(opt) => opt.id}>
              {(opt) => {
                const variant = () =>
                  opt().kind === "allowOnce" || opt().kind === "allowAlways"
                    ? opt().kind === "allowOnce"
                      ? "primary"
                      : "secondary"
                    : opt().kind === "rejectAlways"
                      ? "destructive"
                      : "secondary";
                return (
                  <Button
                    testID={`session-permission-opt-${perm().requestId}-${opt().id}`}
                    size="sm"
                    variant={variant()}
                    label={opt().label}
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
                  />
                );
              }}
            </Each>
          </View>
        </Card>
      )}
    </Each>
  );
}
