import type { PanelInstance } from "@morino/sdk";
import { asIconName, Icon, LAYOUT, MOTION, StatusDot, TYPE, type StatusTone } from "@morino/kit";
import type { Accessor } from "nsh";
import { computed, createAnimatedValue, effect, reduceMotion, Text, token, View } from "nsh";
import { getPanelContribution, getPanelSpec } from "@/plugins/registry";
import { isSinglePaneLayout } from "@/state";
import { getMainPageId, getPanelById, retainedPanels } from "@/surface/store";
import {
  type TabDragSettleState,
  type TabDragState,
  finishTabDragSettle,
  getTabDragSettleState,
  getTabDragState,
} from "@/surface/drag/coordinator";

function panelStatusTone(status: PanelInstance["status"]): StatusTone {
  switch (status) {
    case "running": return "running";
    case "done": return "done";
    case "error": return "error";
    default: return "idle";
  }
}

export function isPanelLiftedInRetainedLayer(panelId: string): boolean {
  return (
    !isSinglePaneLayout() &&
    getMainPageId() === null &&
    retainedPanels().some((panel) => panel.id === panelId)
  );
}

/** Visual twin of `PaneHeader` rendered on lifted drag cards. */
export function LiftedCardHeader(props: { panel: PanelInstance }) {
  const spec = () => getPanelSpec(props.panel.kind);
  const icon = () => asIconName(props.panel.icon || spec()?.icon || "stack");
  const isQuiet = () => spec()?.headerDivider === "none";
  const identityHidden = () =>
    getPanelContribution(props.panel.kind)?.hideHeaderIdentity === true;

  return (
    <View
      class="relative flex-none flex-row items-center justify-between gap-1 pl-2.5 pr-2 bg-pane"
      style={{ height: LAYOUT.paneHeaderHeight }}
    >
      <If when={!isQuiet()}>
        <View class="absolute left-0 right-0 bottom-0 h-px bg-border/50" />
      </If>
      <View class="flex-row items-center gap-1 min-w-0 flex-1 h-full">
        <View class="flex-none" style={{ opacity: 0.45 }}>
          <Icon name={asIconName("grip-vertical")} size={12} tintColor={token("icon")} />
        </View>
        <If when={!identityHidden()}>
          <Icon name={icon()} size={14} tintColor={token("icon-active")} />
          <If when={props.panel.status !== "idle"}>
            <StatusDot tone={panelStatusTone(props.panel.status)} size={6} />
          </If>
          <Text
            class={`${TYPE.secondary} min-w-0 flex-1 truncate font-medium text-foreground`}
            style={{ numberOfLines: 1, lineHeight: 16 }}
          >
            {props.panel.title}
          </Text>
        </If>
      </View>
      <View class="flex-row items-center gap-1 flex-none" style={{ opacity: 0.5 }}>
        <View class="h-[28px] w-[28px] items-center justify-center">
          <Icon name="columns-2" size={14} tintColor={token("icon")} />
        </View>
        <View class="h-[28px] w-[28px] items-center justify-center">
          <Icon name="close" size={14} tintColor={token("icon")} />
        </View>
      </View>
    </View>
  );
}

function DragGhost(props: { state: Accessor<TabDragState> }) {
  const initial = props.state();
  const geometry = initial.geometry!;
  const anchor = geometry.anchor;
  const reduce = reduceMotion();
  const targetPoint = (state: TabDragState) => {
    const point = state.pointer ?? { x: geometry.laneOrigin.x, y: geometry.laneOrigin.y };
    return {
      x: point.x - geometry.laneOrigin.x - anchor.anchorX,
      y: point.y - geometry.laneOrigin.y - anchor.anchorY,
    };
  };
  const initialPoint = targetPoint(initial);
  const startX = anchor.fromCard ? anchor.cardRect.x : initialPoint.x;
  const startY = anchor.fromCard ? anchor.cardRect.y : initialPoint.y;
  const x = createAnimatedValue(reduce ? initialPoint.x : startX);
  const y = createAnimatedValue(reduce ? initialPoint.y : startY);
  const scaleX = createAnimatedValue(reduce ? anchor.liftScale : 1);
  const scaleY = createAnimatedValue(reduce ? anchor.liftScale : 1);
  const rotateZ = createAnimatedValue(0);

  effect(() => {
    const next = props.state();
    if (!next.geometry || !next.pointer) return;
    const point = targetPoint(next);
    const tilt = next.tilt;
    queueMicrotask(() => {
      if (reduceMotion()) {
        x.set(point.x);
        y.set(point.y);
        scaleX.set(anchor.liftScale);
        scaleY.set(anchor.liftScale);
        rotateZ.set(0);
        return;
      }
      void x.spring(point.x, { stiffness: MOTION.dragFollowStiffness, damping: MOTION.dragFollowDamping });
      void y.spring(point.y, { stiffness: MOTION.dragFollowStiffness, damping: MOTION.dragFollowDamping });
      void scaleX.spring(anchor.liftScale, { stiffness: MOTION.dragScaleStiffness, damping: MOTION.dragScaleDamping });
      void scaleY.spring(anchor.liftScale, { stiffness: MOTION.dragScaleStiffness, damping: MOTION.dragScaleDamping });
      void rotateZ.spring(tilt.rotateZ, { stiffness: MOTION.dragTiltStiffness, damping: MOTION.dragTiltDamping });
    });
  });

  const panel = () => getPanelById(props.state().panelId);

  return (
    <View
      testID="dock-drag-ghost"
      class="absolute left-0 top-0 flex-col overflow-hidden bg-pane border border-foreground/14 shadow-2xl"
      style={{
        width: anchor.width,
        height: anchor.height,
        backgroundColor: token("pane"),
        borderRadius: 14,
        borderCurve: "continuous",
        opacity: 1,
        transformOrigin: [anchor.anchorX, anchor.anchorY],
        transform: [
          { translateX: x },
          { translateY: y },
          { scaleX },
          { scaleY },
          { rotate: rotateZ },
        ],
      }}
    >
      <If when={panel() !== null}>
        <LiftedCardHeader panel={panel()!} />
      </If>
      <View class="flex-1 bg-pane" />
    </View>
  );
}

function SettleGhost(props: { state: Accessor<TabDragSettleState> }) {
  const initial = props.state();
  const dx = initial.fromRect.x - initial.toRect.x;
  const dy = initial.fromRect.y - initial.toRect.y;
  const sx = initial.fromRect.width / Math.max(1, initial.toRect.width);
  const sy = initial.fromRect.height / Math.max(1, initial.toRect.height);
  const x = createAnimatedValue(reduceMotion() ? 0 : dx);
  const y = createAnimatedValue(reduceMotion() ? 0 : dy);
  const scaleX = createAnimatedValue(reduceMotion() ? 1 : sx);
  const scaleY = createAnimatedValue(reduceMotion() ? 1 : sy);
  const rotateZ = createAnimatedValue(reduceMotion() ? 0 : initial.fromRotateZ);

  effect(() => {
    const settleId = props.state().id;
    queueMicrotask(() => {
      if (reduceMotion()) {
        finishTabDragSettle(settleId);
        return;
      }
      const springOpts = { stiffness: 440, damping: 38 };
      void Promise.all([
        x.spring(0, springOpts),
        y.spring(0, springOpts),
        scaleX.spring(1, springOpts),
        scaleY.spring(1, springOpts),
        rotateZ.spring(0, springOpts),
      ]).then(() => {
        finishTabDragSettle(settleId);
      });
    });
  });

  const panel = () => getPanelById(props.state().panelId);

  return (
    <View
      testID="dock-drag-settle"
      class="absolute flex-col overflow-hidden bg-pane border border-border/45 shadow-lg"
      style={{
        left: props.state().toRect.x,
        top: props.state().toRect.y,
        width: props.state().toRect.width,
        height: props.state().toRect.height,
        backgroundColor: token("pane"),
        borderRadius: LAYOUT.paneRadius,
        borderCurve: "continuous",
        opacity: 1,
        transformOrigin: [0, 0],
        transform: [
          { translateX: x },
          { translateY: y },
          { scaleX },
          { scaleY },
          { rotate: rotateZ },
        ],
      }}
    >
      <If when={panel() !== null}>
        <LiftedCardHeader panel={panel()!} />
      </If>
      <View class="flex-1 bg-pane" />
    </View>
  );
}

/** Recessed source cavity and landing drop well rendered beneath lifted cards. */
export function DropPreviewLayer() {
  const drag = computed(() => getTabDragState());
  const preview = computed(() => drag()?.preview ?? null);
  const sourceCavity = computed(() => {
    const state = drag();
    if (!state?.geometry || !state.pointer) return null;
    if (preview()?.dropWell) return null;
    if (!state.geometry.anchor.fromCard) return null;
    return state.geometry.anchor.cardRect;
  });

  return (
    <View
      class="absolute inset-0"
      style={{ pointerEvents: "none", zIndex: 3 }}
    >
      <If when={sourceCavity() !== null}>
        <View
          testID="dock-source-cavity"
          class="absolute rounded-[12px] bg-foreground/4 border border-border/50"
          style={{
            left: sourceCavity()!.x,
            top: sourceCavity()!.y,
            width: sourceCavity()!.width,
            height: sourceCavity()!.height,
            borderCurve: "continuous",
          }}
        />
      </If>
      <If when={preview()?.dropWell !== null && preview()?.dropWell !== undefined}>
        <View testID="dock-drop-preview-layer" class="absolute inset-0">
          <View
            testID="dock-drop-well"
            class="absolute rounded-[12px] bg-foreground/6 border border-foreground/18"
            style={{
              left: preview()!.dropWell!.x,
              top: preview()!.dropWell!.y,
              width: preview()!.dropWell!.width,
              height: preview()!.dropWell!.height,
              borderCurve: "continuous",
            }}
          />
        </View>
      </If>
    </View>
  );
}

/** Spring-following drag ghost and expand-to-target settle layer for non-retained (inline) panels. */
export function DragGhostLayer() {
  const ghosts = computed(() => {
    const state = getTabDragState();
    if (!state?.geometry || !state.pointer) return [];
    if (isPanelLiftedInRetainedLayer(state.panelId)) return [];
    return [state];
  });
  const settles = computed(() => {
    const state = getTabDragSettleState();
    if (!state) return [];
    if (isPanelLiftedInRetainedLayer(state.panelId)) return [];
    return [state];
  });

  return (
    <View
      class="absolute inset-0"
      style={{ pointerEvents: "none", zIndex: 6 }}
    >
      <If when={ghosts().length > 0}>
        <Each of={ghosts()} key={(state) => String(state.id)}>
          {(state) => <DragGhost state={state} />}
        </Each>
      </If>
      <If when={settles().length > 0}>
        <Each of={settles()} key={(state) => `settle:${state.id}`}>
          {(state) => <SettleGhost state={state} />}
        </Each>
      </If>
    </View>
  );
}

/** Combined drop preview and inline ghost layer. */
export function DragLayer() {
  return (
    <>
      <DropPreviewLayer />
      <DragGhostLayer />
    </>
  );
}
