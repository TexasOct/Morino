import { Button, Dialog, Field } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { View } from "nsh";
import { trCommon, trSession } from "../state/i18n";
import {
  cancelSessionRename,
  commitSessionRename,
  updateSessionRenameValue,
  useSessionRename,
} from "../state/store";

/** Modal rename dialog owned in TSX and backed by Rust rename API tickets. */
export function SessionRenameOverlay(props: { host: HostContext }) {
  const rename = useSessionRename(props.host);

  return (
    <Dialog
      testID="session-rename-dialog"
      open={Boolean(rename())}
      onOpenChange={(open) => {
        if (!open) cancelSessionRename(props.host);
      }}
      title={trCommon(props.host, "navigator-rename-open", "Rename session")}
      footer={
        <View class="flex-row items-center gap-2">
          <Button
            testID="session-rename-cancel"
            variant="secondary"
            label={trCommon(props.host, "common-cancel", "Cancel")}
            disabled={Boolean(rename()?.pending)}
            onPress={() => cancelSessionRename(props.host)}
          />
          <Button
            testID="session-rename-save"
            variant="primary"
            label={trCommon(props.host, "common-save", "Save")}
            loading={Boolean(rename()?.pending)}
            disabled={Boolean(rename()?.pending) || !(rename()?.value ?? "").trim()}
            onPress={() => commitSessionRename(props.host)}
          />
        </View>
      }
    >
      <Field
        testID="session-rename-field"
        value={rename()?.value ?? ""}
        placeholder={trSession("sessions-untitled", undefined, props.host)}
        error={rename()?.error ?? undefined}
        accessibilityLabel={trCommon(props.host, "navigator-rename-open", "Rename session")}
        onChange={(e) => updateSessionRenameValue(e.value)}
        onSubmit={() => {
          if ((rename()?.value ?? "").trim()) {
            commitSessionRename(props.host);
          }
        }}
      />
    </Dialog>
  );
}
