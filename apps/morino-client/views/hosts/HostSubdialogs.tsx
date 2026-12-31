import {
  Badge,
  Button,
  Collapsible,
  ColorPicker,
  GLASS_CLASS,
  glassLiftedShadow,
  glassShadow,
  Icon,
  MOTION_CLASS,
  SegmentedControl,
  Spinner,
  StatusDot,
  TYPE,
  unifiedMonoFontStack,
} from "@morino/kit";
import { Clipboard, colorScheme, openUrl, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { isCompactLayout, t } from "@/state";
import { animateDisclosure } from "@/surface/motion";
import {
  computePreviewDedupKey,
  contrastCheckColor,
  HOST_COLOR_PRESETS,
  hostColorPresetHex,
  installModeLabel,
  normalizeHex,
  parsePairingLinkPreview,
  presetKeyFromStoredColor,
  type ClientPairingSnapshot,
  type HostColorPreset,
  type HostTransportEntryStatus,
  type HostTransportsSnapshot,
  type PairingSession,
  type PendingPair,
  type ProfileEntry,
  type RelayProviderKind,
} from "@/hosts/model";

const monoStyle = () => ({ fontFamily: unifiedMonoFontStack() });

function CodeDigitTile(props: {
  digit: string;
  filled?: boolean;
  active?: boolean;
  compact?: boolean;
}) {
  const isFilled = () => props.filled !== false && props.digit.length > 0 && props.digit !== "·";
  const isActive = () => props.active === true;
  const tileClass = () =>
    isActive()
      ? "border-[1.5px] border-primary bg-composer"
      : isFilled()
        ? "border-[0.5px] border-glass-edge bg-composer"
        : "border-[0.5px] border-border/45 bg-card/65";

  return (
    <View
      class={`${props.compact ? "flex-1 h-[54px]" : "w-[46px] h-[58px]"} items-center justify-center rounded-[12px] ${tileClass()}`}
      style={{
        borderCurve: "continuous",
        boxShadow: isActive()
          ? glassLiftedShadow()
          : isFilled()
            ? glassShadow()
            : undefined,
      }}
    >
      <If
        when={isFilled()}
        else={
          <If
            when={isActive()}
            else={<View class="w-1.5 h-1.5 rounded-full bg-muted-foreground/25" />}
          >
            <View class="w-[2px] h-[22px] rounded-full bg-primary" />
          </If>
        }
      >
        <Text
          class="text-[25px] leading-[30px] font-semibold text-foreground"
          style={{ ...monoStyle(), fontVariant: ["tabular-nums"] }}
        >
          {props.digit}
        </Text>
      </If>
    </View>
  );
}

export function PairHostDialogBody(props: {
  session: () => PairingSession | null;
  pending: () => PendingPair | null;
  transports: () => HostTransportsSnapshot | null;
  remainingSecs: () => number;
  totalSecs: () => number;
  error: () => string | null;
  busy: () => boolean;
  onAddRelay: () => void;
  onRegenerate: () => void;
  onCopyLink: () => void;
  onDecide: (requestId: string, approve: boolean) => void;
}) {
  const digits = () => (props.session()?.code ?? "").replace(/[^0-9]/g, "");
  const digitAt = (idx: number) => digits()[idx] ?? "";
  const compact = () => isCompactLayout();
  const progress = () => {
    const total = Math.max(1, props.totalSecs());
    return Math.min(1, Math.max(0, props.remainingSecs() / total));
  };
  const expiringSoon = () => props.remainingSecs() <= 30;
  const directEnabled = () => props.transports()?.direct.enabled !== false;
  const relayChips = () => {
    const fromSession = props.session()?.bootstrapRelays ?? [];
    if (fromSession.length > 0) return fromSession.slice(0, 2);
    return (props.transports()?.transports ?? [])
      .filter((item) => item.enabled && item.provider !== "tailscale" && item.status.state !== "error")
      .sort((a, b) => a.priority - b.priority)
      .slice(0, 2)
      .map((item) => item.label);
  };

  return (
    <View testID="host-pairing-dialog" class="flex-col w-full gap-3.5">
      <View class="flex-row flex-wrap items-center gap-2">
        <If when={directEnabled()}>
          <View class="flex-row items-center gap-1.5 h-[24px] rounded-full border-[0.5px] border-status-done/30 bg-status-done/12 px-2.5">
            <Icon name="wifi" size={12} tintColor={token("status-done")} />
            <Text class={`${TYPE.caption} font-medium text-status-done`}>LAN</Text>
          </View>
        </If>
        <Each of={relayChips()} key={(label) => label}>
          {(label) => (
            <View class="flex-row items-center gap-1.5 h-[24px] rounded-full border-[0.5px] border-primary/25 bg-primary/10 px-2.5">
              <Icon name="cloud" size={12} tintColor={token("primary")} />
              <Text class={`${TYPE.caption} font-medium text-primary`}>{label()}</Text>
            </View>
          )}
        </Each>
        <If when={relayChips().length === 0}>
          <BaseButton
            testID="pair-host-add-relay"
            disabled={props.busy()}
            onPress={props.onAddRelay}
            class={`flex-row items-center gap-1 h-[24px] px-2.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
            style={{ boxShadow: glassShadow() }}
          >
            <Icon name="plus" size={11} tintColor={token("icon-active")} />
            <Text class={`${TYPE.caption} font-medium text-foreground`}>
              {t("navigator-pair-add-relay-hint")}
            </Text>
          </BaseButton>
        </If>
      </View>

      <If when={Boolean(props.error())}>
        <View class="flex-row items-center gap-2 rounded-[12px] border-[0.5px] border-destructive/40 bg-destructive/10 px-3.5 py-2.5">
          <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
          <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{props.error() ?? ""}</Text>
        </View>
      </If>

      <If when={props.pending() !== null}>
        <View
          class="flex-col gap-3 rounded-[15px] border-[0.5px] border-primary/35 bg-primary/10 p-3.5"
          style={{ borderCurve: "continuous" }}
        >
          <View class="flex-row items-start gap-2.5">
            <View class="w-8 h-8 rounded-full bg-primary/16 items-center justify-center flex-none">
              <Icon name="shield" size={15} tintColor={token("primary")} />
            </View>
            <View class="flex-col flex-1 gap-0.5 min-w-0">
              <Text class={`${TYPE.workspace} font-semibold text-foreground`}>
                {t("navigator-pair-pending-title")}
              </Text>
              <Text class={`${TYPE.bodySmall} text-foreground`}>
                {t("navigator-pair-pending-prompt", { device: props.pending()?.deviceName ?? "" })}
              </Text>
              <Text class={`${TYPE.caption} text-muted-foreground`}>
                {t("navigator-pair-verify-code")}
              </Text>
            </View>
          </View>
          <View class="flex-row w-full items-center gap-2">
            <BaseButton
              testID="pair-host-decline"
              disabled={props.busy()}
              onPress={() => {
                const req = props.pending();
                if (req) props.onDecide(req.requestId, false);
              }}
              class={`flex-1 flex-row items-center justify-center ${compact() ? "h-[40px]" : "h-[32px]"} px-3.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
              style={{ boxShadow: glassShadow() }}
            >
              <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                {t("navigator-pair-decline")}
              </Text>
            </BaseButton>
            <BaseButton
              testID="pair-host-allow"
              disabled={props.busy()}
              onPress={() => {
                const req = props.pending();
                if (req) props.onDecide(req.requestId, true);
              }}
              class={`flex-1 flex-row items-center justify-center rounded-full bg-primary hover:opacity-90 ${compact() ? "h-[40px]" : "h-[32px]"} px-3.5 ${MOTION_CLASS.button}`}
              style={{ boxShadow: glassLiftedShadow() }}
            >
              <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
                {t("navigator-pair-allow")}
              </Text>
            </BaseButton>
          </View>
        </View>
      </If>

      <If
        when={props.session() !== null}
        else={
          <If when={props.busy()}>
            <View
              class="flex-row items-center justify-center gap-2.5 rounded-[16px] bg-inset/55 border-[0.5px] border-glass-edge py-7 px-4"
              style={{ borderCurve: "continuous" }}
            >
              <Spinner size={15} tintColor={token("icon")} />
              <Text class={`${TYPE.secondary} text-muted-foreground`}>
                {t("navigator-pair-starting")}
              </Text>
            </View>
          </If>
        }
      >
        <View class="flex-col w-full gap-3.5">
          <View
            class="flex-col w-full rounded-[16px] bg-inset/55 border-[0.5px] border-glass-edge overflow-hidden"
            style={{ borderCurve: "continuous" }}
          >
            <View
              testID="pair-host-code"
              class="flex-row w-full items-center justify-center gap-3 px-4 pt-5 pb-4"
            >
              <View class={`flex-row gap-1.5 ${compact() ? "flex-1" : ""}`}>
                <CodeDigitTile compact={compact()} digit={digitAt(0)} filled={Boolean(digitAt(0))} />
                <CodeDigitTile compact={compact()} digit={digitAt(1)} filled={Boolean(digitAt(1))} />
                <CodeDigitTile compact={compact()} digit={digitAt(2)} filled={Boolean(digitAt(2))} />
              </View>
              <View class="w-2.5 h-[2px] rounded-full bg-muted-foreground/35 flex-none" />
              <View class={`flex-row gap-1.5 ${compact() ? "flex-1" : ""}`}>
                <CodeDigitTile compact={compact()} digit={digitAt(3)} filled={Boolean(digitAt(3))} />
                <CodeDigitTile compact={compact()} digit={digitAt(4)} filled={Boolean(digitAt(4))} />
                <CodeDigitTile compact={compact()} digit={digitAt(5)} filled={Boolean(digitAt(5))} />
              </View>
            </View>
            <View class="h-px mx-4 bg-border/30" />
            <View class="flex-col gap-2 px-4 py-3">
              <View class="flex-row w-full items-center justify-between gap-2">
                <Text class={`${TYPE.caption} text-muted-foreground flex-1`}>
                  {t("navigator-pair-code-hint")}
                </Text>
                <View
                  class={`flex-none rounded-full px-2 py-[1px] ${
                    expiringSoon() ? "bg-status-warning/14" : "bg-foreground/6"
                  }`}
                >
                  <Text
                    class={`${TYPE.caption} font-mono ${
                      expiringSoon() ? "text-status-warning" : "text-muted-foreground"
                    }`}
                    style={{ ...monoStyle(), fontVariant: ["tabular-nums"] }}
                  >
                    {`${props.remainingSecs()}s`}
                  </Text>
                </View>
              </View>
              <View class="w-full h-[3px] rounded-full bg-foreground/10 overflow-hidden">
                <View
                  class="h-full rounded-full transition duration-300 ease-out motion-reduce:transition-none"
                  style={{
                    width: `${Math.round(progress() * 100)}%`,
                    backgroundColor: token(expiringSoon() ? "status-warning" : "primary"),
                  }}
                />
              </View>
            </View>
          </View>

          <View class="flex-row w-full items-center gap-2.5 pt-1">
            <BaseButton
              testID="pair-host-regenerate"
              disabled={props.busy()}
              onPress={props.onRegenerate}
              class={`flex-1 flex-row items-center justify-center gap-1.5 ${compact() ? "h-[44px]" : "h-[36px]"} px-4 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
              style={{ boxShadow: glassShadow() }}
            >
              <Icon name="refresh-cw" size={13} tintColor={token("icon-active")} />
              <Text class={`${compact() ? TYPE.mobileUi : TYPE.secondary} font-medium text-foreground`}>
                {t("navigator-pair-new-code")}
              </Text>
            </BaseButton>
            <BaseButton
              testID="pair-host-copy-link"
              disabled={props.busy()}
              onPress={props.onCopyLink}
              class={`flex-1 flex-row items-center justify-center gap-1.5 rounded-full bg-primary hover:opacity-90 ${compact() ? "h-[44px]" : "h-[36px]"} px-4 ${MOTION_CLASS.button}`}
              style={{ boxShadow: glassLiftedShadow() }}
            >
              <Icon name="copy" size={13} tintColor={token("primary-foreground")} />
              <Text class={`${compact() ? TYPE.mobileUi : TYPE.secondary} font-medium text-primary-foreground`}>
                {t("navigator-pair-copy-link")}
              </Text>
            </BaseButton>
          </View>
        </View>
      </If>
    </View>
  );
}

export function PairClientDialogBody(props: {
  state: () => ClientPairingSnapshot;
  deviceName: () => string;
  setDeviceName: (v: string) => void;
  onSubmitCode: (pin: string, code: string) => void;
  onSubmitLink: (uri: string, remoteAddress: string) => void;
  onCancel: () => void;
}) {
  const tab = signal<0 | 1>(0);
  const selectedPin = signal<string | null>(null);
  const code = signal("");
  const codeFocused = signal(false);
  const link = signal("");
  const remoteAddress = signal("");
  const advancedOpen = signal(false);
  const compact = () => isCompactLayout();
  const waiting = () => props.state().waitingHost !== null;
  const activeHost = () => {
    const hosts = props.state().hosts;
    const pin = selectedPin();
    return hosts.find((h) => h.pin === pin) ?? null;
  };
  const linkPreview = () => parsePairingLinkPreview(link());
  const pasteFromClipboard = async () => {
    try {
      const text = await Clipboard.readText();
      if (text && text.trim().length > 0) {
        link.set(text.trim());
      }
    } catch {
      // Ignore permission denial or empty clipboard.
    }
  };
  const submitActiveCode = () => {
    const host = activeHost();
    if (host && code().length === 6 && !waiting()) {
      props.onSubmitCode(host.pin, code());
    }
  };

  return (
    <View testID="host-pair-client-dialog" class="flex-col w-full gap-3.5">
      <If when={Boolean(props.state().error)}>
        <View class="flex-row items-center gap-2 rounded-[12px] border-[0.5px] border-destructive/40 bg-destructive/10 px-3.5 py-2.5">
          <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
          <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{props.state().error ?? ""}</Text>
        </View>
      </If>

      <If when={waiting()}>
        <View
          class="flex-row items-center gap-2.5 rounded-[14px] border-[0.5px] border-primary/35 bg-primary/10 px-3.5 py-3"
          style={{ borderCurve: "continuous" }}
        >
          <Spinner size={14} tintColor={token("primary")} />
          <Text class={`${TYPE.workspaceMetadata} text-foreground flex-1`}>
            {t("navigator-pair-waiting-approval", { host: props.state().waitingHost ?? "" })}
          </Text>
        </View>
      </If>

      <SegmentedControl
        items={[
          {
            value: "nearby",
            label: t("navigator-pair-nearby-hosts"),
            icon: "wifi",
            testID: "pair-client-tab-nearby",
          },
          {
            value: "link",
            label: t("navigator-pair-link-heading"),
            icon: "link",
            testID: "pair-client-tab-link",
          },
        ]}
        value={() => (tab() === 0 ? "nearby" : "link")}
        disabled={waiting}
        onChange={(next) => {
          animateDisclosure();
          tab.set(next === "nearby" ? 0 : 1);
          if (next === "nearby") selectedPin.set(null);
        }}
      />

      {/* Nearby tab */}
      <If when={tab() === 0}>
        <If
          when={activeHost() !== null}
          else={
            <View class="flex-col gap-2.5">
              <If when={props.state().permissionState === "waiting"}>
                <View
                  class="rounded-[16px] bg-card border-[0.5px] border-glass-edge px-4 py-7 flex-row items-center justify-center gap-2.5"
                  style={{ borderCurve: "continuous" }}
                >
                  <Spinner size={14} tintColor={token("primary")} />
                  <Text class={`${TYPE.secondary} text-muted-foreground`}>
                    {t("navigator-pair-perm-waiting")}
                  </Text>
                </View>
              </If>

              <If when={props.state().permissionState === "denied"}>
                <View
                  class="rounded-[16px] border-[0.5px] border-status-warning/40 bg-status-warning/10 px-4 py-3.5 flex-row items-start gap-3"
                  style={{ borderCurve: "continuous" }}
                >
                  <View class="w-8 h-8 rounded-full bg-status-warning/16 items-center justify-center flex-none">
                    <Icon name="alert-circle" size={15} tintColor={token("status-warning")} />
                  </View>
                  <View class="flex-col flex-1 gap-0.5 min-w-0">
                    <Text class={`${TYPE.workspace} font-semibold text-foreground`}>
                      {t("navigator-pair-perm-denied-title")}
                    </Text>
                    <Text class={`${TYPE.caption} text-muted-foreground`}>
                      {t("navigator-pair-perm-denied-body")}
                    </Text>
                  </View>
                </View>
              </If>

              <If when={props.state().permissionState === "granted"}>
                <View class="flex-row items-center gap-2 px-1">
                  <StatusDot tone="done" size={7} />
                  <Text class={`${TYPE.caption} text-muted-foreground`}>
                    {t("navigator-pair-listening-hint")}
                  </Text>
                </View>
                <If
                  when={props.state().hosts.length > 0}
                  else={
                    <View
                      class="rounded-[16px] bg-card border-[0.5px] border-glass-edge px-5 py-7 items-center gap-2.5"
                      style={{ borderCurve: "continuous" }}
                    >
                      <View class="w-11 h-11 rounded-full bg-inset/80 items-center justify-center">
                        <Icon name="wifi" size={18} tintColor={token("icon")} />
                      </View>
                      <Text class={`${TYPE.secondary} text-muted-foreground text-center`}>
                        {t("navigator-pair-no-nearby-hosts")}
                      </Text>
                    </View>
                  }
                >
                  <View
                    class="flex-col rounded-[16px] bg-card border-[0.5px] border-glass-edge overflow-hidden"
                    style={{ borderCurve: "continuous" }}
                  >
                    <Each of={props.state().hosts} key={(host) => host.pin}>
                      {(host, index) => (
                        <View class="flex-col w-full">
                          <If when={index() > 0}>
                            <View class="h-px w-full bg-border/35" />
                          </If>
                          <If
                            when={host().pairingActive}
                            else={
                              <View class={`flex-row items-center gap-3 px-3.5 py-3 ${compact() ? "min-h-[58px]" : ""} opacity-60`}>
                                <View class="w-9 h-9 rounded-[10px] bg-inset/80 items-center justify-center flex-none">
                                  <Icon name="server" size={16} tintColor={token("muted-foreground")} />
                                </View>
                                <View class="flex-col flex-1 min-w-0 gap-0.5">
                                  <Text class={`${compact() ? TYPE.mobileUi : TYPE.workspace} font-medium text-foreground`} style={{ numberOfLines: 1 }}>
                                    {host().hostName}
                                  </Text>
                                  <Text class={`${TYPE.caption} text-muted-foreground`} style={{ numberOfLines: 1 }}>
                                    {`${host().endpoints[0] ?? ""}:${host().port} · ${t("navigator-pair-open-on-host")}`}
                                  </Text>
                                </View>
                              </View>
                            }
                          >
                            <BaseButton
                              disabled={waiting()}
                              onPress={() => { selectedPin.set(host().pin); code.set(""); }}
                              class={`flex-row items-center gap-3 px-3.5 py-3 ${compact() ? "min-h-[58px]" : ""} hover:bg-foreground/5 ${MOTION_CLASS.row}`}
                            >
                              <View class="w-9 h-9 rounded-[10px] bg-primary/12 border-[0.5px] border-primary/20 items-center justify-center flex-none">
                                <Icon name="server" size={16} tintColor={token("primary")} />
                              </View>
                              <View class="flex-col flex-1 min-w-0 gap-0.5">
                                <View class="flex-row items-center gap-1.5">
                                  <Text class={`${compact() ? TYPE.mobileUi : TYPE.workspace} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
                                    {host().hostName}
                                  </Text>
                                  <Badge label="Ready" tone="done" />
                                </View>
                                <Text class={`${TYPE.caption} font-mono text-muted-foreground`} style={{ ...monoStyle(), numberOfLines: 1 }}>
                                  {`${host().endpoints[0] ?? ""}:${host().port}`}
                                </Text>
                              </View>
                              <Icon name="chevron-right" size={14} tintColor={token("icon")} />
                            </BaseButton>
                          </If>
                        </View>
                      )}
                    </Each>
                  </View>
                </If>
              </If>
              <View class={`flex-row pt-1 ${compact() ? "w-full" : "justify-end"}`}>
                <BaseButton
                  onPress={props.onCancel}
                  class={`${compact() ? "flex-1 h-[44px]" : "h-[34px] px-4"} flex-row items-center justify-center ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
                  style={{ boxShadow: glassShadow() }}
                >
                  <Text class={`${compact() ? TYPE.mobileUi : TYPE.secondary} font-medium text-foreground`}>
                    {t("notice-dismiss")}
                  </Text>
                </BaseButton>
              </View>
            </View>
          }
        >
          <View class="flex-col gap-3.5">
            <View
              class="flex-row items-center gap-3 rounded-[16px] bg-card border-[0.5px] border-glass-edge px-3.5 py-3"
              style={{ borderCurve: "continuous" }}
            >
              <View class="w-10 h-10 rounded-[11px] bg-primary/12 border-[0.5px] border-primary/20 items-center justify-center flex-none">
                <Icon name="server" size={17} tintColor={token("primary")} />
              </View>
              <View class="flex-col flex-1 min-w-0 gap-0.5">
                <Text class={`${compact() ? TYPE.mobileUi : TYPE.workspace} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
                  {activeHost()?.hostName ?? ""}
                </Text>
                <Text class={`${TYPE.caption} font-mono text-muted-foreground`} style={{ ...monoStyle(), numberOfLines: 1 }}>
                  {`${activeHost()?.endpoints[0] ?? ""}:${activeHost()?.port ?? 47879}`}
                </Text>
              </View>
              <BaseButton
                onPress={() => selectedPin.set(null)}
                class={`${compact() ? "h-9 px-3.5" : "h-8 px-3"} items-center justify-center ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
                style={{ boxShadow: glassShadow() }}
              >
                <Text class={`${TYPE.caption} font-medium text-foreground`}>
                  {t("navigator-pair-change-host")}
                </Text>
              </BaseButton>
            </View>

            <View
              class="flex-col gap-3 rounded-[16px] bg-inset/55 border-[0.5px] border-glass-edge p-4"
              style={{ borderCurve: "continuous" }}
            >
              <View class="flex-row items-center justify-between gap-2">
                <Text class={`${TYPE.secondary} font-medium text-muted-foreground`}>
                  {t("navigator-pair-six-digit-code")}
                </Text>
                <View class="flex-row items-center gap-1">
                  <If when={code().length === 6}>
                    <Icon name="circle-check" size={13} tintColor={token("status-done")} />
                  </If>
                  <Text
                    class={`${TYPE.caption} font-mono ${code().length === 6 ? "text-status-done" : "text-muted-foreground"}`}
                    style={{ ...monoStyle(), fontVariant: ["tabular-nums"] }}
                  >
                    {`${code().length}/6`}
                  </Text>
                </View>
              </View>

              <View class="relative flex-row w-full items-center justify-center gap-2.5">
                <View
                  class="flex-row w-full items-center justify-center gap-2.5"
                  style={{ pointerEvents: "none" }}
                >
                  <View class={`flex-row gap-1.5 ${compact() ? "flex-1" : ""}`}>
                    <CodeDigitTile
                      compact={compact()}
                      digit={code()[0] ?? ""}
                      filled={Boolean(code()[0])}
                      active={codeFocused() && !waiting() && code().length < 6 && Math.min(code().length, 5) === 0}
                    />
                    <CodeDigitTile
                      compact={compact()}
                      digit={code()[1] ?? ""}
                      filled={Boolean(code()[1])}
                      active={codeFocused() && !waiting() && code().length < 6 && Math.min(code().length, 5) === 1}
                    />
                    <CodeDigitTile
                      compact={compact()}
                      digit={code()[2] ?? ""}
                      filled={Boolean(code()[2])}
                      active={codeFocused() && !waiting() && code().length < 6 && Math.min(code().length, 5) === 2}
                    />
                  </View>
                  <View class="w-2.5 h-[2px] rounded-full bg-muted-foreground/35 flex-none" />
                  <View class={`flex-row gap-1.5 ${compact() ? "flex-1" : ""}`}>
                    <CodeDigitTile
                      compact={compact()}
                      digit={code()[3] ?? ""}
                      filled={Boolean(code()[3])}
                      active={codeFocused() && !waiting() && code().length < 6 && Math.min(code().length, 5) === 3}
                    />
                    <CodeDigitTile
                      compact={compact()}
                      digit={code()[4] ?? ""}
                      filled={Boolean(code()[4])}
                      active={codeFocused() && !waiting() && code().length < 6 && Math.min(code().length, 5) === 4}
                    />
                    <CodeDigitTile
                      compact={compact()}
                      digit={code()[5] ?? ""}
                      filled={Boolean(code()[5])}
                      active={codeFocused() && !waiting() && code().length < 6 && Math.min(code().length, 5) === 5}
                    />
                  </View>
                </View>
                <Input
                  testID="pair-client-code-input"
                  accessibilityLabel={t("navigator-pair-six-digit-code")}
                  value={code()}
                  disabled={waiting()}
                  keyboardType="number-pad"
                  returnKeyType="done"
                  autoComplete="one-time-code"
                  autoCorrect={false}
                  autoCapitalize="none"
                  caret={false}
                  onFocus={() => codeFocused.set(true)}
                  onBlur={() => codeFocused.set(false)}
                  onChange={({ value }) => code.set(value.replace(/[^0-9]/g, "").slice(0, 6))}
                  onSubmit={submitActiveCode}
                  class="absolute inset-0 w-full h-full"
                  style={{ opacity: 0.01 }}
                />
              </View>
            </View>

            <View
              class={`flex-row items-center gap-3 rounded-[16px] bg-card border-[0.5px] border-glass-edge px-3.5 ${
                compact() ? "min-h-[50px] py-2" : "min-h-[44px] py-1.5"
              }`}
              style={{ borderCurve: "continuous" }}
            >
              <Icon name="user" size={14} tintColor={token("icon")} />
              <Text class={`${compact() ? TYPE.mobileUi : TYPE.secondary} font-medium text-foreground flex-none`}>
                {t("navigator-pair-this-device-name")}
              </Text>
              <Input
                value={props.deviceName()}
                disabled={waiting()}
                placeholder="MacBook Pro"
                onChange={({ value }) => props.setDeviceName(value)}
                class="flex-1 min-w-0 h-9 px-2 text-right text-foreground bg-transparent"
              />
            </View>

            <View class="flex-row w-full items-center gap-2.5 pt-2">
              <BaseButton
                testID="pair-client-cancel"
                onPress={props.onCancel}
                class={`flex-1 flex-row items-center justify-center ${compact() ? "h-[46px]" : "h-[36px]"} px-4 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
                style={{ boxShadow: glassShadow() }}
              >
                <Text class={`${compact() ? TYPE.mobileUi : TYPE.secondary} font-medium text-foreground`}>
                  {t("common-cancel")}
                </Text>
              </BaseButton>
              <BaseButton
                testID="pair-client-submit"
                disabled={waiting() || code().length !== 6}
                onPress={submitActiveCode}
                class={`flex-1 flex-row items-center justify-center gap-1.5 rounded-full bg-primary ${
                  waiting() || code().length !== 6 ? "opacity-45" : "hover:opacity-90"
                } ${compact() ? "h-[46px]" : "h-[36px]"} px-4 ${MOTION_CLASS.button}`}
                style={{ boxShadow: glassLiftedShadow() }}
              >
                <Text class={`${compact() ? TYPE.mobileUi : TYPE.secondary} font-medium text-primary-foreground`}>
                  {t("navigator-pair-submit")}
                </Text>
              </BaseButton>
            </View>
          </View>
        </If>
      </If>

      {/* Link tab (prettified card + paste + live preview + collapsible custom address) */}
      <If when={tab() === 1}>
        <View class="flex-col gap-3.5">
          <View
            class="flex-col gap-2.5 rounded-[16px] bg-card border-[0.5px] border-glass-edge p-3.5"
            style={{ borderCurve: "continuous" }}
          >
            <View class="flex-row items-center gap-2">
              <Icon name="link" size={13} tintColor={token("icon")} />
              <Text class={`${TYPE.secondary} font-medium text-foreground flex-1`}>
                {t("navigator-pair-link-heading")}
              </Text>
              <BaseButton
                disabled={waiting()}
                onPress={() => void pasteFromClipboard()}
                class={`flex-row items-center gap-1 h-7 px-2.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
                style={{ boxShadow: glassShadow() }}
              >
                <Icon name="copy" size={11} tintColor={token("icon-active")} />
                <Text class={`${TYPE.caption} font-medium text-foreground`}>
                  {t("navigator-pair-paste")}
                </Text>
              </BaseButton>
            </View>
            <Input
              testID="pair-client-link-input"
              value={link()}
              disabled={waiting()}
              placeholder="morino-pair://v1?..."
              onChange={({ value }) => link.set(value)}
              onSubmit={() => {
                if (!waiting() && link().trim().length > 0) {
                  props.onSubmitLink(link(), remoteAddress());
                }
              }}
              class={`w-full rounded-[11px] border border-input bg-composer px-3 font-mono ${TYPE.small} text-foreground placeholder:text-muted-foreground ${compact() ? "h-11" : "h-9"}`}
              style={{ ...monoStyle(), placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
            />
            <If when={linkPreview() !== null}>
              <View class="flex-row items-center gap-1.5 pt-0.5">
                <Icon
                  name={linkPreview()?.valid ? "circle-check" : "alert-circle"}
                  size={13}
                  tintColor={token(linkPreview()?.valid ? "status-done" : "destructive")}
                />
                <Text class={`${TYPE.caption} ${linkPreview()?.valid ? "text-status-done" : "text-destructive"}`}>
                  {linkPreview()?.valid
                    ? (linkPreview() as { valid: true; hostName: string | null }).hostName || t("navigator-pair-link-recognized")
                    : t("navigator-pair-link-invalid")}
                </Text>
              </View>
            </If>
          </View>

          <View
            class="flex-col rounded-[16px] bg-card border-[0.5px] border-glass-edge overflow-hidden"
            style={{ borderCurve: "continuous" }}
          >
            <View class={`flex-row items-center gap-3 px-3.5 ${compact() ? "min-h-[50px] py-2" : "min-h-[44px] py-1.5"}`}>
              <Icon name="user" size={14} tintColor={token("icon")} />
              <Text class={`${compact() ? TYPE.mobileUi : TYPE.secondary} font-medium text-foreground flex-none`}>
                {t("navigator-pair-this-device-name")}
              </Text>
              <Input
                value={props.deviceName()}
                disabled={waiting()}
                placeholder="MacBook Pro"
                onChange={({ value }) => props.setDeviceName(value)}
                class="flex-1 min-w-0 h-9 px-2 text-right text-foreground bg-transparent"
              />
            </View>
            <View class="h-px w-full bg-border/35" />
            <Collapsible
              open={advancedOpen()}
              content={
                <View class="px-3.5 pb-3.5 pt-1">
                  <Input
                    value={remoteAddress()}
                    disabled={waiting()}
                    placeholder="host.example.com:47879"
                    onChange={({ value }) => remoteAddress.set(value)}
                    class={`w-full rounded-[11px] border border-input bg-composer px-3 font-mono ${TYPE.small} text-foreground placeholder:text-muted-foreground ${compact() ? "h-11" : "h-9"}`}
                    style={{ ...monoStyle(), placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
                  />
                </View>
              }
            >
              <BaseButton
                disabled={waiting()}
                onPress={() => advancedOpen.set(!advancedOpen())}
                class={`flex-row w-full items-center gap-3 px-3.5 ${compact() ? "min-h-[50px]" : "min-h-[44px]"} hover:bg-foreground/5`}
              >
                <Icon name="globe" size={14} tintColor={token("icon")} />
                <Text class={`${compact() ? TYPE.mobileUi : TYPE.secondary} font-medium text-foreground flex-1`}>
                  {t("navigator-pair-custom-address")}
                </Text>
                <Text class={`${TYPE.caption} text-muted-foreground`} style={{ numberOfLines: 1 }}>
                  {remoteAddress().trim() || "Optional"}
                </Text>
                <View
                  class={MOTION_CLASS.chevron}
                  style={{ transform: [{ rotate: advancedOpen() ? "90deg" : "0deg" }] }}
                >
                  <Icon name="chevron-right" size={13} tintColor={token("icon")} />
                </View>
              </BaseButton>
            </Collapsible>
          </View>

          <View class="flex-row w-full items-center gap-2.5 pt-2">
            <BaseButton
              onPress={props.onCancel}
              class={`flex-1 flex-row items-center justify-center ${compact() ? "h-[46px]" : "h-[36px]"} px-4 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
              style={{ boxShadow: glassShadow() }}
            >
              <Text class={`${compact() ? TYPE.mobileUi : TYPE.secondary} font-medium text-foreground`}>
                {t("common-cancel")}
              </Text>
            </BaseButton>
            <BaseButton
              disabled={waiting() || link().trim().length === 0}
              onPress={() => props.onSubmitLink(link(), remoteAddress())}
              class={`flex-1 flex-row items-center justify-center gap-1.5 rounded-full bg-primary ${
                waiting() || link().trim().length === 0 ? "opacity-45" : "hover:opacity-90"
              } ${compact() ? "h-[46px]" : "h-[36px]"} px-4 ${MOTION_CLASS.button}`}
              style={{ boxShadow: glassLiftedShadow() }}
            >
              <Text class={`${compact() ? TYPE.mobileUi : TYPE.secondary} font-medium text-primary-foreground`}>
                {t("navigator-pair-connect")}
              </Text>
            </BaseButton>
          </View>
        </View>
      </If>
    </View>
  );
}

export function AddTransportDialogBody(props: {
  existing: () => HostTransportEntryStatus[];
  busy: () => boolean;
  error: () => string | null;
  onSubmit: (payload: {
    label: string;
    config:
      | { kind: "morino_relay"; url: string; public_url?: string; secret?: string; allow_p2p: boolean }
      | { kind: "tailscale"; hostname: string; tailnet_id?: string };
  }) => void;
  onCancel: () => void;
}) {
  const provider = signal<RelayProviderKind>("morino_relay");
  const label = signal("");
  const url = signal("");
  const publicUrl = signal("");
  const secret = signal("");
  const allowP2p = signal(true);
  const hostname = signal("");
  const tailnet = signal("");

  const preview = () => {
    const key = computePreviewDedupKey({
      provider: provider(),
      url: url(),
      publicUrl: publicUrl(),
      hostname: hostname(),
      tailnet: tailnet(),
    });
    if (!key) return null;
    const hit = props.existing().find((item) => {
      if (provider() === "tailscale") {
        return item.provider === "tailscale" && item.hostname?.toLowerCase() === hostname().trim().toLowerCase();
      }
      const normA = (item.publicUrl || item.url || "").trim().toLowerCase().replace(/\/+$/, "");
      const normB = (publicUrl() || url()).trim().toLowerCase().replace(/\/+$/, "");
      return item.provider === "morino_relay" && normA.length > 0 && normA === normB;
    });
    return { key, hit: hit ?? null };
  };

  const canSubmit = () => {
    if (props.busy()) return false;
    if (provider() === "morino_relay") {
      return url().trim().length > 0 && secret().trim().length > 0;
    }
    return hostname().trim().length > 0;
  };

  return (
    <View testID="host-add-transport-dialog" class="flex-col w-full gap-3">
      <If when={Boolean(props.error())}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
          <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
          <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{props.error() ?? ""}</Text>
        </View>
      </If>

      <View
        class={`flex-row w-full p-[3px] gap-[2px] ${GLASS_CLASS.track}`}
        style={{ boxShadow: glassShadow() }}
      >
        <BaseButton
          disabled={props.busy()}
          onPress={() => { animateDisclosure(); provider.set("morino_relay"); }}
          class={`flex-1 flex-row items-center justify-center gap-1.5 rounded-full ${isCompactLayout() ? "h-9" : "h-7"} ${MOTION_CLASS.button} ${provider() === "morino_relay" ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"}`}
          style={{ boxShadow: provider() === "morino_relay" ? glassLiftedShadow() : undefined }}
        >
          <Icon name="cloud" size={12} tintColor={token(provider() === "morino_relay" ? "primary" : "icon")} />
          <Text class={`${TYPE.secondary} ${provider() === "morino_relay" ? "font-medium text-foreground" : "text-muted-foreground"}`}>
            Morino Relay
          </Text>
        </BaseButton>
        <BaseButton
          disabled={props.busy()}
          onPress={() => { animateDisclosure(); provider.set("tailscale"); }}
          class={`flex-1 flex-row items-center justify-center gap-1.5 rounded-full ${isCompactLayout() ? "h-9" : "h-7"} ${MOTION_CLASS.button} ${provider() === "tailscale" ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"}`}
          style={{ boxShadow: provider() === "tailscale" ? glassLiftedShadow() : undefined }}
        >
          <Icon name="tailscale" size={12} tintColor={token(provider() === "tailscale" ? "primary" : "icon")} />
          <Text class={`${TYPE.secondary} ${provider() === "tailscale" ? "font-medium text-foreground" : "text-muted-foreground"}`}>
            Tailscale
          </Text>
        </BaseButton>
      </View>

      <View class="flex-col gap-1">
        <Text class={`${TYPE.secondary} font-medium text-foreground`}>{t("navigator-host-name")}</Text>
        <Input
          value={label()}
          disabled={props.busy()}
          placeholder={provider() === "tailscale" ? "Tailscale" : "Relay"}
          onChange={({ value }) => label.set(value)}
          class={`rounded-[10px] border border-input bg-composer px-3 text-foreground ${isCompactLayout() ? "h-11" : "h-9"}`}
        />
      </View>

      <If
        when={provider() === "morino_relay"}
        else={
          <View class="flex-col gap-3">
            <View class="flex-col gap-1">
              <Text class={`${TYPE.secondary} font-medium text-foreground`}>Hostname</Text>
              <Input
                value={hostname()}
                disabled={props.busy()}
                placeholder="mac-studio"
                onChange={({ value }) => hostname.set(value)}
                class={`rounded-[10px] border border-input bg-composer px-3 font-mono text-foreground ${isCompactLayout() ? "h-11" : "h-9"}`}
                style={monoStyle()}
              />
            </View>
            <View class="flex-col gap-1">
              <Text class={`${TYPE.secondary} font-medium text-foreground`}>Tailnet</Text>
              <Input
                value={tailnet()}
                disabled={props.busy()}
                placeholder="example.ts.net"
                onChange={({ value }) => tailnet.set(value)}
                class={`rounded-[10px] border border-input bg-composer px-3 font-mono text-foreground ${isCompactLayout() ? "h-11" : "h-9"}`}
                style={monoStyle()}
              />
            </View>
          </View>
        }
      >
        <View class="flex-col gap-2.5">
          <View class="flex-col gap-1">
            <Text class={`${TYPE.secondary} font-medium text-foreground`}>URL</Text>
            <Input
              value={url()}
              disabled={props.busy()}
              placeholder="https://relay.example.com"
              onChange={({ value }) => url.set(value)}
              class={`rounded-[10px] border border-input bg-composer px-3 font-mono text-foreground ${isCompactLayout() ? "h-11" : "h-9"}`}
              style={monoStyle()}
            />
          </View>
          <View class="flex-col gap-1">
            <Text class={`${TYPE.secondary} font-medium text-foreground`}>
              {t("navigator-transport-public-url")}
            </Text>
            <Input
              value={publicUrl()}
              disabled={props.busy()}
              placeholder={t("navigator-transport-public-url-placeholder")}
              onChange={({ value }) => publicUrl.set(value)}
              class={`rounded-[10px] border border-input bg-composer px-3 font-mono text-foreground ${isCompactLayout() ? "h-11" : "h-9"}`}
              style={monoStyle()}
            />
          </View>
          <View class="flex-col gap-1">
            <Text class={`${TYPE.secondary} font-medium text-foreground`}>Secret</Text>
            <Input
              value={secret()}
              masked
              disabled={props.busy()}
              placeholder={t("navigator-transport-relay-secret-placeholder")}
              onChange={({ value }) => secret.set(value)}
              class={`rounded-[10px] border border-input bg-composer px-3 font-mono text-foreground ${isCompactLayout() ? "h-11" : "h-9"}`}
              style={monoStyle()}
            />
          </View>
          <View
            class={`flex-row w-full p-[3px] gap-[2px] ${GLASS_CLASS.track}`}
            style={{ boxShadow: glassShadow() }}
          >
            <BaseButton
              onPress={() => allowP2p.set(true)}
              class={`flex-1 items-center justify-center rounded-full h-7 ${MOTION_CLASS.button} ${allowP2p() ? GLASS_CLASS.liftedPill : ""}`}
            >
              <Text class={`${TYPE.caption} ${allowP2p() ? "font-medium text-foreground" : "text-muted-foreground"}`}>
                {t("navigator-transport-mode-p2p-relay")}
              </Text>
            </BaseButton>
            <BaseButton
              onPress={() => allowP2p.set(false)}
              class={`flex-1 items-center justify-center rounded-full h-7 ${MOTION_CLASS.button} ${!allowP2p() ? GLASS_CLASS.liftedPill : ""}`}
            >
              <Text class={`${TYPE.caption} ${!allowP2p() ? "font-medium text-foreground" : "text-muted-foreground"}`}>
                {t("navigator-transport-mode-relay-only")}
              </Text>
            </BaseButton>
          </View>
        </View>
      </If>

      <If when={preview() !== null}>
        <Text class={`${TYPE.caption} font-mono ${preview()?.hit ? "text-status-done" : "text-muted-foreground"}`} style={monoStyle()}>
          {preview()?.hit
            ? t("navigator-transport-dedup-reuse", {
                name: preview()?.hit?.label ?? "",
                id: preview()?.key ?? "",
              })
            : t("navigator-transport-dedup-new", { id: preview()?.key ?? "" })}
        </Text>
      </If>

      <View class="flex-row justify-end gap-2 pt-1">
        <Button variant="secondary" size="sm" label={t("common-cancel")} onPress={props.onCancel} />
        <Button
          testID="host-add-transport-submit"
          variant="primary"
          size="sm"
          disabled={!canSubmit()}
          loading={props.busy()}
          label={props.busy() ? t("navigator-transport-adding") : t("navigator-transport-add-confirm")}
          onPress={() => {
            if (!canSubmit()) return;
            const resolvedLabel =
              label().trim() || (provider() === "tailscale" ? hostname().trim() : url().trim());
            if (provider() === "morino_relay") {
              props.onSubmit({
                label: resolvedLabel,
                config: {
                  kind: "morino_relay",
                  url: url().trim(),
                  public_url: publicUrl().trim() || undefined,
                  secret: secret().trim() || undefined,
                  allow_p2p: allowP2p(),
                },
              });
            } else {
              props.onSubmit({
                label: resolvedLabel,
                config: {
                  kind: "tailscale",
                  hostname: hostname().trim(),
                  tailnet_id: tailnet().trim() || undefined,
                },
              });
            }
          }}
        />
      </View>
    </View>
  );
}

export function EditProfileDialogBody(props: {
  initialName: string;
  initialColor: string | null;
  canEditName: boolean;
  busy: () => boolean;
  error: () => string | null;
  onSave: (name: string, color: string) => void;
  onCancel: () => void;
}) {
  const initialPreset = presetKeyFromStoredColor(props.initialColor);
  const initialHex = normalizeHex(props.initialColor);
  const name = signal(props.initialName);
  const selectedPreset = signal<HostColorPreset["key"] | null>(
    initialPreset ?? (initialHex ? null : "blue"),
  );
  const customHex = signal<string>(
    initialHex ?? hostColorPresetHex(initialPreset ?? "blue", colorScheme() === "dark"),
  );
  const pickerOpen = signal(initialPreset === null && initialHex !== null);

  const resolvedColorValue = () => {
    const preset = selectedPreset();
    return preset ? `preset:${preset}` : (normalizeHex(customHex()) ?? "#32649c");
  };

  return (
    <View testID="host-edit-dialog" class="flex-col w-full gap-3">
      <If when={Boolean(props.error())}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
          <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
          <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{props.error() ?? ""}</Text>
        </View>
      </If>
      <View class="flex-col gap-1">
        <Text class={`${TYPE.secondary} font-medium text-foreground`}>{t("navigator-host-name")}</Text>
        <Input
          testID="host-form-name"
          value={name()}
          disabled={props.busy() || !props.canEditName}
          onChange={({ value }) => name.set(value)}
          class={`rounded-[10px] border border-input bg-composer px-3 ${isCompactLayout() ? "h-11" : "h-9"} ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
          style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
        />
      </View>

      {/* Host color swatches + custom HSB/Hex ColorPicker */}
      <View class="flex-col gap-2">
        <Text class={`${TYPE.secondary} font-medium text-foreground`}>{t("navigator-host-color")}</Text>
        <View class="flex-row flex-wrap items-center gap-2">
          <Each of={HOST_COLOR_PRESETS as unknown as HostColorPreset[]} key={(preset) => preset.key}>
            {(preset) => {
              const isSelected = () => selectedPreset() === preset().key;
              const hex = () => hostColorPresetHex(preset().key, colorScheme() === "dark");
              return (
                <BaseButton
                  testID={`host-color-preset-${preset().key}`}
                  accessibilityLabel={t(preset().labelKey)}
                  onPress={() => {
                    selectedPreset.set(preset().key);
                    customHex.set(hex());
                    pickerOpen.set(false);
                  }}
                  class="w-[26px] h-[26px] rounded-full items-center justify-center border border-border/50"
                  style={{ backgroundColor: hex() }}
                >
                  <If when={isSelected()}>
                    <Icon name="check" size={13} tintColor={contrastCheckColor(hex())} />
                  </If>
                </BaseButton>
              );
            }}
          </Each>
          <BaseButton
            testID="host-color-custom-trigger"
            accessibilityLabel={t("navigator-host-color-custom")}
            onPress={() => {
              const nextOpen = !pickerOpen();
              pickerOpen.set(nextOpen);
              if (nextOpen && selectedPreset() !== null) {
                const hex = hostColorPresetHex(selectedPreset()!, colorScheme() === "dark");
                customHex.set(hex);
              }
            }}
            class="w-[26px] h-[26px] rounded-full items-center justify-center border border-border/70 bg-inset"
            style={
              selectedPreset() === null
                ? { backgroundColor: customHex() }
                : undefined
            }
          >
            <If
              when={selectedPreset() === null}
              else={<Icon name="palette" size={13} tintColor={token("icon-active")} />}
            >
              <Icon name="check" size={13} tintColor={contrastCheckColor(customHex())} />
            </If>
          </BaseButton>
        </View>
        <If when={pickerOpen()}>
          <View testID="host-color-picker" class="rounded-[12px] border border-border/55 bg-inset/60 p-3">
            <ColorPicker
              value={customHex()}
              hexLabel={t("navigator-host-color-hex")}
              eyedropperLabel={t("navigator-host-color-eyedropper")}
              onChange={(hex) => {
                selectedPreset.set(null);
                customHex.set(hex);
              }}
            />
          </View>
        </If>
      </View>

      <View class="flex-row justify-end gap-2 pt-1">
        <Button variant="secondary" size="sm" label={t("common-cancel")} onPress={props.onCancel} />
        <Button
          testID="host-form-confirm"
          variant="primary"
          size="sm"
          disabled={props.busy() || (props.canEditName && name().trim().length === 0)}
          label={t("common-save")}
          onPress={() => props.onSave(name().trim(), resolvedColorValue())}
        />
      </View>
    </View>
  );
}

export function RemoveProfileDialogBody(props: {
  profile: ProfileEntry;
  busy: () => boolean;
  error: () => string | null;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  return (
    <View testID="host-remove-dialog" class="flex-col w-full gap-3">
      <If when={Boolean(props.error())}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
          <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
          <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{props.error() ?? ""}</Text>
        </View>
      </If>
      <View class="flex-row items-center gap-2 rounded-[12px] bg-inset/70 border border-border/50 px-3 py-2.5">
        <Icon name="server" size={14} tintColor={token("icon-active")} />
        <Text class={`${TYPE.workspace} font-medium text-foreground flex-1`} style={{ numberOfLines: 1 }}>
          {props.profile.label}
        </Text>
      </View>
      <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
        <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
        <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>
          {t("navigator-host-remove-confirm-hint")}
        </Text>
      </View>
      <View class="flex-row justify-end gap-2 pt-1">
        <Button variant="secondary" size="sm" label={t("common-cancel")} onPress={props.onCancel} />
        <Button
          testID="host-form-confirm"
          variant="destructive"
          size="sm"
          disabled={props.busy()}
          label={t("navigator-host-delete")}
          onPress={props.onConfirm}
        />
      </View>
    </View>
  );
}

export function UpgradeHostDialogBody(props: {
  hostName: string;
  currentVersion: string;
  targetVersion: string;
  channel?: string;
  installMode: string;
  canUpgrade: boolean;
  isRemote: boolean;
  busy: () => boolean;
  error: () => string | null;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  const fmtVer = (v: string) => (v.startsWith("v") ? v : `v${v}`);
  const isNightlyChannel = () => (props.channel ?? "stable").toLowerCase() === "nightly";
  const channelLabel = () =>
    t(isNightlyChannel()
      ? "navigator-host-update-channel-nightly"
      : "navigator-host-update-channel-stable");
  const guidance = () => {
    if (props.installMode === "container") {
      return t("navigator-host-upgrade-guide-container", { version: props.targetVersion });
    }
    if (props.installMode === "bundled_desktop" && props.isRemote) {
      return t("navigator-host-upgrade-guide-desktop", { version: props.targetVersion });
    }
    return t("navigator-host-upgrade-guide-external", { version: props.targetVersion });
  };
  const assurance = () =>
    props.installMode === "standalone_supervised"
      ? t("navigator-host-upgrade-assurance-supervised")
      : t("navigator-host-upgrade-assurance-restart");

  return (
    <View testID="host-upgrade-dialog" class="flex-col w-full gap-3">
      <If when={Boolean(props.error())}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
          <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
          <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{props.error() ?? ""}</Text>
        </View>
      </If>

      <View class="flex-col gap-2 rounded-[13px] bg-inset/70 border border-border/50 px-3.5 py-2.5">
        <View class="flex-row items-center gap-2 min-w-0">
          <Icon name="server" size={15} tintColor={token("icon-active")} />
          <Text
            class={`flex-1 min-w-0 ${TYPE.workspace} font-semibold text-foreground`}
            style={{ numberOfLines: 1 }}
          >
            {props.hostName}
          </Text>
          <Badge label={channelLabel()} tone={isNightlyChannel() ? "running" : "muted"} />
          <Badge label={installModeLabel(props.installMode)} tone="muted" />
        </View>
        <Text
          testID="host-upgrade-version-range"
          class={`${TYPE.caption} font-mono text-muted-foreground`}
          style={{ ...monoStyle(), numberOfLines: 2 }}
        >
          {`${fmtVer(props.currentVersion)} → ${fmtVer(props.targetVersion)}`}
        </Text>
      </View>

      <If
        when={props.canUpgrade}
        else={
          <View class="flex-row items-center gap-2 rounded-[13px] border border-status-warning/40 bg-status-warning/10 px-3.5 py-2.5">
            <Icon name="alert-circle" size={14} tintColor={token("status-warning")} />
            <Text class={`${TYPE.secondary} text-foreground flex-1`}>{guidance()}</Text>
          </View>
        }
      >
        <View class="flex-row items-center gap-2 rounded-[13px] bg-card border border-border/50 px-3.5 py-2.5">
          <Icon name="shield" size={14} tintColor={token("status-done")} />
          <Text class={`${TYPE.secondary} text-foreground flex-1`}>{assurance()}</Text>
        </View>
      </If>

      <View class="flex-row justify-end gap-2 pt-1">
        <If
          when={props.canUpgrade}
          else={<Button variant="primary" size="sm" label={t("notice-dismiss")} onPress={props.onCancel} />}
        >
          <Button variant="secondary" size="sm" label={t("common-cancel")} onPress={props.onCancel} />
          <Button
            testID="host-form-confirm"
            variant="primary"
            size="sm"
            loading={props.busy()}
            label={t("navigator-host-upgrade-confirm")}
            onPress={props.onConfirm}
          />
        </If>
      </View>
    </View>
  );
}

export function TailscaleAuthDialogBody(props: {
  authUrl: string;
  onCancel: () => void;
}) {
  return (
    <View testID="host-tailscale-auth-dialog" class="flex-col w-full gap-3">
      <View class="rounded-[12px] bg-inset/70 border border-border/50 px-3 py-2.5">
        <Text class={`${TYPE.small} font-mono text-primary`} style={monoStyle()}>
          {props.authUrl}
        </Text>
      </View>
      <View class="flex-row justify-end gap-2">
        <Button variant="secondary" size="sm" label={t("notice-dismiss")} onPress={props.onCancel} />
        <Button
          variant="primary"
          size="sm"
          label={t("navigator-transport-authorize")}
          onPress={() => {
            if (props.authUrl) void openUrl(props.authUrl);
          }}
        />
      </View>
    </View>
  );
}

export function RenameDialogBody(props: {
  isProject: boolean;
  initialValue: string;
  busy: () => boolean;
  error: () => string | null;
  onSave: (name: string) => void;
  onCancel: () => void;
}) {
  const name = signal(props.initialValue);
  return (
    <View testID="host-name-dialog" class="flex-col w-full gap-3">
      <If when={Boolean(props.error())}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
          <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
          <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{props.error() ?? ""}</Text>
        </View>
      </If>
      <View class="flex-col gap-1">
        <Text class={`${TYPE.secondary} text-muted-foreground`}>
          {t(props.isProject ? "navigator-rename-project" : "navigator-host-name")}
        </Text>
        <Input
          testID="host-form-name"
          value={name()}
          disabled={props.busy()}
          onChange={({ value }) => name.set(value)}
          class={`rounded-[10px] border border-input bg-composer px-3 ${isCompactLayout() ? "h-11" : "h-9"} ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
          style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary"), selectionColor: token("text-selection") }}
        />
      </View>
      <View class="flex-row justify-end gap-2 pt-1">
        <Button variant="secondary" size="sm" label={t("common-cancel")} onPress={props.onCancel} />
        <Button
          testID="host-form-confirm"
          variant="primary"
          size="sm"
          disabled={props.busy() || name().trim().length === 0}
          label={t("common-save")}
          onPress={() => props.onSave(name().trim())}
        />
      </View>
    </View>
  );
}
