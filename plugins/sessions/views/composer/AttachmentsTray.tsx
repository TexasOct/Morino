import { Button, Dialog, glassShadow, Icon, isTouchCompact, MOTION_CLASS, scaleUiFont, scaleUiRole, Spinner, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Image, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { trCommon } from "../state/i18n";
import {
  dispatchSessionCommand,
  getCachedAttachmentDataUri,
  openImageLightbox,
} from "../state/store";
import type { AttachmentDto } from "../state/types";

/** Pending composer attachments strip matching the compact 52×52 square tile design. */
export function AttachmentsTray(props: {
  sessionKeyJson: () => string;
  attachments: () => AttachmentDto[];
  host?: HostContext;
}) {
  const previewItem = signal<AttachmentDto | null>(null);

  return (
    <If when={props.attachments().length > 0}>
      <View class="w-full pt-[12px]">
        <Scroll
          testID="session-composer-attachments"
          horizontal
          scrollbar={false}
          contentClass="flex-row items-center gap-2 pb-0"
        >
          <Each of={props.attachments()} key={(att) => att.id}>
            {(att) => {
              const thumb = () =>
                att().isImage
                  ? getCachedAttachmentDataUri(props.sessionKeyJson(), att().id)
                  : null;
              const isFailed = () => Boolean(att().failedMessage);
              const tileRadius = () =>
                isTouchCompact() ? "rounded-[12px]" : "rounded-[10px]";

              return (
                <View
                  testID={`session-composer-attachment-${att().id}`}
                  class="group/att relative flex-none w-[52px] h-[52px]"
                >
                  <BaseButton
                    accessibilityLabel={`${att().label} (${att().sizeText})`}
                    onPress={() => {
                      const current = att();
                      if (current.loading) return;
                      const src = thumb();
                      if (current.isImage && src) {
                        openImageLightbox({
                          sessionKeyJson: props.sessionKeyJson(),
                          sectionKey: current.id,
                          label: current.label,
                          src,
                        });
                        return;
                      }
                      previewItem.set(current);
                    }}
                    class={`w-full h-full overflow-hidden items-center justify-center border-[0.5px] transition-colors duration-[130ms] ease-out motion-reduce:transition-none ${tileRadius()} ${
                      isFailed()
                        ? "bg-destructive/12 border-destructive/50"
                        : "bg-glass-fill hover:bg-glass-fill-hover border-glass-edge"
                    } ${MOTION_CLASS.button}`}
                    style={{ boxShadow: glassShadow() }}
                  >
                    <If when={att().loading}>
                      <Spinner size={16} />
                    </If>
                    <If when={!att().loading && att().isImage && Boolean(thumb())}>
                      <Image
                        src={thumb() ?? ""}
                        style={{ objectFit: "cover" }}
                        class="w-full h-full"
                      />
                    </If>
                    <If when={!att().loading && att().isImage && !thumb() && !isFailed()}>
                      <Icon name="file" size={18} tintColor={token("icon")} />
                    </If>
                    <If when={!att().loading && isFailed()}>
                      <Icon name="alert-circle" size={18} tintColor={token("destructive")} />
                    </If>
                    <If when={!att().loading && !att().isImage && !isFailed()}>
                      <View class="w-full flex-col items-center justify-center gap-0.5 px-1">
                        <Icon name="file-text" size={18} tintColor={token("icon")} />
                        <Text
                          class="max-w-full text-[9.5px] leading-[12px] text-muted-foreground text-center truncate"
                          style={scaleUiFont(9.5, 12, { numberOfLines: 1 })}
                        >
                          {att().label}
                        </Text>
                      </View>
                    </If>
                  </BaseButton>

                  <If when={att().removable}>
                    <View class="absolute top-0 right-0" style={{ zIndex: 1 }}>
                      <BaseButton
                        testID={`session-composer-remove-attachment-${att().id}`}
                        accessibilityLabel={trCommon(props.host, "common-close", "Remove")}
                        onPress={() => {
                          dispatchSessionCommand(
                            {
                              type: "composerRemoveAttachment",
                              sessionKeyJson: props.sessionKeyJson(),
                              id: att().id,
                            },
                            props.host,
                          );
                        }}
                        class={`items-center justify-center rounded-full bg-foreground/80 hover:bg-foreground ${
                          isTouchCompact()
                            ? "w-[22px] h-[22px] opacity-100"
                            : "w-[18px] h-[18px] opacity-0 group-hover/att:opacity-100 group-focus-within/att:opacity-100 transition-opacity duration-[130ms] ease-out motion-reduce:transition-none"
                        }`}
                      >
                        <Icon
                          name="close"
                          size={isTouchCompact() ? 12 : 10}
                          tintColor={token("background")}
                        />
                      </BaseButton>
                    </View>
                  </If>
                </View>
              );
            }}
          </Each>
        </Scroll>

        <Dialog
          testID="session-composer-attachment-dialog"
          open={Boolean(previewItem())}
          onOpenChange={(open) => {
            if (!open) previewItem.set(null);
          }}
          title={previewItem()?.label ?? ""}
          description={
            previewItem()?.failedMessage
              ? undefined
              : previewItem()
                ? `${previewItem()!.mime} · ${previewItem()!.sizeText}`
                : undefined
          }
          footer={
            <Button
              size="sm"
              variant="secondary"
              label={trCommon(props.host, "common-close", "Close")}
              onPress={() => previewItem.set(null)}
            />
          }
        >
          <View class="w-full">
            <If when={Boolean(previewItem()?.failedMessage)}>
              <Text class={`${TYPE.bodySmall} text-destructive`} style={scaleUiRole("bodySmall")}>
                {previewItem()?.failedMessage ?? ""}
              </Text>
            </If>
            <If when={!previewItem()?.failedMessage && Boolean(previewItem())}>
              <Text class={`${TYPE.bodySmall} text-muted-foreground`} style={scaleUiRole("bodySmall")}>
                {`${previewItem()!.mime} · ${previewItem()!.sizeText}`}
              </Text>
            </If>
          </View>
        </Dialog>
      </View>
    </If>
  );
}
