import { TYPE } from "@morino/kit";
import { effect, Scroll, signal, Text, View } from "nsh";
import { Button, Card } from "@morino/kit";
import { MorinoPlugins } from "morino-client/native";

/** Generic TSX host for a pure-Rust plugin panel (no plugin-specific TSX file). */
export function RustPluginPanel(props: {
  pluginId: string;
  pluginName: string;
  kind: string;
  title: string;
}) {
  const output = signal("Ready");
  const invoke = (action: string) => {
    try {
      const result = MorinoPlugins.invoke(props.pluginId, action, null, "{}");
      output.set(result.ok ? result.dataJson : result.error ?? "invoke failed");
    } catch (error) {
      output.set(error instanceof Error ? error.message : String(error));
    }
  };
  effect(() => {
    queueMicrotask(() => invoke("status"));
  });
  return (
    <View class="flex-1 flex-col min-w-0 min-h-0 p-4 gap-3 bg-pane">
      <View class="flex-row items-center justify-between gap-3">
        <View class="flex-col gap-1 min-w-0">
          <Text class={`${TYPE.ui} font-semibold text-foreground`}>{props.title}</Text>
          <Text class={`${TYPE.workspaceMetadata} text-muted-foreground`}>
            {`${props.pluginName} · pure Rust plugin · ${props.pluginId}`}
          </Text>
        </View>
        <Button
          testID={`rust-plugin-invoke-${props.kind}`}
          size="sm"
          variant="secondary"
          label="Invoke Rust"
          onPress={() => invoke("status")}
        />
      </View>
      <Card surface="inset" class="flex-1 min-h-0 overflow-hidden">
        <Scroll class="flex-1 min-w-0 min-h-0" contentClass="p-3">
          <Text
            testID={`rust-plugin-output-${props.kind}`}
            class={`${TYPE.small} font-mono text-foreground`}
            style={{ fontFamily: "var(--font-terminal, var(--font-mono, monospace))" }}
          >
            {output()}
          </Text>
        </Scroll>
      </Card>
    </View>
  );
}
