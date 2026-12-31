import {
  GLASS_CLASS,
  glassShadow,
  Icon,
  isTouchCompact,
  MOTION_CLASS,
  scaleUiRole,
  TYPE,
  type IconName,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { effect, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Tooltip } from "nsh/base";
import { trSession } from "../state/i18n";
import { dispatchSessionCommand } from "../state/store";
import type { QueueCardDto, QueueSnapshotDto } from "../state/types";

function QueueIconButton(props: {
  testID?: string;
  icon: IconName;
  tone?: "muted" | "danger";
  label: string;
  disabled: boolean;
  onPress: () => void;
}) {
  return (
    <BaseButton
      testID={props.testID}
      accessibilityLabel={props.label}
      disabled={props.disabled}
      hitSlop={isTouchCompact() ? 6 : undefined}
      onPress={props.onPress}
      class={`flex-none items-center justify-center rounded-full hover:bg-foreground/7 active:bg-foreground/11 ${MOTION_CLASS.iconButton} ${
        isTouchCompact() ? "w-[32px] h-[32px]" : "w-[26px] h-[26px]"
      }`}
    >
      <Icon
        name={props.icon}
        size={isTouchCompact() ? 15 : 13}
        tintColor={token(props.tone === "danger" ? "destructive" : "icon")}
      />
    </BaseButton>
  );
}

interface CachedCardActions {
  mutable: boolean;
  sendNow: boolean;
  canMoveUp: boolean;
  canMoveDown: boolean;
}

interface CachedBannerActions {
  resumable: boolean;
  clearable: boolean;
}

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
 * and supports expand, steer-now, edit (restoring the item back into the
 * composer by removing the queued item via `QueueItemAction::Edit`), reorder,
 * and delete per card.
 * Action buttons stay mounted (disabled) during in-flight queue mutations so
 * pressing "Send now" never collapses row height or shifts text horizontally.
 */
export function QueueCard(props: {
  sessionKeyJson: () => string;
  queue: () => QueueSnapshotDto;
  onEdit?: () => void;
  host?: HostContext;
}) {
  const expandedIds = signal<string[]>([]);
  const lastCardActions = new Map<string, CachedCardActions>();
  let lastBannerActions: CachedBannerActions = { resumable: false, clearable: false };

  effect(() => {
    const q = props.queue();
    const present = new Set<string>();
    for (const card of q.cards) {
      present.add(card.id);
      if (!q.busy) {
        lastCardActions.set(card.id, {
          mutable: card.mutable,
          sendNow: card.sendNow,
          canMoveUp: card.canMoveUp,
          canMoveDown: card.canMoveDown,
        });
      }
    }
    for (const id of Array.from(lastCardActions.keys())) {
      if (!present.has(id)) lastCardActions.delete(id);
    }
    if (!q.busy) {
      lastBannerActions = {
        resumable: q.resumable,
        clearable: q.clearable,
      };
    }
  });

  const bannerVisible = () => {
    const q = props.queue();
    return {
      resumable: q.busy ? q.resumable || lastBannerActions.resumable : q.resumable,
      clearable: q.busy ? q.clearable || lastBannerActions.clearable : q.clearable,
    };
  };

  const cardActionsVisible = (card: QueueCardDto): CachedCardActions => {
    const q = props.queue();
    if (!q.busy) {
      return {
        mutable: card.mutable,
        sendNow: card.sendNow,
        canMoveUp: card.canMoveUp,
        canMoveDown: card.canMoveDown,
      };
    }
    const cached = lastCardActions.get(card.id);
    return {
      mutable: card.mutable || Boolean(cached?.mutable),
      sendNow: card.sendNow || Boolean(cached?.sendNow),
      canMoveUp: card.canMoveUp || Boolean(cached?.canMoveUp),
      canMoveDown: card.canMoveDown || Boolean(cached?.canMoveDown),
    };
  };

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
    <If when={props.queue().cards.length > 0}>
      <View testID="session-queue-stack" class="w-full flex-col gap-1.5">
        <If when={props.queue().paused}>
          <View
            testID="session-queue-paused-banner"
            class={`flex-row flex-wrap items-center justify-between gap-2 border-[0.5px] border-glass-edge bg-card/90 px-3 py-2 ${
              isTouchCompact() ? "rounded-[16px]" : "rounded-[12px]"
            }`}
            style={{ boxShadow: glassShadow() }}
          >
            <View class="flex-row items-center gap-2 flex-1 min-w-0">
              <View class="w-[22px] h-[22px] flex-none items-center justify-center rounded-full bg-status-warning/14">
                <Icon name="alert-circle" size={13} tintColor={token("status-warning")} />
              </View>
              <Text class={`${TYPE.secondary} text-foreground flex-1 min-w-0`} style={scaleUiRole("secondary")}>
                {trSession(pauseReasonKey(props.queue().pauseReason), undefined, props.host)}
              </Text>
            </View>
            <View class="flex-row items-center gap-1.5 flex-none">
              <If when={bannerVisible().resumable && props.queue().cards.length > 0}>
                <BaseButton
                  testID="session-queue-resume"
                  accessibilityLabel={trSession("session-queue-resume", undefined, props.host)}
                  disabled={!props.queue().resumable || props.queue().busy}
                  onPress={() => {
                    const head = props.queue().cards[0];
                    if (head) act(head, "resume");
                  }}
                  class={`flex-none flex-row items-center justify-center rounded-full bg-primary px-3 ${MOTION_CLASS.button} ${
                    isTouchCompact() ? "h-[32px]" : "h-[26px]"
                  }`}
                >
                  <Text class={`${TYPE.secondary} font-medium text-primary-foreground`} style={scaleUiRole("secondary")}>
                    {trSession("session-queue-resume", undefined, props.host)}
                  </Text>
                </BaseButton>
              </If>
              <If when={bannerVisible().clearable}>
                <BaseButton
                  testID="session-queue-clear"
                  accessibilityLabel={trSession("session-queue-clear", undefined, props.host)}
                  disabled={!props.queue().clearable || props.queue().busy}
                  onPress={() => {
                    dispatchSessionCommand(
                      { type: "composerQueueClear", sessionKeyJson: props.sessionKeyJson() },
                      props.host,
                    );
                  }}
                  class={`flex-none flex-row items-center justify-center px-2.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button} ${
                    isTouchCompact() ? "h-[32px]" : "h-[26px]"
                  }`}
                  style={{ boxShadow: glassShadow() }}
                >
                  <Text class={`${TYPE.secondary} text-muted-foreground`} style={scaleUiRole("secondary")}>
                    {trSession("session-queue-clear", undefined, props.host)}
                  </Text>
                </BaseButton>
              </If>
            </View>
          </View>
        </If>

        <Scroll
          class="max-h-[168px]"
          contentClass="gap-1.5"
          fadingEdgeLength={{ start: 8, end: 8 }}
        >
          <Each of={props.queue().cards} key={(card) => card.id}>
            {(card) => {
              const visible = () => cardActionsVisible(card());
              const controlsDisabled = () =>
                !card().mutable || card().mutating || props.queue().busy;
              return (
                <View
                  testID={`session-queue-card-${card().id}`}
                  class={`group/queue-card w-full flex-col gap-1.5 border-[0.5px] border-glass-edge bg-card/85 hover:bg-card hover:border-foreground/20 transition-[background-color,border-color,opacity] duration-[130ms] ease-out motion-reduce:transition-none px-3 py-2 ${
                    isTouchCompact() ? "rounded-[14px]" : "rounded-[12px]"
                  } ${card().mutating ? "opacity-70" : "opacity-100"}`}
                  style={{ boxShadow: glassShadow() }}
                >
                  <View
                    class={`flex-row items-center gap-2 ${
                      isTouchCompact() ? "min-h-[34px]" : "min-h-[28px]"
                    }`}
                  >
                    <BaseButton
                      onPress={() => toggleExpand(card().id)}
                      class="flex-1 min-w-0 flex-row items-center gap-1.5 rounded-[7px] px-1 -mx-1 py-0.5 hover:bg-foreground/4 transition-colors duration-[130ms] ease-out motion-reduce:transition-none"
                    >
                      <If when={card().imageCount > 0}>
                        <View
                          testID={`session-queue-media-${card().id}`}
                          class="flex-none flex-row items-center gap-1 rounded-full border-[0.5px] border-glass-edge bg-glass-fill px-1.5 py-0.5"
                          style={{ boxShadow: glassShadow() }}
                        >
                          <Icon
                            name="paperclip"
                            size={11}
                            tintColor={token("muted-foreground")}
                          />
                          <Text
                            class={`${TYPE.caption} text-muted-foreground font-medium`}
                            style={scaleUiRole("caption", { fontVariant: ["tabular-nums"] })}
                          >
                            {String(card().imageCount)}
                          </Text>
                        </View>
                      </If>
                      <Text
                        class={`${TYPE.bodySmall} text-foreground flex-1 min-w-0 ${
                          isExpanded(card().id) ? "" : "truncate"
                        }`}
                        style={scaleUiRole("bodySmall", {
                          numberOfLines: isExpanded(card().id) ? undefined : 1,
                        })}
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
                      <If when={props.queue().steering && visible().sendNow && visible().mutable}>
                        <BaseButton
                          testID={`session-queue-steer-${card().id}`}
                          accessibilityLabel={trSession("session-queue-steer-now", undefined, props.host)}
                          tooltip={
                            <Tooltip
                              class="rounded-[10px] border border-border/70 bg-popover px-2 py-1 shadow-md"
                              startingClass="opacity-0 transition-none"
                              endingClass="opacity-0 duration-100 ease-in"
                            >
                              <Text class={`${TYPE.secondary} text-popover-foreground`} style={scaleUiRole("secondary")}>
                                {trSession("session-queue-steer-now", undefined, props.host)}
                              </Text>
                            </Tooltip>
                          }
                          disabled={controlsDisabled()}
                          onPress={() => act(card(), "sendNow")}
                          class={`flex-none items-center justify-center mr-0.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button} ${
                            isTouchCompact() ? "h-[28px] px-2.5" : "h-[24px] px-2"
                          }`}
                          style={{ boxShadow: glassShadow() }}
                        >
                          <Icon
                            name="corner-down-left"
                            size={isTouchCompact() ? 14 : 12}
                            tintColor={token("foreground")}
                          />
                        </BaseButton>
                      </If>
                      <If when={visible().mutable}>
                        <QueueIconButton
                          testID={`session-queue-edit-${card().id}`}
                          icon="pencil"
                          tone="muted"
                          label={trSession("session-queue-edit", undefined, props.host)}
                          disabled={controlsDisabled()}
                          onPress={() => {
                            act(card(), "edit");
                            props.onEdit?.();
                          }}
                        />
                      </If>
                      <If when={visible().canMoveUp && visible().mutable}>
                        <QueueIconButton
                          icon="arrow-up"
                          tone="muted"
                          label={trSession("session-queue-move-up", undefined, props.host)}
                          disabled={controlsDisabled()}
                          onPress={() => act(card(), "moveUp")}
                        />
                      </If>
                      <If when={visible().canMoveDown && visible().mutable}>
                        <QueueIconButton
                          icon="arrow-down"
                          tone="muted"
                          label={trSession("session-queue-move-down", undefined, props.host)}
                          disabled={controlsDisabled()}
                          onPress={() => act(card(), "moveDown")}
                        />
                      </If>
                      <If when={visible().mutable}>
                        <QueueIconButton
                          icon="trash"
                          tone="danger"
                          label={trSession("session-queue-delete", undefined, props.host)}
                          disabled={controlsDisabled()}
                          onPress={() => act(card(), "delete")}
                        />
                      </If>
                    </View>
                  </View>
                </View>
              );
            }}
          </Each>
        </Scroll>
      </View>
    </If>
  );
}
