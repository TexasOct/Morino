import { TYPE } from "@morino/kit";
import { Button, Dialog } from "@morino/kit";
import { Text, View } from "nsh";
import { dispatch } from "@/host/actions";
import {
  clearQuitFailure,
  forceQuitFailure,
  getQuitFailure,
  retryQuitFailure,
} from "@/surface/close/custody";
import { closeCloseChoice, hideWindow, isCloseChoiceOpen } from "@/host/window";
import { t } from "@/state";

/** Rust `shell/desktop.rs::ask_close`: Hide to Menu Bar / Close Window / Cancel. */
export function CloseChoiceDialog() {
  return (
    <Dialog
      testID="close-choice-dialog"
      occlusionReason="close-choice"
      open={isCloseChoiceOpen()}
      onOpenChange={(next) => { if (!next) closeCloseChoice(); }}
      title={t("window-close-choice-title")}
      description={t("window-close-choice-detail")}
      footer={
        <View class="flex-row gap-2">
          <Button
            testID="close-choice-cancel"
            variant="secondary"
            size="sm"
            label={t("window-close-cancel")}
            onPress={closeCloseChoice}
          />
          <Button
            testID="close-choice-hide"
            variant="secondary"
            size="sm"
            label={t("window-close-hide")}
            onPress={hideWindow}
          />
          <Button
            testID="close-choice-close"
            variant="primary"
            size="sm"
            label={t("window-quit-client")}
            onPress={() => {
              closeCloseChoice();
              void dispatch({ type: "RequestWindowClose", kind: "closeWindow" });
            }}
          />
        </View>
      }
    >
      <Text class={`${TYPE.small} text-muted-foreground`}>{t("window-close-choice-detail")}</Text>
    </Dialog>
  );
}

/** Service-stop failure choices matching Rust `Desktop::stop_service_and_quit`. */
export function QuitFailureDialog() {
  return (
    <Dialog
      testID="quit-failure-dialog"
      occlusionReason="quit-failure"
      open={getQuitFailure() !== null}
      onOpenChange={(next) => { if (!next) clearQuitFailure(); }}
      title={t("window-tray-stop-failed")}
      description={t("window-tray-confirm-quit")}
      footer={
        <View class="flex-row gap-2">
          <Button
            testID="quit-failure-keep"
            variant="secondary"
            size="sm"
            label={t("window-tray-keep-running")}
            onPress={clearQuitFailure}
          />
          <Button
            testID="quit-failure-force"
            variant="destructive"
            size="sm"
            label={t("window-tray-quit-without-stopping")}
            onPress={() => { void forceQuitFailure(); }}
          />
          <Button
            testID="quit-failure-retry"
            variant="primary"
            size="sm"
            label={t("window-tray-retry-stop")}
            onPress={() => { void retryQuitFailure(); }}
          />
        </View>
      }
    >
      <View />
    </Dialog>
  );
}
