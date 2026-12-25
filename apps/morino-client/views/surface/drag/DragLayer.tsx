import { TYPE } from "@morino/kit";
import type { Accessor } from "nsh";
import { computed, createAnimatedValue, effect, reduceMotion, Text, token, View } from "nsh";
import { Icon, LAYOUT, MOTION } from "@morino/kit";
import { getPanelSpec } from "@/plugins/registry";
import { asIconName } from "@morino/kit";
import { getPanelById } from "@/surface/store";
import {
  type TabDragState,
  getTabDragState,
} from "@/surface/drag/coordinator";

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
  const x = createAnimatedValue(initialPoint.x);
  const y = createAnimatedValue(initialPoint.y);
  const scale = createAnimatedValue(reduce ? 1 : MOTION.dragLiftScale);
  const rotateZ = createAnimatedValue(0);
  const rotateX = createAnimatedValue(0);
  const rotateY = createAnimatedValue(0);

  effect(() => {
    const next = props.state();
    if (!next.geometry || !next.pointer) return;
    const point = targetPoint(next);
    const tilt = next.tilt;
    queueMicrotask(() => {
      if (reduceMotion()) {
        x.set(point.x);
        y.set(point.y);
        scale.set(1);
        rotateZ.set(tilt.rotateZ);
        rotateX.set(tilt.rotateX);
        rotateY.set(tilt.rotateY);
        return;
      }
      void x.spring(point.x, { stiffness: MOTION.dragFollowStiffness, damping: MOTION.dragFollowDamping });
      void y.spring(point.y, { stiffness: MOTION.dragFollowStiffness, damping: MOTION.dragFollowDamping });
      void scale.spring(1, { stiffness: MOTION.dragScaleStiffness, damping: MOTION.dragScaleDamping });
      void rotateZ.spring(tilt.rotateZ, { stiffness: MOTION.dragTiltStiffness, damping: MOTION.dragTiltDamping });
      void rotateX.spring(tilt.rotateX, { stiffness: MOTION.dragTiltStiffness, damping: MOTION.dragTiltDamping });
      void rotateY.spring(tilt.rotateY, { stiffness: MOTION.dragTiltStiffness, damping: MOTION.dragTiltDamping });
    });
  });

  const panel = () => getPanelById(props.state().panelId);
  const title = () => panel()?.title ?? "Session";
  const icon = () => asIconName(getPanelSpec(panel()?.kind ?? "")?.icon);

  return (
    <View
      testID="dock-drag-ghost"
      class="absolute left-0 top-0 flex-col overflow-hidden rounded-[16px] bg-popover border border-border/55 shadow-lg"
      style={{
        width: anchor.width,
        height: anchor.height,
        opacity: 0.96,
        transformOrigin: [anchor.anchorX, anchor.anchorY],
        transform: [
          { perspective: 1100 },
          { translateX: x },
          { translateY: y },
          { scale },
          { rotate: rotateZ },
          { rotateX },
          { rotateY },
        ],
      }}
    >
      <View
        class="flex-none flex-row items-center px-2"
        style={{ height: LAYOUT.paneHeaderHeight }}
      >
        <View
          class="flex-row items-center gap-1 rounded-[7px] bg-selected-row px-2"
          style={{ width: anchor.handleWidth, height: 28 }}
        >
          <Icon name={icon()} size={13} tintColor={token("muted-foreground")} />
          <Text
            class={`${TYPE.small} font-semibold text-foreground`}
            style={{ numberOfLines: 1 }}
          >
            {title()}
          </Text>
        </View>
      </View>
      <View class="flex-1 flex-col gap-2 px-4 pt-3">
        <View class="h-[8px] w-[78%] rounded-full bg-inset" />
        <View class="h-[8px] w-[92%] rounded-full bg-inset" />
        <View class="h-[8px] w-[54%] rounded-full bg-inset" />
      </View>
    </View>
  );
}

/** Drop preview and spring-following drag ghost rendered in lane coordinates. */
export function DragLayer() {
  const preview = computed(() => getTabDragState()?.preview ?? null);
  const ghosts = computed(() => {
    const state = getTabDragState();
    return state?.geometry && state.pointer ? [state] : [];
  });
  return (
    <View
      class="absolute inset-0"
      style={{ pointerEvents: "none", zIndex: 6 }}
    >
      <If when={preview()?.dropWell !== null && preview()?.dropWell !== undefined}>
        <View testID="dock-drop-preview-layer" class="absolute inset-0">
          <View
            testID="dock-drop-well"
            class="absolute rounded-[12px] bg-primary/15 border border-primary/35"
            style={{
              left: preview()!.dropWell!.x,
              top: preview()!.dropWell!.y,
              width: preview()!.dropWell!.width,
              height: preview()!.dropWell!.height,
            }}
          />
        </View>
      </If>
      <If when={ghosts().length > 0}>
        <Each of={ghosts()} key={(state) => String(state.id)}>
          {(state) => <DragGhost state={state} />}
        </Each>
      </If>
    </View>
  );
}
