import { TYPE } from "@morino/kit";
import { Badge, Card, Icon } from "@morino/kit";
import type { PluginDiagnostic } from "@morino/sdk";
import { Text, token, View } from "nsh";

/** Isolated diagnostic fallback shown when a plugin lacks a required Rust backend or capability. */
export function PluginUnavailableCard(props: {
  pluginId: string;
  errors: PluginDiagnostic[];
}) {
  return (
    <View class="flex-1 items-center justify-center p-6">
      <Card surface="inset" class="w-full max-w-[460px] p-4 gap-2.5 border-destructive/40">
        <View class="flex-row items-center justify-between gap-2">
          <View class="flex-row items-center gap-2">
            <Icon name="alert-circle" size={16} tintColor={token("status-error")} />
            <Text class={`${TYPE.projectTitle} font-semibold text-foreground`}>
              {`Plugin unavailable: ${props.pluginId}`}
            </Text>
          </View>
          <Badge tone="error" label="diagnostic" />
        </View>
        <Each of={props.errors} key={(err) => err.message}>
          {(err) => (
            <Text class={`${TYPE.small} text-muted-foreground`}>{err().message}</Text>
          )}
        </Each>
      </Card>
    </View>
  );
}
