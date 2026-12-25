import { MOTION } from "@morino/kit";
import { LayoutAnimation, reduceMotion } from "nsh";

export type LayoutPhase = {
  type?: "easeIn" | "easeOut" | "easeInEaseOut" | "spring" | "linear" | "bezier";
  duration?: number;
  springDamping?: number;
  property?: "opacity" | "scale" | "scaleXY";
};

/** Same phase model as nsh_core::LayoutAnimation used by the Rust client. */
export function configureLayoutAnimation(config: {
  duration: number;
  create?: LayoutPhase;
  update?: LayoutPhase;
  delete?: LayoutPhase;
}) {
  if (reduceMotion()) return;
  try {
    LayoutAnimation.configureNext(config);
  } catch {
    // Headless or unsupported runtime fallback.
  }
}

export function animateDockedDrawerEnter() {
  configureLayoutAnimation({
    duration: MOTION.drawerEnterMs,
    update: { type: "spring", springDamping: 1, duration: MOTION.drawerEnterMs },
  });
}

export function animateDockedDrawerExit() {
  configureLayoutAnimation({
    duration: MOTION.drawerExitMs,
    update: { type: "easeOut", duration: MOTION.drawerExitMs },
  });
}

/** Mirrors ui/kit/src/style.rs::animate_disclosure. */
export function animateDisclosure() {
  configureLayoutAnimation({
    duration: 190,
    create: { type: "easeOut", duration: 170 },
    update: { type: "easeInEaseOut", duration: 190 },
    delete: { type: "easeOut", duration: 130 },
  });
}

/** Mirrors the Rust tab indicator: FittedSpring(TAB_INDICATOR_DAMPING, 240ms). */
export function animateTabIndicator() {
  configureLayoutAnimation({
    duration: MOTION.tabIndicatorMs,
    update: {
      type: "spring",
      springDamping: MOTION.tabIndicatorDamping,
      duration: MOTION.tabIndicatorMs,
    },
  });
}

/** Existing call sites use a short tile/disclosure ease with Reduce Motion respected. */
export function animateLayout(_durationMs: number = MOTION.fastMs) {
  animateDisclosure();
}
