import {
  GLASS_CLASS,
  glassOverlayStyle,
  glassPopupMacos,
  glassShadow,
  Icon,
  isTouchCompact,
  MOTION_CLASS,
  ProgressRing,
  scaleUiRole,
  TYPE,
  type StatusTone,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { signal, Text, token, View } from "nsh";
import { Button as BaseButton, Popover } from "nsh/base";
import { trSession } from "../state/i18n";
import type { ContextUsageDto } from "../state/types";

function formatCompactCount(value: number): string {
  if (value >= 1_000_000) {
    const m = value / 1_000_000;
    return m >= 10 ? `${Math.round(m)}M` : `${m.toFixed(1).replace(/\.0$/, "")}M`;
  }
  if (value >= 1_000) {
    const k = value / 1_000;
    return k >= 10 ? `${Math.round(k)}K` : `${k.toFixed(1).replace(/\.0$/, "")}K`;
  }
  return String(value);
}

/**
 * Compact circular context-window meter (`ProgressRing`) with rich breakdown popover.
 * Keeps the toolbar quiet (no inline percentage text).
 */
export function ContextMeter(props: {
  usage: () => ContextUsageDto | null;
  host?: HostContext;
}) {
  const open = signal(false);
  const ratio = (): number | null => {
    const u = props.usage();
    if (!u) return null;
    if (u.used != null && u.window != null && u.window > 0) {
      return Math.max(0, Math.min(1, u.used / u.window));
    }
    if (u.percent != null) {
      return Math.max(0, Math.min(1, u.percent / 100));
    }
    return null;
  };
  const ringTone = (): StatusTone => {
    const tone = props.usage()?.tone;
    if (tone === "error") return "error";
    if (tone === "warning") return "warning";
    return "running";
  };
  const percentText = () => {
    const r = ratio();
    return r === null ? null : `${(r * 100).toFixed(1)}%`;
  };
  const percentColorToken = () => {
    const tone = props.usage()?.tone;
    if (tone === "error") return "status-error";
    if (tone === "warning") return "status-warning";
    return "foreground";
  };
  const remaining = () => {
    const u = props.usage();
    if (!u || u.used == null || u.window == null) return null;
    return Math.max(0, u.window - u.used);
  };

  return (
    <If when={Boolean(props.usage())}>
      <Popover
        open={open()}
        onOpenChange={(e) => open.set(e.open)}
        placement="top"
        align="end"
        offset={6}
        popupClass={`w-[252px] rounded-[14px] p-3 ${MOTION_CLASS.menuPopup}`}
        popupStartingClass={MOTION_CLASS.menuStartingUp}
        popupEndingClass={MOTION_CLASS.menuEndingUp}
        popupStyle={glassOverlayStyle("popover")}
        popupMacos={glassPopupMacos()}
        trigger={
          <BaseButton
            testID="session-context-meter"
            accessibilityLabel={trSession("session-context-title", undefined, props.host)}
            class={`items-center justify-center ${GLASS_CLASS.iconQuiet} ${MOTION_CLASS.iconButton} ${
              isTouchCompact() ? "w-[36px] h-[36px]" : "w-[30px] h-[30px]"
            }`}
          >
            <ProgressRing
              ratio={ratio()}
              size={isTouchCompact() ? 18 : 17}
              tone={ringTone()}
            />
          </BaseButton>
        }
      >
        <View class="flex-col gap-2.5">
          <View class="flex-row items-center gap-2 min-w-0">
            <View class="w-[22px] h-[22px] flex-none items-center justify-center rounded-[7px] bg-foreground/6">
              <Icon
                name="circle-gauge"
                size={13}
                tintColor={token(percentColorToken())}
              />
            </View>
            <Text
              class={`${TYPE.bodySmall} font-semibold text-popover-foreground flex-1 min-w-0 truncate`}
              style={scaleUiRole("bodySmall", { numberOfLines: 1 })}
            >
              {trSession("session-context-title", undefined, props.host)}
            </Text>
            <If when={Boolean(percentText())}>
              <View
                class="flex-none rounded-full border-[0.5px] border-glass-edge bg-glass-fill px-2 py-0.5"
                style={{ boxShadow: glassShadow() }}
              >
                <Text
                  class={`${TYPE.secondary} font-semibold`}
                  style={scaleUiRole("secondary", {
                    color: token(percentColorToken()),
                    fontVariant: ["tabular-nums"],
                  })}
                >
                  {percentText() ?? ""}
                </Text>
              </View>
            </If>
          </View>

          <If when={ratio() !== null}>
            <View
              testID="session-context-bar-track"
              class="h-[6px] w-full overflow-hidden rounded-full border-[0.5px] border-border/45 bg-inset p-[1px]"
            >
              <View
                testID="session-context-bar-fill"
                class="h-full rounded-full"
                style={{
                  width: `${Math.round((ratio() ?? 0) * 100)}%`,
                  backgroundColor: token(
                    props.usage()?.tone === "error"
                      ? "status-error"
                      : props.usage()?.tone === "warning"
                        ? "status-warning"
                        : "primary",
                  ),
                }}
              />
            </View>
          </If>

          <If
            when={props.usage()?.used != null && props.usage()?.window != null}
            else={
              <View class="w-full rounded-[9px] border-[0.5px] border-border/45 bg-inset/75 px-2.5 py-2">
                <Text
                  class={`${TYPE.secondary} text-muted-foreground`}
                  style={scaleUiRole("secondary", { fontVariant: ["tabular-nums"] })}
                >
                  {props.usage()?.label ||
                    trSession("session-context-unavailable", undefined, props.host)}
                </Text>
              </View>
            }
          >
            <View
              class="w-full gap-1.5"
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(3, minmax(0, 1fr))",
              }}
            >
              <View
                class="flex-col gap-0.5 rounded-[9px] border-[0.5px] border-glass-edge bg-card/80 px-2 py-1.5"
                style={{ boxShadow: glassShadow() }}
              >
                <Text
                  class={`${TYPE.caption} text-muted-foreground truncate`}
                  style={scaleUiRole("caption", { numberOfLines: 1 })}
                >
                  {trSession("session-context-used-label", undefined, props.host)}
                </Text>
                <Text
                  class={`${TYPE.bodySmall} font-semibold text-popover-foreground`}
                  style={scaleUiRole("bodySmall", { fontVariant: ["tabular-nums"] })}
                >
                  {formatCompactCount(props.usage()?.used ?? 0)}
                </Text>
              </View>
              <View
                class="flex-col gap-0.5 rounded-[9px] border-[0.5px] border-glass-edge bg-card/80 px-2 py-1.5"
                style={{ boxShadow: glassShadow() }}
              >
                <Text
                  class={`${TYPE.caption} text-muted-foreground truncate`}
                  style={scaleUiRole("caption", { numberOfLines: 1 })}
                >
                  {trSession("session-context-window-label", undefined, props.host)}
                </Text>
                <Text
                  class={`${TYPE.bodySmall} font-semibold text-popover-foreground`}
                  style={scaleUiRole("bodySmall", { fontVariant: ["tabular-nums"] })}
                >
                  {formatCompactCount(props.usage()?.window ?? 0)}
                </Text>
              </View>
              <If when={remaining() !== null}>
                <View
                  class="flex-col gap-0.5 rounded-[9px] border-[0.5px] border-glass-edge bg-card/80 px-2 py-1.5"
                  style={{ boxShadow: glassShadow() }}
                >
                  <Text
                    class={`${TYPE.caption} text-muted-foreground truncate`}
                    style={scaleUiRole("caption", { numberOfLines: 1 })}
                  >
                    {trSession("session-context-remaining-label", undefined, props.host)}
                  </Text>
                  <Text
                    class={`${TYPE.bodySmall} font-semibold`}
                    style={scaleUiRole("bodySmall", {
                      color: token(percentColorToken()),
                      fontVariant: ["tabular-nums"],
                    })}
                  >
                    {formatCompactCount(remaining() ?? 0)}
                  </Text>
                </View>
              </If>
            </View>
          </If>
        </View>
      </Popover>
    </If>
  );
}
