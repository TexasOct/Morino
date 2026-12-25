import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Dialog, registerModalOcclusionHandler } from "@morino/kit";
import { ShellModals } from "@/shell/ShellModals";
import {
  resetOcclusionStateForTest,
  RetainedLayer,
  setOcclusionObserver,
} from "@/surface/views/RetainedLayer";
import { setDialogModalOpen } from "@/surface/guards/occlusion";
import { openAddProjectDialog, openArchivesDialog } from "@/shell/dialogs";
import { installBuiltinPlugins } from "@/plugins/catalog";
import { resetFrameForTest } from "@/surface/store";

registerModalOcclusionHandler(setDialogModalOpen);
installBuiltinPlugins();
resetFrameForTest();
resetOcclusionStateForTest();

function ModalOcclusionHarness() {
  const occluded = signal(false);
  const firstOpen = signal(false);
  const secondOpen = signal(false);
  setOcclusionObserver((next) => { queueMicrotask(() => occluded.set(next)); });
  return (
    <View class="relative flex-1">
      <Text>{occluded() ? "occluded" : "clear"}</Text>
      <View class="flex-col" style={{ zIndex: 20 }}>
        <View testID="modal-open-first" onPress={() => firstOpen.set(true)}><Text>open first</Text></View>
        <View testID="modal-close-first" onPress={() => firstOpen.set(false)}><Text>close first</Text></View>
        <View testID="modal-open-second" onPress={() => secondOpen.set(true)}><Text>open second</Text></View>
        <View testID="modal-close-second" onPress={() => secondOpen.set(false)}><Text>close second</Text></View>
      </View>
      <Dialog
        open={firstOpen()}
        onOpenChange={(next) => firstOpen.set(next)}
        title="First"
        occlusionReason="first"
      >
        <Text>first body</Text>
      </Dialog>
      <Dialog
        open={secondOpen()}
        onOpenChange={(next) => secondOpen.set(next)}
        title="Second"
        occlusionReason="second"
      >
        <Text>second body</Text>
      </Dialog>
      <View class="flex-col" style={{ zIndex: 20 }}>
        <View testID="modal-open-add" onPress={() => openAddProjectDialog()}><Text>open add</Text></View>
        <View testID="modal-open-archives" onPress={openArchivesDialog}><Text>open archives</Text></View>
      </View>
      <ShellModals />
      <RetainedLayer />
    </View>
  );
}

mount(() => (
  <Window id="modal-occlusion-harness" title="Modal Harness">
    <ModalOcclusionHarness />
  </Window>
));
