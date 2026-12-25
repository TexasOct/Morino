import { test } from "nsh/test";
import {
  dispatchFrontendAction,
  frontendSlice,
  frontendSlices,
} from "@/state/registry";
import "@/state";
import "@/surface/store";
import "@/surface/close/feedback";
import "@/surface/close/custody";
import "@/surface/guards/occlusion";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("TSX presentation state is registered in one root store with slices and actions", () => {
  const slices = frontendSlices();
  for (const name of ["shell", "projection", "surface", "overlay", "close", "interaction", "window"]) {
    check(slices.has(name), `missing frontend slice ${name}`);
  }
  const shell = frontendSlice<Record<string, unknown>>("shell");
  const surface = frontendSlice<Record<string, unknown>>("surface");
  check(shell && "sidebarOpen" in shell && "sidebarWidthRequest" in shell, "shell slice state");
  check(
    surface && "surfaceSnapshot" in surface && "frameLaneSize" in surface && "modalCloseActive" in surface,
    "surface slice state",
  );
  check(dispatchFrontendAction("ToggleSidebar"), "registered frontend action dispatches through root store");
});
