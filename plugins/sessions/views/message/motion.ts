import { context, type ListRef } from "nsh";

const RESPONSE_SECONDS = 0.18;
const OMEGA = (2 * Math.PI) / RESPONSE_SECONDS;

/** Critically damped `Spring::new(180.0)` matching `nsh-core` and previous Rust `message/view.rs`. */
export const DISCLOSURE_SPRING = {
  type: "spring" as const,
  stiffness: OMEGA * OMEGA,
  damping: 2 * OMEGA,
  mass: 1,
};

export const DISCLOSURE_SETTLE_MS = 280;
export const DISCLOSURE_COLLAPSE_MS = 220;
export const MESSAGE_ENTER_MS = 240;
export const MESSAGE_ENTER_TRANSLATE_Y = 10;
export const MESSAGE_ENTER_SCALE = 0.985;
export const SENDING_INDICATOR_DELAY_MS = 400;
const LOWER_HALF = 0.5;

/** True when a disclosure header sits in the viewport's lower half and should reveal upward. */
export function revealIsUpward(
  headerTail: number,
  viewportTop: number,
  viewportHeight: number,
): boolean {
  return headerTail - viewportTop > viewportHeight * LOWER_HALF;
}

export interface TranscriptScrollAnchor {
  listRef: () => ListRef | null;
  atBottomWithSurplus: () => boolean;
  scrollBy: (delta: number) => void;
  scrollToEnd: () => void;
  onDisclosureToggle?: () => void;
}

/** Provides transcript viewport scroll anchoring for group reveal and bottom-anchored collapse. */
export const TranscriptScrollContext = context<TranscriptScrollAnchor | null>(null);
