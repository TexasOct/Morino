import type { PanelInstance } from "@morino/sdk";
import { asIconName, Icon, LAYOUT, MOTION, StatusDot, TYPE, type StatusTone } from "@morino/kit";
import type { Accessor } from "nsh";
import { computed, createAnimatedValue, effect, reduceMotion, Text, token, View } from "nsh";
import { getPanelSpec } from "@/plugins/registry";
import { isSinglePaneLayout } from "@/state";
import { getMainPageId, getPanelById, retainedPanels } from "@/surface/store";
import {
  type TabDragState,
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
          <Icon name={asIconName("grip-vertical")} size={12} tintColor={token("muted-foreground")} />
        </View>
        <Icon name={icon()} size={14} tintColor={token("foreground")} />
        <If when={props.panel.status !== "idle"}>
          <StatusDot tone={panelStatusTone(props.panel.status)} size={6} />
        </If>
        <Text
          class={`${TYPE.secondary} min-w-0 flex-1 truncate font-medium text-foreground`}
          style={{ numberOfLines: 1, lineHeight: 16 }}
        >
          {props.panel.title}
        </Text>
      </View>
      <View class="flex-row items-center gap-1 flex-none" style={{ opacity: 0.5 }}>
        <View class="h-[28px] w-[28px] items-center justify-center">
          <Icon name="columns-2" size={14} tintColor={token("muted-foreground")} />
        </View>
        <View class="h-[28px] w-[28px] items-center justify-center">
          <Icon name="close" size={14} tintColor={token("muted-foreground")} />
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
  const scale = createAnimatedValue(reduce ? anchor.liftScale : 1);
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
        scale.set(anchor.liftScale);
        rotateZ.set(0);
        return;
      }
      void x.spring(point.x, { stiffness: MOTION.dragFollowStiffness, damping: MOTION.dragFollowDamping });
      void y.spring(point.y, { stiffness: MOTION.dragFollowStiffness, damping: MOTION.dragFollowDamping });
      void scale.spring(anchor.liftScale, { stiffness: MOTION.dragScaleStiffness, damping: MOTION.dragScaleDamping });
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
          { scale },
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

/** Spring-following drag ghost for non-retained (inline) panels. */
export function DragGhostLayer() {
  const ghosts = computed(() => {
    const state = getTabDragState();
    if (!state?.geometry || !state.pointer) return [];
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
