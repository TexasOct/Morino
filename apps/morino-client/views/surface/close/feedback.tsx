import {
  Button,
  Dialog,
  GLASS_CLASS,
  glassOverlayStyle,
  glassShadow,
  Icon,
  ICON_SIZE,
  MOTION_CLASS,
  TYPE,
  type IconName,
} from "@morino/kit";
import { platform, reduceMotion, safeArea, signal, Text, token, View } from "nsh";
import { titlebarHeight } from "@/host/window";
import { defineFrontendSlice } from "@/state/registry";
import {
  beginCloseDrawer,
  finishCloseDrawer,
  isCompactLayout,
  setDrawerWidthRequest,
  showDrawerState,
  t,
} from "@/state";

import type { HostAction } from "@morino/sdk";

export type ToastLevel = "info" | "success" | "warning" | "error";

export interface FrameworkToast {
  id: number;
  message: string;
  level: ToastLevel;
}

interface PendingToast {
  id: number;
  message: string;
  level: ToastLevel;
}

interface ConfirmPrompt extends VisibleConfirm {
  resolve: (approved: boolean) => void;
}

interface VisibleConfirm {
  id: number;
  confirmLabel?: string;
  cancelLabel?: string;
  title: string;
  message: string;
}

const MAX_VISIBLE_TOASTS = 3;
const TOAST_TIMEOUT_MS = 5000;

const activeToasts = signal<FrameworkToast[]>([]);
const pendingToasts = signal<PendingToast[]>([]);
const toastTimers = new Map<number, number>();
const pausedToasts = new Set<number>();
const toastStackExpanded = signal(false);
let nextToastId = 1;

const activeConfirmation = signal<VisibleConfirm | null>(null);
defineFrontendSlice("overlay", {
  activeToasts,
  pendingToasts,
  toastStackExpanded,
  activeConfirmation,
});

const confirmationQueue: ConfirmPrompt[] = [];
let activeConfirmationResolver: ((approved: boolean) => void) | null = null;
let nextConfirmationId = 1;

function clearToastTimer(id: number) {
  const timer = toastTimers.get(id);
  if (timer !== undefined) {
    clearTimeout(timer);
    toastTimers.delete(id);
  }
}

function pauseToast(id: number) {
  clearToastTimer(id);
  pausedToasts.add(id);
}

function resumeToast(id: number) {
  if (!pausedToasts.delete(id)) return;
  if (activeToasts().some((toast) => toast.id === id)) scheduleToastDismiss(id);
}

function scheduleToastDismiss(id: number) {
  if (toastTimers.has(id) || pausedToasts.has(id)) return;
  const timer = setTimeout(() => {
    toastTimers.delete(id);
    dismissToast(id);
  }, TOAST_TIMEOUT_MS);
  toastTimers.set(id, timer);
}

function promotePendingToasts() {
  const active = activeToasts();
  const pending = pendingToasts();
  if (active.length >= MAX_VISIBLE_TOASTS || pending.length === 0) return;
  const take = pending.slice(0, MAX_VISIBLE_TOASTS - active.length);
  pendingToasts.set(pending.slice(take.length));
  activeToasts.set([...active, ...take]);
  for (const toast of take) scheduleToastDismiss(toast.id);
}

function dismissToast(id: number) {
  clearToastTimer(id);
  const active = activeToasts();
  if (!active.some((toast) => toast.id === id)) return;
  activeToasts.set(active.filter((toast) => toast.id !== id));
  promotePendingToasts();
}

function pushToast(message: string, level: ToastLevel) {
  // Match the Rust window notification channel: ignore empty and duplicate rows.
  if (!message) return;
  const duplicate = (toast: { message: string; level: ToastLevel }) =>
    toast.message === message && toast.level === level;
  if (activeToasts().some(duplicate) || pendingToasts().some(duplicate)) return;

  const toast: PendingToast = { id: nextToastId++, message, level };
  if (activeToasts().length < MAX_VISIBLE_TOASTS && pendingToasts().length === 0) {
    activeToasts.update((list) => [...list, toast]);
    scheduleToastDismiss(toast.id);
  } else {
    pendingToasts.update((list) => [...list, toast]);
  }
}

function presentNextConfirmation() {
  const next = confirmationQueue.shift();
  if (!next) {
    activeConfirmationResolver = null;
    activeConfirmation.set(null);
    return;
  }
  activeConfirmationResolver = next.resolve;
  activeConfirmation.set(next);
}

function settleConfirmation(approved: boolean) {
  const resolver = activeConfirmationResolver;
  activeConfirmationResolver = null;
  activeConfirmation.set(null);
  resolver?.(approved);
  presentNextConfirmation();
}

/** Opens the framework confirm modal and resolves once the user answers. */
export function confirmDialog(title: string, message = "", confirmLabel?: string, cancelLabel?: string): Promise<boolean> {
  return new Promise<boolean>((resolve) => {
    const prompt: ConfirmPrompt = {
      id: nextConfirmationId++,
      confirmLabel, cancelLabel,
      title: String(title ?? ""),
      message: String(message ?? ""),
      resolve,
    };
    if (activeConfirmation() === null && activeConfirmationResolver === null) {
      activeConfirmationResolver = prompt.resolve;
      activeConfirmation.set(prompt);
      return;
    }
    confirmationQueue.push(prompt);
  });
}

/** Active visible toast rows (oldest first). */
export const hasConfirmation = () => activeConfirmation() !== null;
export const dismissConfirmation = () => settleConfirmation(false);
export const getToasts = () => activeToasts();

/** Queued toast rows waiting for one of the three visible slots. */
export const getPendingToasts = () => pendingToasts();

/** Resets toast queues and pending confirmation state (for unit tests). */
export function resetFeedbackForTest() {
  for (const timer of toastTimers.values()) clearTimeout(timer);
  toastTimers.clear();
  pausedToasts.clear();
  toastStackExpanded.set(false);
  activeToasts.set([]);
  pendingToasts.set([]);
  nextToastId = 1;
  for (const prompt of confirmationQueue.splice(0)) prompt.resolve(false);
  const resolver = activeConfirmationResolver;
  activeConfirmationResolver = null;
  activeConfirmation.set(null);
  resolver?.(false);
  nextConfirmationId = 1;
}

/** Executes framework feedback and drawer host actions. */
export function executeFeedbackAction(action: HostAction): boolean | Promise<boolean> {
  switch (action.type) {
    case "ShowToast":
      pushToast(action.message, action.level);
      return true;
    case "RequestModal":
      return confirmDialog(action.title, action.message, action.confirmLabel, action.cancelLabel);
    case "ShowDrawer":
      return showDrawerState(action.drawerId);
    case "CloseDrawer":
      beginCloseDrawer();
      return true;
    case "FinishCloseDrawer":
      finishCloseDrawer();
      return true;
    case "ResizeDrawer":
      if (!Number.isFinite(action.width)) return false;
      setDrawerWidthRequest(action.width);
      return true;
    default:
      return false;
  }
}

const TOAST_ICON: Record<ToastLevel, IconName> = {
  info: "info-circle",
  success: "check",
  warning: "alert-circle",
  error: "alert-circle",
};

const TOAST_BORDER_CLASS: Record<ToastLevel, string> = {
  info: "border-border/70",
  success: "border-status-done/50",
  warning: "border-status-warning/50",
  error: "border-status-error/50",
};

const TOAST_ICON_TINT: Record<
  ToastLevel,
  "muted-foreground" | "status-done" | "status-warning" | "status-error"
> = {
  info: "muted-foreground",
  success: "status-done",
  warning: "status-warning",
  error: "status-error",
};

const TOAST_MOBILE_ICON_TINT: Record<
  ToastLevel,
  "primary" | "status-done" | "status-warning" | "status-error"
> = {
  info: "primary",
  success: "status-done",
  warning: "status-warning",
  error: "status-error",
};

const TOAST_ICON_WELL_CLASS: Record<ToastLevel, string> = {
  info: "bg-primary/12",
  success: "bg-status-done/14",
  warning: "bg-status-warning/14",
  error: "bg-status-error/14",
};

function ToastRow(props: { toast: () => PendingToast }) {
  const toast = () => props.toast();
  const compact = () => isCompactLayout();
  const offsetX = signal(0);
  const offsetY = signal(0);
  const swiping = signal(false);
  let startX = 0;
  let startY = 0;
  let axis: "x" | "y" | null = null;
  return (
    <View
      testID={`framework-toast-${toast().id}`}
      role="status"
      accessibilityLiveRegion="polite"
      accessibilityLabel={`${toast().level}: ${toast().message}`}
      onMouseEnter={() => pauseToast(toast().id)}
      onMouseLeave={() => resumeToast(toast().id)}
      onMoveShouldSetResponderCapture={(_: unknown, gesture: { dx: number; dy: number }) => {
        const horiz = Math.abs(gesture.dx) > 8 && Math.abs(gesture.dx) > Math.abs(gesture.dy);
        const up = compact() && gesture.dy < -8 && Math.abs(gesture.dy) > Math.abs(gesture.dx);
        if (horiz) axis = "x";
        else if (up) axis = "y";
        return horiz || up;
      }}
      onResponderGrant={(e: { pageX: number; pageY: number }) => {
        startX = e.pageX;
        startY = e.pageY;
        swiping.set(true);
      }}
      onResponderMove={(e: { pageX: number; pageY: number }) => {
        if (axis === "y" && compact()) {
          offsetY.set(Math.max(-84, Math.min(16, e.pageY - startY)));
        } else {
          offsetX.set(Math.max(-120, Math.min(120, e.pageX - startX)));
        }
      }}
      onResponderRelease={() => {
        swiping.set(false);
        const dismiss = (compact() && offsetY() < -32) || Math.abs(offsetX()) > 60;
        axis = null;
        if (dismiss) dismissToast(toast().id);
        else {
          offsetX.set(0);
          offsetY.set(0);
        }
      }}
      onResponderTerminate={() => {
        swiping.set(false);
        axis = null;
        offsetX.set(0);
        offsetY.set(0);
      }}
      onPress={() => dismissToast(toast().id)}
      class={
        compact()
          ? `w-full min-h-[44px] flex-row items-center gap-2.5 rounded-[16px] px-3.5 py-2.5 active:opacity-85 ${MOTION_CLASS.menuPopup}`
          : `flex-row items-start gap-2 rounded-[10px] border bg-popover px-3 py-2 shadow-lg hover:bg-hover/40 ${TOAST_BORDER_CLASS[toast().level]} ${MOTION_CLASS.menuPopup}`
      }
      style={
        compact()
          ? {
              ...glassOverlayStyle("popover"),
              pointerEvents: "auto",
              maxWidth: 420,
              transform: [{ translateX: offsetX() }, { translateY: offsetY() }],
              transitionProperty: swiping() || reduceMotion() ? "none" : "transform",
              transitionDuration: "200ms",
              transitionTimingFunction: "cubic-bezier(0.22, 1, 0.36, 1)",
            }
          : {
              pointerEvents: "auto",
              maxWidth: toastStackExpanded() ? 460 : 360,
              transform: [{ translateX: offsetX() }],
              transitionProperty: swiping() || reduceMotion() ? "none" : "transform",
              transitionDuration: "200ms",
              transitionTimingFunction: "cubic-bezier(0.22, 1, 0.36, 1)",
            }
      }
    >
      <If
        when={compact()}
        else={
          <View class="pt-[1px] flex-none">
            <Icon
              name={TOAST_ICON[toast().level]}
              size={14}
              tintColor={token(TOAST_ICON_TINT[toast().level])}
            />
          </View>
        }
      >
        <View
          class={`h-[26px] w-[26px] flex-none items-center justify-center rounded-full ${TOAST_ICON_WELL_CLASS[toast().level]}`}
        >
          <Icon
            name={TOAST_ICON[toast().level]}
            size={14}
            tintColor={token(TOAST_MOBILE_ICON_TINT[toast().level])}
          />
        </View>
      </If>
      <Text
        class={`flex-1 min-w-0 ${TYPE.mobileMeta} ${compact() ? "font-medium" : ""} text-popover-foreground`}
      >
        {toast().message}
      </Text>
      <View class="flex-none">
        <Icon name="close" size={compact() ? ICON_SIZE.xs() : 12} tintColor={token("icon")} />
      </View>
    </View>
  );
}

/** App-level feedback layer hosting toasts and plugin-requested confirm modals. */
export function FrameworkFeedback() {
  const compact = () => isCompactLayout();
  const stackToggle = () => (
    <If when={activeToasts().length > 1}>
      <View
        testID="toast-stack-toggle"
        accessibilityLabel={t("workspace-tabs")}
        class={
          compact()
            ? `h-[28px] px-3 flex-row items-center gap-1 ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`
            : `h-6 w-6 items-center justify-center rounded-[6px] bg-popover border border-border/50 shadow-sm ${MOTION_CLASS.iconButton}`
        }
        style={compact() ? { pointerEvents: "auto", boxShadow: glassShadow() } : { pointerEvents: "auto" }}
        onPress={() => toastStackExpanded.update((value) => !value)}
      >
        <View
          class={`items-center justify-center ${MOTION_CLASS.chevron}`}
          style={{ transform: [{ rotate: toastStackExpanded() ? "90deg" : "0deg" }] }}
        >
          <Icon
            name="chevron-right"
            size={12}
            tintColor={token("icon")}
          />
        </View>
        <If when={compact()}>
          <Text class={`${TYPE.caption} font-medium text-foreground`}>
            {String(activeToasts().length)}
          </Text>
        </If>
      </View>
    </If>
  );

  return (
    <View
      testID="framework-feedback"
      class="absolute inset-0"
      style={{ pointerEvents: "box-none", zIndex: 50 }}
    >
      <View
        testID="framework-toasts"
        class={compact() ? "flex-col items-center gap-2" : "flex-col items-end gap-2"}
        style={
          compact()
            ? {
                position: "absolute",
                top: (platform.desktop ? 0 : safeArea().top) + titlebarHeight() + 8,
                left: 12,
                right: 12,
                pointerEvents: "box-none",
                zIndex: 51,
              }
            : {
                position: "absolute",
                right: 16,
                bottom: 16,
                pointerEvents: "box-none",
                zIndex: 51,
              }
        }
      >
        <If when={!compact()}>{stackToggle()}</If>
        <Each of={activeToasts()} key={(toast) => String(toast.id)}>
          {(toast) => <ToastRow toast={toast} />}
        </Each>
        <If when={compact()}>{stackToggle()}</If>
      </View>

      <Dialog
        open={activeConfirmation() !== null}
        onOpenChange={(open) => {
          if (!open) settleConfirmation(false);
        }}
        title={activeConfirmation()?.title ?? ""}
        description={activeConfirmation()?.message}
        footer={
          <View class="flex-row gap-2">
            <Button
              testID="feedback-modal-cancel"
              variant="secondary"
              size="sm"
              label={activeConfirmation()?.cancelLabel ?? t("common-cancel")}
              onPress={() => settleConfirmation(false)}
            />
            <Button
              testID="feedback-modal-confirm"
              variant="primary"
              size="sm"
              label={activeConfirmation()?.confirmLabel ?? t("common-confirm")}
              onPress={() => settleConfirmation(true)}
            />
          </View>
        }
      >
        <View />
      </Dialog>
    </View>
  );
}
