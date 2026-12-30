import {
  glassLiftedShadow,
  Icon,
  MOTION_CLASS,
  Spinner,
  StatusDot,
  TYPE,
} from "@morino/kit";
import { cleanup, computed, effect, signal, Text, token, untracked, View } from "nsh";
import { Button as BaseButton, Tooltip } from "nsh/base";
import { dispatch } from "@/host/actions";
import { hostManagerOpen } from "@/state/dialogs";
import {
  getHostFilter,
  isCompactLayout,
  reconnectPageHost,
  t,
  uiTypeStyle,
  workspace,
} from "@/state";
import { getActiveWorkspaceKey, getMainPageId } from "@/surface/store";
import {
  type ConnectionPillScope,
  resolvePanelHostState,
} from "@/surface/connectionPillModel";

const REFRESH_COOLDOWN_MS = 900;

/**
 * Panel-level connection status pill and independent single-flight refresh
 * trigger. Each backend-dependent tiling panel (plus the empty-canvas fallback)
 * owns its own instance; only the pill button receives pointer events.
 */
export function ConnectionRefreshPill(props: { scope: ConnectionPillScope }) {
  const busy = signal(false);
  let resetTimer: ReturnType<typeof setTimeout> | null = null;
  let lastRefreshAt = 0;

  cleanup(() => {
    if (resetTimer !== null) {
      clearTimeout(resetTimer);
      resetTimer = null;
    }
  });

  const hostState = computed(() =>
    resolvePanelHostState(
      props.scope,
      workspace(),
      getActiveWorkspaceKey(),
      getHostFilter(),
    ),
  );

  const phase = () => hostState().phase;
  const testID = () =>
    props.scope.kind === "panel"
      ? `connection-refresh-pill-${props.scope.panel().id}`
      : "connection-refresh-pill-empty";

  const visible = () =>
    phase() !== null &&
    getMainPageId() === null &&
    !hostManagerOpen();

  effect(() => {
    if (phase() === null && busy()) {
      untracked(() => {
        if (resetTimer !== null) {
          clearTimeout(resetTimer);
          resetTimer = null;
        }
        lastRefreshAt = 0;
        busy.set(false);
      });
    }
  });

  const statusText = () => {
    const current = phase();
    if (busy()) {
      if (current === "syncing") return t("shell-syncing");
      if (current === "connecting") return t("navigator-host-connecting");
      return t("shell-reconnecting");
    }
    switch (current) {
      case "connecting":
        return t("navigator-host-connecting");
      case "reconnecting":
        return t("shell-reconnecting");
      case "syncing":
        return t("shell-syncing");
      case "disconnected":
      default:
        return t("shell-not-connected");
    }
  };

  const spinning = () => busy() || phase() !== "disconnected";
  const showRefreshAction = () =>
    !busy() && (phase() === "disconnected" || phase() === "reconnecting");

  const accessibilityLabel = () => {
    const hostLabel = hostState().hostLabel;
    const base = showRefreshAction()
      ? `${statusText()} · ${t("shell-refresh")}`
      : statusText();
    return hostLabel ? `${hostLabel}: ${base}` : base;
  };

  const refresh = () => {
    if (busy()) return;
    const now = Date.now();
    if (now - lastRefreshAt < REFRESH_COOLDOWN_MS) return;
    lastRefreshAt = now;
    busy.set(true);
    try {
      const targetHostKey = hostState().hostKey;
      reconnectPageHost(targetHostKey);
      if (props.scope.kind === "panel") {
        void dispatch({
          type: "SendToPanel",
          resource: props.scope.panel().id,
          action: "refresh",
        });
      }
    } finally {
      if (resetTimer !== null) clearTimeout(resetTimer);
      resetTimer = setTimeout(() => {
        resetTimer = null;
        lastRefreshAt = 0;
        busy.set(false);
      }, REFRESH_COOLDOWN_MS);
    }
  };

  const capsuleContent = () => (
    <View
      class={`flex-row items-center rounded-full border-[0.5px] border-glass-edge bg-popover/95 hover:bg-popover ${
        isCompactLayout() ? "h-[36px] px-3.5 gap-2" : "h-[28px] px-2.5 gap-1.5"
      }`}
      style={{ boxShadow: glassLiftedShadow() }}
    >
      <If
        when={spinning()}
        else={<StatusDot tone="error" size={6} />}
      >
        <Spinner
          size={isCompactLayout() ? 14 : 12.5}
          tintColor={token("icon-active")}
        />
      </If>
      <Text
        class={`${isCompactLayout() ? TYPE.secondary : TYPE.caption} font-medium text-foreground`}
        style={uiTypeStyle(isCompactLayout() ? "secondary" : "caption", {
          fontWeight: 500,
          numberOfLines: 1,
        })}
      >
        {statusText()}
      </Text>
      <If when={showRefreshAction()}>
        <View class="w-px h-3 bg-border/65 flex-none" />
        <View class="flex-row items-center gap-1 flex-none">
          <Icon
            name="refresh-cw"
            size={isCompactLayout() ? 14 : 12}
            tintColor={token("primary")}
          />
          <Text
            class={`${isCompactLayout() ? TYPE.secondary : TYPE.caption} font-semibold text-primary`}
            style={uiTypeStyle(isCompactLayout() ? "secondary" : "caption", {
              fontWeight: 600,
              numberOfLines: 1,
            })}
          >
            {t("shell-refresh")}
          </Text>
        </View>
      </If>
    </View>
  );

  return (
    <If when={visible()}>
      <View
        class="absolute left-0 right-0 flex-row items-center justify-center"
        style={{
          top: props.scope.kind === "empty-canvas" ? 12 : isCompactLayout() ? 10 : 8,
          pointerEvents: "box-none",
          zIndex: 10,
        }}
      >
        <BaseButton
          testID={testID()}
          accessibilityLabel={accessibilityLabel()}
          accessibilityState={{ busy: spinning() }}
          tooltip={
            !isCompactLayout() && hostState().hostLabel ? (
              <Tooltip
                class="rounded-[10px] border border-border/70 bg-popover px-2 py-1 shadow-md"
                startingClass="opacity-0 transition-none"
                endingClass="opacity-0 duration-100 ease-in"
              >
                <Text class={`${TYPE.secondary} text-popover-foreground`} style={uiTypeStyle("secondary")}>
                  {hostState().hostLabel ?? ""}
                </Text>
              </Tooltip>
            ) : undefined
          }
          disabled={busy()}
          disabledStyle={{ opacity: 1 }}
          onPress={refresh}
          class={`items-center justify-center rounded-full focus-visible:outline-2 focus-visible:outline-ring ${MOTION_CLASS.button} ${
            isCompactLayout() ? "min-h-[44px] py-1" : ""
          }`}
          style={{ pointerEvents: "auto" }}
        >
          {capsuleContent()}
        </BaseButton>
      </View>
    </If>
  );
}
