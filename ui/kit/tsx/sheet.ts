import { cleanup } from "nsh";

const DISMISS_FALLBACK_MS = 420;

export interface SheetTransition {
  /** Dismisses the sheet and cancels any queued follow-up transition. */
  close: () => void;
  /** Dismisses the sheet and runs `action` once its native modal has unmounted. */
  closeThen: (action: () => void) => void;
  /** Pass to `ActionSheet`'s `onDismissed` prop to flush queued transitions. */
  onDismissed: () => void;
}

/** Coordinates an ActionSheet dismissal with a follow-up modal or sheet presentation. */
export function createSheetTransition(open: { set(value: boolean): void }): SheetTransition {
  let pending: (() => void) | null = null;
  let fallback: ReturnType<typeof setTimeout> | null = null;

  const clearFallback = () => {
    if (fallback !== null) {
      clearTimeout(fallback);
      fallback = null;
    }
  };

  const cancel = () => {
    clearFallback();
    pending = null;
  };

  const flush = () => {
    clearFallback();
    const action = pending;
    pending = null;
    action?.();
  };

  cleanup(cancel);

  return {
    close: () => {
      cancel();
      open.set(false);
    },
    closeThen: (action: () => void) => {
      clearFallback();
      pending = action;
      open.set(false);
      fallback = setTimeout(flush, DISMISS_FALLBACK_MS);
    },
    onDismissed: flush,
  };
}
