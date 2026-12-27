import {
  Badge,
  Button,
  Card,
  Icon,
  IconButton,
  isTouchCompact,
  Spinner,
  TYPE,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { trSession } from "../state/i18n";
import { dispatchSessionCommand } from "../state/store";
import type { QueueCardDto, QueueSnapshotDto } from "../state/types";

function pauseReasonKey(reason: QueueSnapshotDto["pauseReason"]): string {
  switch (reason) {
    case "turnFailed":
      return "session-queue-paused-failed";
    case "settingsChanged":
      return "session-queue-paused-settings-changed";
    case "cancelled":
      return "session-queue-paused-cancelled";
    case "inputRefused":
      return "session-queue-paused-refused";
    case "stopped":
      return "session-queue-paused-stopped";
    default:
      return "session-queue-paused";
  }
}

/**
 * Authoritative daemon-owned pending queue stack.
 * Per `docs/business/sessions.md`: renders NO top summary header bar, shows an
 * inline pause banner with exact reason + Resume/Clear controls when paused,
 * and supports inline edit, expand, steer-now, reorder, and delete per card.
 */
export function QueueCard(props: {
  sessionKeyJson: () => string;
  queue: () => QueueSnapshotDto;
  host?: HostContext;
}) {
  const editingId = signal<string | null>(null);
  const editText = signal("");
  const expandedIds = signal<string[]>([]);

  const isExpanded = (id: string) => expandedIds().includes(id);
  const toggleExpand = (id: string) => {
    const prev = expandedIds();
    expandedIds.set(prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]);
  };

  const act = (
    card: QueueCardDto,
    action: "edit" | "replaceText" | "delete" | "priority" | "moveUp" | "moveDown" | "sendNow" | "resume",
    text?: string,
  ) => {
    dispatchSessionCommand(
      {
        type: "composerQueueItemAction",
        sessionKeyJson: props.sessionKeyJson(),
        itemId: card.id,
        action,
        text: text ?? null,
      },
      props.host,
    );
  };

  return (
    <If when={props.queue().paused || props.queue().cards.length > 0}>
      <View testID="session-queue-stack" class="w-full flex-col gap-1.5">
        <If when={props.queue().paused}>
          <View
            testID="session-queue-paused-banner"
            class="flex-row flex-wrap items-center justify-between gap-2 rounded-[10px] border border-border/55 bg-inset px-3 py-2"
          >
            <View class="flex-row items-center gap-2 flex-1 min-w-0">
              <Icon name="alert-circle" size={14} tintColor={token("status-warning")} />
              <Text class={`${TYPE.secondary} text-foreground flex-1`}>
                {trSession(pauseReasonKey(props.queue().pauseReason), undefined, props.host)}
              </Text>
            </View>
            <View class="flex-row items-center gap-1.5 flex-none">
              <If when={props.queue().resumable && props.queue().cards.length > 0}>
                <Button
                  testID="session-queue-resume"
                  size="sm"
                  variant="primary"
                  label={trSession("session-queue-resume", undefined, props.host)}
                  disabled={props.queue().busy}
                  onPress={() => {
                    const head = props.queue().cards[0];
                    if (head) act(head, "resume");
                  }}
                />
              </If>
              <If when={props.queue().clearable}>
                <Button
                  testID="session-queue-clear"
                  size="sm"
                  variant="ghost"
                  label={trSession("session-queue-clear", undefined, props.host)}
                  disabled={props.queue().busy}
                  onPress={() => {
                    dispatchSessionCommand(
                      { type: "composerQueueClear", sessionKeyJson: props.sessionKeyJson() },
                      props.host,
                    );
                  }}
                />
              </If>
            </View>
          </View>
        </If>

        <Scroll class="max-h-[168px]" contentClass="gap-1.5">
          <Each of={props.queue().cards} key={(card) => card.id}>
            {(card) => {
              const isEditing = () => editingId() === card().id;
              return (
                <Card
                  testID={`session-queue-card-${card().id}`}
                  surface="inset"
                  class={`group/queue-card w-full flex-col gap-1.5 border border-border/45 hover:border-foreground/20 transition-colors duration-[130ms] ease-out motion-reduce:transition-none px-2.5 py-2 ${
                    isTouchCompact() ? "rounded-[12px]" : "rounded-[10px]"
                  }`}
                >
                  <If
                    when={isEditing()}
                    else={
                      <View class="flex-row items-center gap-2">
                        <BaseButton
                          onPress={() => toggleExpand(card().id)}
                          class="flex-1 min-w-0 flex-row items-center gap-1.5 rounded-[6px] px-1 -mx-1 py-0.5 hover:bg-foreground/4 transition-colors duration-[130ms] ease-out motion-reduce:transition-none"
                        >
                          <If when={card().mutating}>
                            <Spinner size={12} />
                          </If>
                          <If when={card().imageCount > 0}>
                            <Badge tone="muted" label={`${card().imageCount} img`} />
                          </If>
                          <Text
                            class={`${TYPE.bodySmall} text-foreground flex-1 min-w-0 ${
                              isExpanded(card().id) ? "" : "truncate"
                            }`}
                            style={{ numberOfLines: isExpanded(card().id) ? undefined : 1 }}
                          >
                            {card().text}
                          </Text>
                        </BaseButton>
                        <View
                          class={`flex-row items-center gap-0.5 flex-none ${
                            isTouchCompact()
                              ? "opacity-100"
                              : "opacity-65 group-hover/queue-card:opacity-100 group-focus-within/queue-card:opacity-100 transition-opacity duration-[130ms] ease-out motion-reduce:transition-none"
                          }`}
                        >
                          <If when={props.queue().steering && card().sendNow && card().mutable}>
                            <Button
                              testID={`session-queue-steer-${card().id}`}
                              size="sm"
                              variant="ghost"
                              label={trSession("session-queue-steer-now", undefined, props.host)}
                              disabled={card().mutating}
                              onPress={() => act(card(), "sendNow")}
                            />
                          </If>
                          <If when={card().mutable}>
                            <IconButton
                              icon="pencil"
                              size="sm"
                              tone="muted"
                              label={trSession("session-queue-edit", undefined, props.host)}
                              disabled={card().mutating}
                              onPress={() => {
                                editingId.set(card().id);
                                editText.set(card().text);
                              }}
                            />
                          </If>
                          <If when={card().canMoveUp && card().mutable}>
                            <IconButton
                              icon="arrow-up"
                              size="sm"
                              tone="muted"
                              label={trSession("session-queue-move-up", undefined, props.host)}
                              disabled={card().mutating}
                              onPress={() => act(card(), "moveUp")}
                            />
                          </If>
                          <If when={card().canMoveDown && card().mutable}>
                            <IconButton
                              icon="arrow-down"
                              size="sm"
                              tone="muted"
                              label={trSession("session-queue-move-down", undefined, props.host)}
                              disabled={card().mutating}
                              onPress={() => act(card(), "moveDown")}
                            />
                          </If>
                          <If when={card().mutable}>
                            <IconButton
                              icon="trash"
                              size="sm"
                              tone="danger"
                              label={trSession("session-queue-delete", undefined, props.host)}
                              disabled={card().mutating}
                              onPress={() => act(card(), "delete")}
                            />
                          </If>
                        </View>
                      </View>
                    }
                  >
                    <View class="flex-col gap-1.5">
                      <Input
                        testID={`session-queue-edit-input-${card().id}`}
                        value={editText()}
                        placeholder={trSession("session-queue-edit-placeholder", undefined, props.host)}
                        multiline
                        onChange={(e) => editText.set(e.value)}
                        class={`w-full min-h-[48px] rounded-[8px] border border-input bg-composer px-2 py-1.5 ${TYPE.bodySmall} text-foreground`}
                      />
                      <View class="flex-row items-center justify-end gap-1.5">
                        <Button
                          size="sm"
                          variant="ghost"
                          label={trSession("session-queue-edit-cancel", undefined, props.host)}
                          onPress={() => editingId.set(null)}
                        />
                        <Button
                          size="sm"
                          variant="primary"
                          label={trSession("session-queue-edit-save", undefined, props.host)}
                          disabled={!editText().trim() && card().imageCount === 0}
                          onPress={() => {
                            act(card(), "replaceText", editText());
                            editingId.set(null);
                          }}
                        />
                      </View>
                    </View>
                  </If>
                </Card>
              );
            }}
          </Each>
        </Scroll>
      </View>
    </If>
  );
}
