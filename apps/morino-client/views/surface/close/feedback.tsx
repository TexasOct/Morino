import { TYPE } from "@morino/kit";
import type { HostAction } from "@morino/sdk";
import { Button, Dialog, Icon, MOTION_CLASS, type IconName } from "@morino/kit";
import { reduceMotion, signal, Text, token, View } from "nsh";
import { defineFrontendSlice } from "@/state/registry";
import {
  beginCloseDrawer,
  finishCloseDrawer,
  setDrawerWidthRequest,
  showDrawerState,
  t,
} from "@/state";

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

function ToastRow(props: { toast: () => PendingToast }) {
  const toast = () => props.toast();
  const offsetX = signal(0);
  const swiping = signal(false);
  let startX = 0;
  return (
    <View
      testID={`framework-toast-${toast().id}`}
      role="status"
      accessibilityLiveRegion="polite"
      accessibilityLabel={`${toast().level}: ${toast().message}`}
      onMouseEnter={() => pauseToast(toast().id)}
      onMouseLeave={() => resumeToast(toast().id)}
      onMoveShouldSetResponderCapture={(_: unknown, gesture: { dx: number; dy: number }) =>
        Math.abs(gesture.dx) > 8 && Math.abs(gesture.dx) > Math.abs(gesture.dy)}
      onResponderGrant={(e: { pageX: number }) => { startX = e.pageX; swiping.set(true); }}
      onResponderMove={(e: { pageX: number }) => {
        offsetX.set(Math.max(-120, Math.min(120, e.pageX - startX)));
      }}
      onResponderRelease={() => {
        swiping.set(false);
        if (Math.abs(offsetX()) > 60) dismissToast(toast().id);
        else offsetX.set(0);
      }}
      onResponderTerminate={() => { swiping.set(false); offsetX.set(0); }}
      onPress={() => dismissToast(toast().id)}
      class={`flex-row items-start gap-2 rounded-[10px] border bg-popover px-3 py-2 shadow-lg hover:bg-hover/40 ${TOAST_BORDER_CLASS[toast().level]} ${MOTION_CLASS.menuPopup}`}
      style={{
        pointerEvents: "auto",
        maxWidth: toastStackExpanded() ? 460 : 360,
        transform: [{ translateX: offsetX() }],
        transitionProperty: swiping() || reduceMotion() ? "none" : "transform",
        transitionDuration: "200ms",
        transitionTimingFunction: "cubic-bezier(0.22, 1, 0.36, 1)",
      }}
    >
      <View class="pt-[1px] flex-none">
        <Icon
          name={TOAST_ICON[toast().level]}
          size={14}
          tintColor={token(TOAST_ICON_TINT[toast().level])}
        />
      </View>
      <Text class={`flex-1 ${TYPE.mobileMeta} text-popover-foreground`}>
        {toast().message}
      </Text>
      <Icon name="close" size={12} tintColor={token("muted-foreground")} />
    </View>
  );
}

/** App-level feedback layer hosting toasts and plugin-requested confirm modals. */
export function FrameworkFeedback() {
  return (
    <View
      testID="framework-feedback"
      class="absolute inset-0"
      style={{ pointerEvents: "box-none", zIndex: 50 }}
    >
      <View
        testID="framework-toasts"
        class="flex-col items-end gap-2"
        style={{
          position: "absolute",
          right: 16,
          bottom: 16,
          pointerEvents: "box-none",
          zIndex: 51,
        }}
      >
        <If when={activeToasts().length > 1}>
          <View
            testID="toast-stack-toggle"
            accessibilityLabel={t("workspace-tabs")}
            class={`h-6 w-6 items-center justify-center rounded-[6px] bg-popover border border-border/50 shadow-sm ${MOTION_CLASS.iconButton}`}
            onPress={() => toastStackExpanded.update((value) => !value)}
          >
            <View
              class={`items-center justify-center ${MOTION_CLASS.chevron}`}
              style={{ transform: [{ rotate: toastStackExpanded() ? "90deg" : "0deg" }] }}
            >
              <Icon
                name="chevron-right"
                size={12}
                tintColor={token("muted-foreground")}
              />
            </View>
          </View>
        </If>
        <Each of={activeToasts()} key={(toast) => String(toast.id)}>
          {(toast) => <ToastRow toast={toast} />}
        </Each>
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
