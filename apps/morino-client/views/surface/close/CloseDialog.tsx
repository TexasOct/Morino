import { TYPE } from "@morino/kit";
import { Button, Dialog } from "@morino/kit";
import { Text, View } from "nsh";
import { cancelClosePanel, confirmClosePanel, getPendingClose } from "@/surface/close/custody";
import { t } from "@/state";

/** Aggregate close confirmation dialog for every panel awaiting an answer. */
export function CloseDialog() {
  const pending = () => getPendingClose();
  const items = () => pending()?.items ?? [];
  const description = () => pending()?.detail ?? pending()?.prompt ?? t("workspace-close-explanation");
  const singleItemPrompt = () => {
    const prompt = items()[0]?.prompt || pending()?.prompt;
    return prompt && prompt !== description() ? prompt : null;
  };

  return (
    <Dialog
      open={pending() !== null}
      onOpenChange={(open) => {
        if (!open) cancelClosePanel();
      }}
      title={pending()?.title ?? t("workspace-close-pane-confirm")}
      description={description()}
      footer={
        <View class="flex-row gap-2">
          <Button testID="cancel-close-panel" variant="secondary" size="sm" label={pending()?.cancelLabel ?? (pending()?.needsDecision ? t("workspace-close-keep-open") : t("common-cancel"))} onPress={cancelClosePanel} />
          <If when={pending()?.needsDecision}>
            <Button testID="discard-close-panel" variant="destructive" size="sm" label={t("workspace-close-discard")} onPress={() => confirmClosePanel("discard")} />
          </If>
          <Button
            testID="confirm-close-panel"
            variant={pending()?.needsDecision ? "primary" : "destructive"}
            size="sm"
            label={pending()?.confirmLabel ?? (pending()?.needsDecision ? t("workspace-close-save-and-close") : t("workspace-close-pane-confirm"))}
            onPress={() => confirmClosePanel()}
          />
        </View>
      }
    >
      <If
        when={items().length > 1}
        else={
          <If when={singleItemPrompt() !== null}>
            <Text class={`${TYPE.small} text-muted-foreground`}>{singleItemPrompt()}</Text>
          </If>
        }
      >
        <View class="flex-col gap-1.5">
          <Each of={items()} key={(item) => item.panelId}>
            {(item) => (
              <View class="flex-col gap-0.5 rounded-[8px] border border-border/50 bg-inset/40 px-2.5 py-1.5">
                <Text
                  class={`${TYPE.mobileMeta} font-medium text-popover-foreground`}
                  style={{ numberOfLines: 1 }}
                >
                  {item().title}
                </Text>
                <Text class={`${TYPE.small} text-muted-foreground`}>{item().prompt}</Text>
              </View>
            )}
          </Each>
        </View>
      </If>
    </Dialog>
  );
}
