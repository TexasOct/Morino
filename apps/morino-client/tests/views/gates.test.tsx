import { test } from "nsh/test";
import { platform, token } from "nsh";
import { asIconName, canvasOpacity, CONTROL_SIZE, DESKTOP_TYPE, glassOverlayStyle, glassPopupMacos, ICON_SIZE, isOverlayGlassActive, isTouchCompact, MATERIAL, materialEnabled, MOBILE_TYPE, RESPONSIVE, setUnifiedOverlayGlass, shellOpacity, skyOpacity, THEME_PRESETS, TYPE, TYPO } from "@morino/kit";
import { KitTokens } from "morino-ui-kit/native";
import { MorinoOcclusion } from "morino-client/native";
import { collectLeaves } from "@/surface/model";
import { confirmDialog, dismissConfirmation, hasConfirmation, resetFeedbackForTest } from "@/surface/close/feedback";
import { acquireOcclusion, isDialogModalOpen, occlusionCount, releaseOcclusion, resetOcclusionForTest } from "@/surface/guards/occlusion";
import { resolveEscape } from "@/surface/guards/escape";
import { isSurfaceBlocked } from "@/surface/guards/gates";
import {
  activePanel,
  finalizeClosePanel,
  getActiveStageId,
  getOpenPanels,
  getStages,
  closeMainPage,
  openMainPage,
  resetFrameForTest,
  splitRootWithPanel,
} from "@/surface/store";
import { getHostContext } from "@/host/context";
import { resetWindowForTest, setWindowFocused } from "@/host/window";
import { installBuiltinPlugins } from "@/plugins/catalog";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("content focus requires foreground, visible pane, no modal and no main page", async () => {
  installBuiltinPlugins();
  resetFeedbackForTest();
  resetWindowForTest();
  resetFrameForTest();
  const { actions, surface } = getHostContext();
  const first = surface.snapshot().activePanelId!;
  check(await actions.dispatch({ type: "OpenPanel", kind: "session", placement: "splitRight", resource: "second" }), "open second");
  const second = getOpenPanels().find((panel) => panel.resourceKey === "second")!.id;
  check(await actions.dispatch({ type: "FocusPanel", resource: first }), "focus first");
  check(activePanel()?.id === first, "first active");

  setWindowFocused(false);
  check(!(await actions.dispatch({ type: "ContentFocus", resource: second })), "background content focus accepted");
  check(activePanel()?.id === first, "background focus did not activate");
  setWindowFocused(true);

  check(await actions.dispatch({ type: "ContentFocus", resource: second }), "foreground content focus");
  check(activePanel()?.id === second, "foreground focus activated");

  check(await actions.dispatch({ type: "FocusPanel", resource: first }), "focus first again");
  const pendingModal = actions.dispatch({ type: "RequestModal", title: "Confirm" });
  await Promise.resolve();
  await Promise.resolve();
  check(hasConfirmation() && isSurfaceBlocked(), "modal blocks surface");
  check(!(await actions.dispatch({ type: "ContentFocus", resource: second })), "content focus bypassed modal");
  check(!(await actions.dispatch({ type: "SplitLeaf", leaf: getStages()[0]!.activeLeafId, axis: "horizontal" })), "split bypassed modal");
  check(await actions.dispatch({ type: "ShowToast", message: "Still available", level: "info" }), "toast blocked by modal");
  dismissConfirmation();
  await pendingModal;
  check(!isSurfaceBlocked(), "modal settled");

  openMainPage("settings");
  check(!(await actions.dispatch({ type: "ContentFocus", resource: second })), "content focus bypassed main page");
  closeMainPage();
  check(await actions.dispatch({ type: "ContentFocus", resource: second }), "content focus after main page");
  resetFeedbackForTest();
  resetWindowForTest();
});

test("global split preserves a single-leaf active source stage", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  const { actions, surface } = getHostContext();
  check(await actions.dispatch({ type: "OpenPanel", kind: "session", placement: "newStage", resource: "other" }), "second stage");
  const stagesBefore = getStages().length;
  check(stagesBefore === 2, "expected two stages");
  const activeStage = getActiveStageId();
  const activeId = activePanel()!.id;
  check(splitRootWithPanel(activeId, "right"), "global split applied");
  const stagesAfter = getStages();
  check(stagesAfter.length === 2, "active source stage was lost or merged into neighbor");
  check(getActiveStageId() === activeStage, "active stage changed unexpectedly");
  const splitStage = getStages().find((stage) => stage.id === activeStage)!;
  check(collectLeaves(splitStage.root).some((leaf) => leaf.tabIds.includes(activeId)), "active panel left its stage");
  check(getStages().filter((stage) => stage.id !== activeStage).every((stage) => collectLeaves(stage.root).length === 1), "neighboring stage was split instead");
});

test("closing a stage selects the adjacent remaining stage", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  const { actions } = getHostContext();
  check(await actions.dispatch({ type: "OpenPanel", kind: "session", placement: "newStage", resource: "middle" }), "middle stage");
  const middleStage = getActiveStageId();
  const middlePanel = activePanel()!.id;
  check(await actions.dispatch({ type: "OpenPanel", kind: "session", placement: "newStage", resource: "last" }), "last stage");
  const lastStage = getActiveStageId();
  check(await actions.dispatch({ type: "ActivateStage", stage: middleStage }), "activate middle");
  check(await actions.dispatch({ type: "FocusPanel", resource: middlePanel }), "focus middle panel");
  check(finalizeClosePanel(middlePanel), "closed middle panel");
  check(getStages().length === 2, "middle stage removed");
  check(getActiveStageId() === lastStage, "fallback should select the following adjacent stage");
});


test("occlusion leases ref-count overlapping modal reasons", () => {
  resetOcclusionForTest();
  acquireOcclusion("modal:a");
  acquireOcclusion("modal:b");
  check(occlusionCount() === 2 && isDialogModalOpen(), "two modal leases must remain active");
  releaseOcclusion("modal:a");
  check(occlusionCount("modal:b") === 1 && isDialogModalOpen(), "closing one modal must not clear the other");
  releaseOcclusion("modal:b");
  check(occlusionCount() === 0 && !isDialogModalOpen(), "all leases cleared");
  resetOcclusionForTest();
});

test("occlusion bridge ref-counts acquire and release per reason", () => {
  MorinoOcclusion.clearReasons();
  try {
    MorinoOcclusion.acquire("modal:overlay");
    MorinoOcclusion.acquire("modal:overlay");
    MorinoOcclusion.acquire("modal:dialog");
    check(MorinoOcclusion.activeCount("modal:overlay") === 2, "same reason must ref-count");
    check(MorinoOcclusion.activeCount("") === 3, "total lease count wrong");
    MorinoOcclusion.release("modal:overlay");
    check(MorinoOcclusion.activeCount("modal:overlay") === 1, "partial release cleared too much");
    MorinoOcclusion.release("modal:overlay");
    check(MorinoOcclusion.activeCount("modal:overlay") === 0, "final release did not clear");
    check(MorinoOcclusion.activeCount("modal:dialog") === 1, "other reason was affected");
    MorinoOcclusion.release("modal:dialog");
    check(MorinoOcclusion.activeCount("") === 0, "all leases should be released");
  } finally {
    MorinoOcclusion.clearReasons();
  }
});

test("material policy matches Rust floors and gating", () => {
  check(materialEnabled(true, false, "normal", "appkit"), "windowed material enabled");
  check(materialEnabled(true, false, "maximized", "gpui"), "maximized material enabled");
  check(!materialEnabled(true, false, "fullScreen", "appkit"), "fullscreen must be solid");
  check(!materialEnabled(true, true, "normal", "appkit"), "reduced transparency must be solid");
  check(!materialEnabled(true, false, "normal", "other"), "unsupported host must be solid");
  check(!materialEnabled(false, false, "normal", "appkit"), "disabled material must be solid");
  check(Math.abs(shellOpacity(0, "appkit", false) - (1 - 0.42 / 0.52)) < 1e-6, "appkit light floor");
  check(Math.abs(shellOpacity(0, "appkit", true) - (1 - 0.42 / 0.6)) < 1e-6, "appkit dark floor");
  check(Math.abs(shellOpacity(100, "gpui", false) - 1) < 1e-6, "full tint opaque");
  check(Math.abs(shellOpacity(0, "gpui", false) - 0.58) < 1e-6, "gpui floor");
  check(Math.abs(skyOpacity(50) - 0.79) < 1e-6, "sky opacity formula");
  check(Math.abs(MATERIAL.canvasOpacityLight - 0.66) < 1e-6, "canvas light opacity constant");
  check(Math.abs(MATERIAL.canvasOpacityDark - 0.60) < 1e-6, "canvas dark opacity constant");
  check(Math.abs(canvasOpacity(true, false) - MATERIAL.canvasOpacityLight) < 1e-6, "canvas vibrancy light opacity");
  check(Math.abs(canvasOpacity(true, true) - MATERIAL.canvasOpacityDark) < 1e-6, "canvas vibrancy dark opacity");
  check(canvasOpacity(false, false) === 1, "canvas solid light opaque");
  check(canvasOpacity(false, true) === 1, "canvas solid dark opaque");
});

test("overlay glass helpers toggle cleanly and lock macOS popups to active menu backdrop", () => {
  const prev = isOverlayGlassActive();
  try {
    setUnifiedOverlayGlass(false);
    check(!isOverlayGlassActive(), "overlay glass disabled");
    const solidMenu = glassOverlayStyle("menu");
    const solidDialog = glassOverlayStyle("dialog");
    check(solidMenu.borderCurve === "continuous", "solid menu keeps continuous curve");
    check(solidMenu.borderWidth === 0.5, "solid menu keeps hairline border");
    check(solidDialog.borderWidth === 0.5, "solid dialog keeps hairline border");
    check(glassPopupMacos() === undefined, "solid mode has no macos popup backdrop");

    setUnifiedOverlayGlass(true);
    check(isOverlayGlassActive(), "overlay glass enabled");
    const glassMenu = glassOverlayStyle("menu");
    const glassPopover = glassOverlayStyle("popover");
    const glassDialog = glassOverlayStyle("dialog");
    check(glassMenu.borderCurve === "continuous", "glass menu keeps continuous curve");
    check(glassDialog.borderCurve === "continuous", "glass dialog keeps continuous curve");
    if (platform.os === "macos" && parseInt(platform.version, 10) >= 26) {
      check(glassDialog.glassEffect === "regular", "macOS 26+ dialog keeps regular glassEffect");
      check(glassDialog.borderWidth === 0, "macOS 26+ dialog glass omits opaque border");
      check(glassMenu.glassEffect === undefined, "macOS 26+ menu avoids key-coupled glassEffect");
      check(glassMenu.borderWidth === 0.5, "macOS 26+ menu keeps hairline glass-edge border");
      check(
        glassMenu.backgroundColor === token("glass-overlay-fallback"),
        "macOS 26+ menu uses theme-tinted glass-overlay-fallback fill",
      );
      check(glassPopover.glassEffect === undefined, "macOS 26+ popover avoids key-coupled glassEffect");
      check(glassPopover.borderWidth === 0.5, "macOS 26+ popover keeps hairline glass-edge border");
      check(
        glassPopover.backgroundColor === token("glass-overlay-fallback"),
        "macOS 26+ popover uses theme-tinted glass-overlay-fallback fill",
      );
      const backdrop = glassPopupMacos()?.backdrop;
      check(
        backdrop?.material === "hudWindow" && backdrop?.blending === "behindWindow" && backdrop?.state === "active",
        "macOS 26+ floating popups lock active behind-window hudWindow backdrop",
      );
    }
  } finally {
    setUnifiedOverlayGlass(prev);
  }
});

test("kit typography classes, presets, and icons stay aligned with Rust exports", () => {
  check(THEME_PRESETS.length === 7, "expected 7 theme presets from Rust ui/kit");
  for (const key of Object.keys(DESKTOP_TYPE) as Array<keyof typeof DESKTOP_TYPE>) {
    const metric = TYPO[key];
    const fmt = (n: number) => String(Number(n.toFixed(4)));
    const expected = `text-[${fmt(metric.size)}px] leading-[${fmt(metric.lineHeight)}px]`;
    check(DESKTOP_TYPE[key] === expected, `DESKTOP_TYPE.${key} drifted: ${DESKTOP_TYPE[key]} !== ${expected}`);
  }
  const fmtMetric = (m: { size: number; lineHeight: number }) =>
    `text-[${String(Number(m.size.toFixed(4)))}px] leading-[${String(Number(m.lineHeight.toFixed(4)))}px]`;
  check(MOBILE_TYPE.body === fmtMetric(TYPO.mobileBody), `MOBILE_TYPE.body drifted: ${MOBILE_TYPE.body}`);
  check(MOBILE_TYPE.ui === fmtMetric(TYPO.mobileUi), `MOBILE_TYPE.ui drifted: ${MOBILE_TYPE.ui}`);
  check(MOBILE_TYPE.mobileUi === fmtMetric(TYPO.mobileUi), `MOBILE_TYPE.mobileUi drifted: ${MOBILE_TYPE.mobileUi}`);
  check(MOBILE_TYPE.mobileBarTitle === fmtMetric(TYPO.mobileBarTitle), `MOBILE_TYPE.mobileBarTitle drifted: ${MOBILE_TYPE.mobileBarTitle}`);
  check(MOBILE_TYPE.mobileMeta === fmtMetric(TYPO.mobileMeta), `MOBILE_TYPE.mobileMeta drifted: ${MOBILE_TYPE.mobileMeta}`);
  check(TYPE === (platform.desktop ? DESKTOP_TYPE : MOBILE_TYPE), "TYPE must match current platform map");
  check(asIconName("stack") === "stack", "stack alias resolves");
  check(asIconName("terminal") === "terminal", "terminal alias resolves");
  check(asIconName("nonexistent-icon-key") === "stack", "unknown icon falls back to stack");

  const rustResp = KitTokens.responsive();
  check(RESPONSIVE.iconXs === rustResp.iconXs && RESPONSIVE.mobileIconMd === rustResp.mobileIconMd, "RESPONSIVE matches Rust KitTokens.responsive()");
  check(RESPONSIVE.mobileBrandHeaderLogo === 28, "mobile header brand logo stays 28pt");
  const compact = isTouchCompact();
  check(
    ICON_SIZE.xs() === (compact ? rustResp.mobileIconXs : rustResp.iconXs) &&
      ICON_SIZE.md() === (compact ? rustResp.mobileIconMd : rustResp.iconMd),
    "ICON_SIZE matches Rust exports",
  );
  check(
    CONTROL_SIZE.iconButton() === (compact ? rustResp.mobileIconButtonMd : rustResp.iconButtonSm) &&
      CONTROL_SIZE.segmentedHeight() === (compact ? rustResp.mobileSegmentHeight : rustResp.segmentHeight),
    "CONTROL_SIZE matches Rust exports",
  );
  check(
    CONTROL_SIZE.rowHeight() === (compact ? rustResp.mobileRowHeight : rustResp.rowHeight) &&
      CONTROL_SIZE.rowTallHeight() === (compact ? rustResp.mobileRowTallHeight : rustResp.rowTallHeight),
    "row heights match Rust exports",
  );
});

test("Escape resolution prioritizes overlays and main page deterministically", () => {
  installBuiltinPlugins();
  resetFrameForTest();
  resetFeedbackForTest();
  check(resolveEscape() === "ignored", "idle escape ignored");
  openMainPage("settings");
  check(resolveEscape() === "close-main-page", "main page closes on escape");
  const pending = confirmDialog("Confirm", "body");
  check(hasConfirmation() && resolveEscape() === "dismiss-modal", "modal confirm wins over main page");
  dismissConfirmation();
  void pending;
  closeMainPage();
  resetFeedbackForTest();
});
