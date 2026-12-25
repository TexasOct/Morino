const transientFrameResetters: Array<() => void> = [];

/** Registers a transient subsystem reset invoked on frame/workspace restore reset. */
export function registerFrameTransientReset(resetter: () => void) {
  if (!transientFrameResetters.includes(resetter)) transientFrameResetters.push(resetter);
}

export function runTransientFrameResets() {
  for (const resetter of transientFrameResetters) {
    try { resetter(); } catch { /* keep resetting remaining subsystems */ }
  }
}
