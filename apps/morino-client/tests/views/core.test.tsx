import { test } from "nsh/test";
import {
  dispatchFrontendAction,
  frontendSlice,
  frontendSlices,
  registerFrontendAction,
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

test("registerFrontendAction replaces prior handler across HMR and guards stale cleanup", () => {
  const calls: string[] = [];
  const disposeOld = registerFrontendAction("TestHmrToggle", () => calls.push("old"));
  const disposeNew = registerFrontendAction("TestHmrToggle", () => calls.push("new"));

  check(dispatchFrontendAction("TestHmrToggle"), "dispatches replaced handler");
  check(calls.length === 1 && calls[0] === "new", `expected single call to new handler, got ${calls.join(",")}`);

  disposeOld();
  calls.length = 0;
  check(dispatchFrontendAction("TestHmrToggle"), "stale cleanup must not remove replacement");
  check(calls.length === 1 && calls[0] === "new", "replacement remains active after stale dispose");

  disposeNew();
  check(!dispatchFrontendAction("TestHmrToggle"), "current cleanup removes handler");
});
