import { Icon, IconButton, isTouchCompact, Spinner, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Image, Scroll, Text, token, View } from "nsh";
import { trCommon } from "../state/i18n";
import { dispatchSessionCommand, getCachedAttachmentDataUri } from "../state/store";
import type { AttachmentDto } from "../state/types";

/** Pending composer attachments strip (image thumbnails, file chips, loading/error states). */
export function AttachmentsTray(props: {
  sessionKeyJson: () => string;
  attachments: () => AttachmentDto[];
  host?: HostContext;
}) {
  return (
    <If when={props.attachments().length > 0}>
      <Scroll
        testID="session-composer-attachments"
        horizontal
        scrollbar={false}
        contentClass="flex-row items-center gap-2 px-1 pb-2"
      >
        <Each of={props.attachments()} key={(att) => att.id}>
          {(att) => {
            const thumb = () =>
              att().isImage
                ? getCachedAttachmentDataUri(props.sessionKeyJson(), att().id)
                : null;
            return (
              <View
                testID={`session-composer-attachment-${att().id}`}
                class={`relative flex-row items-center gap-1.5 border px-2 py-1.5 bg-inset ${
                  isTouchCompact() ? "rounded-[12px]" : "rounded-[10px]"
                } ${
                  att().failedMessage ? "border-destructive/60" : "border-border/45"
                }`}
              >
                <If when={att().loading}>
                  <Spinner size={14} />
                </If>
                <If when={!att().loading && att().isImage && Boolean(thumb())}>
                  <Image
                    src={thumb() ?? ""}
                    style={{ objectFit: "cover" }}
                    class={isTouchCompact() ? "w-[36px] h-[36px] rounded-[8px]" : "w-[32px] h-[32px] rounded-[6px]"}
                  />
                </If>
                <If when={!att().loading && (!att().isImage || !thumb())}>
                  <Icon
                    name={att().failedMessage ? "alert-circle" : "file-text"}
                    size={15}
                    tintColor={token(att().failedMessage ? "destructive" : "icon")}
                  />
                </If>
                <View class="flex-col max-w-[140px]">
                  <Text class={`${TYPE.secondary} font-medium text-foreground truncate`} style={{ numberOfLines: 1 }}>
                    {att().label}
                  </Text>
                  <Text
                    class={`${TYPE.caption} truncate ${
                      att().failedMessage ? "text-destructive" : "text-muted-foreground"
                    }`}
                    style={{ numberOfLines: 1 }}
                  >
                    {att().failedMessage ?? att().sizeText}
                  </Text>
                </View>
                <If when={att().removable}>
                  <IconButton
                    testID={`session-composer-remove-attachment-${att().id}`}
                    icon="close"
                    size="sm"
                    tone="muted"
                    label={trCommon(props.host, "common-close", "Remove")}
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
                  />
                </If>
              </View>
            );
          }}
        </Each>
      </Scroll>
    </If>
  );
}
