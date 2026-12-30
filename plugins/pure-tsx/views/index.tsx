import { Badge, Button, Card, Field, Icon } from "@morino/kit";
import { definePlugin, type PanelRenderContext } from "@morino/sdk";
import { signal, Text, token, View } from "nsh";

const STORAGE_KEY = "sample-pure-tsx:note";

function SampleNotesPanel(props: { ctx: PanelRenderContext }) {
  const initial = props.ctx.host.storage.get<string>(STORAGE_KEY) ?? "";
  const note = signal(initial);
  const savedCount = signal(0);

  const saveNote = () => {
    props.ctx.host.storage.set(STORAGE_KEY, note());
    savedCount.update((n) => n + 1);
  };

  const ws = () => props.ctx.host.workspace.active();

  return (
    <View class="flex-1 flex-col p-5 gap-4 min-w-0 min-h-0">
      <Card surface="inset" class="p-4 gap-3 border-border/50">
        <View class="flex-row items-center justify-between gap-2">
          <View class="flex-row items-center gap-2">
            <Icon name="info-circle" size={16} tintColor={token("icon-active")} />
            <Text class="text-[14px] font-semibold text-foreground">Pure TSX (Zero Rust)</Text>
          </View>
          <Badge tone="done" label="Tier 1" />
        </View>

        <View class="flex-row items-center justify-between gap-2 py-1 border-t border-border/40">
          <Text class="text-[12px] text-muted-foreground">Active Workspace</Text>
          <Text class="text-[12px] font-medium text-foreground">
            {ws() ? ws()!.title : "None selected"}
          </Text>
        </View>

        <View class="flex-row items-center justify-between gap-2 py-1 border-t border-border/40">
          <Text class="text-[12px] text-muted-foreground">Host Locale</Text>
          <Text class="text-[12px] font-medium text-foreground">
            {props.ctx.host.i18n.locale()}
          </Text>
        </View>
      </Card>

      <Card surface="inset" class="p-4 gap-3 border-border/50">
        <Field
          testID="pure-tsx-note-input"
          label="Scratchpad Note (HostContext.storage)"
          value={note()}
          placeholder="Write a note with zero Rust code..."
          onChange={(e) => note.set(e.value)}
          onSubmit={saveNote}
        />
        <View class="flex-row items-center justify-between">
          <Text class="text-[11px] text-muted-foreground">
            {savedCount() > 0 ? `Saved ${savedCount()} time(s)` : "Stored via HostContext"}
          </Text>
          <Button
            testID="pure-tsx-save-note"
            variant="primary"
            size="sm"
            label="Save Note"
            onPress={saveNote}
          />
        </View>
      </Card>
    </View>
  );
}

/** Minimal Tier 1 pure TS/TSX verification plugin with zero Rust backend. */
export const samplePureTsxPlugin = definePlugin({
  id: "sample-pure-tsx",
  name: "Pure TSX Notes",
  panels: [
    {
      kind: "sample-notes",
      slot: "tiling",
      mountMode: "inline",
      title: "Pure TSX Notes",
      icon: "info-circle",
      headerDivider: "hairline",
      render(ctx) {
        return <SampleNotesPanel ctx={ctx} />;
      },
    },
  ],
  addMenu: [
    {
      id: "sample-pure-tsx.notes",
      panelKind: "sample-notes",
      section: "primary",
      order: 90,
      icon: "info-circle",
      label: "Pure TSX Notes",
    },
  ],
});

export default samplePureTsxPlugin;
