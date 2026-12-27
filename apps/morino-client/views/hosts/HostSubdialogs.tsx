import { Button, GLASS_CLASS, glassLiftedShadow, glassShadow, Icon, MOTION_CLASS, Spinner, TYPE } from "@morino/kit";
import { signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { isCompactLayout, t } from "@/state";
import { animateDisclosure } from "@/surface/motion";
import {
  transportProviderName,
  type ClientPairingSnapshot,
  type PairingSession,
  type PendingPair,
  type ProfileEntry,
  type TransportSnapshot,
} from "@/hosts/model";

function CodeDigitTile(props: { digit: string }) {
  return (
    <View class="w-[34px] h-[44px] items-center justify-center rounded-[10px] bg-selected-row shadow-sm border border-border/45">
      <Text class="text-[20px] leading-[26px] font-semibold text-foreground">
        {props.digit}
      </Text>
    </View>
  );
}

export function PairHostDialogBody(props: {
  session: () => PairingSession | null;
  pending: () => PendingPair | null;
  transport?: () => TransportSnapshot | null;
  remainingSecs: () => number;
  totalSecs: () => number;
  error: () => string | null;
  busy: () => boolean;
  onOpenTransport?: () => void;
  onRegenerate: () => void;
  onCopyLink: () => void;
  onDecide: (requestId: string, approve: boolean) => void;
  onCancel: () => void;
}) {
  const digits = () => (props.session()?.code ?? "").replace(/[^0-9]/g, "");
  const digitAt = (idx: number) => digits()[idx] ?? "·";
  const progress = () => {
    const total = Math.max(1, props.totalSecs());
    return Math.min(1, Math.max(0, props.remainingSecs() / total));
  };
  const expiringSoon = () => props.remainingSecs() <= 30;

  return (
    <View testID="host-pairing-dialog" class="flex-col w-full gap-3">
      <If when={Boolean(props.transport?.())}>
        <View class="flex-row items-center justify-between gap-2 rounded-[10px] bg-inset/60 border border-border/45 px-3 py-2">
          <View class="flex-row items-center gap-2 flex-1 min-w-0">
            <Icon
              name={props.transport?.()?.mode === "relay" ? "cloud" : "globe"}
              size={13}
              tintColor={token("muted-foreground")}
            />
            <Text class={`${TYPE.caption} text-foreground flex-1 min-w-0`} style={{ numberOfLines: 1 }}>
              {props.transport?.()?.mode === "relay"
                ? t("navigator-transport-pair-relay", {
                    provider: transportProviderName(props.transport?.()?.relay.provider ?? null),
                  })
                : t("navigator-transport-pair-direct")}
            </Text>
          </View>
          <If when={Boolean(props.onOpenTransport)}>
            <BaseButton
              testID="pair-host-change-transport"
              disabled={props.busy()}
              onPress={() => props.onOpenTransport?.()}
              class={`px-2 py-0.5 rounded-full hover:bg-foreground/10 ${MOTION_CLASS.button}`}
            >
              <Text class={`${TYPE.caption} font-medium text-primary`}>
                {t("navigator-transport-change")}
              </Text>
            </BaseButton>
          </If>
        </View>
      </If>

      <If when={Boolean(props.error())}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
          <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
          <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{props.error() ?? ""}</Text>
        </View>
      </If>

      <If when={props.pending() !== null}>
        <View class="flex-col gap-2.5 rounded-[12px] border border-primary/40 bg-primary/10 p-3">
          <Text class={`${TYPE.secondary} font-semibold text-foreground`}>
            {t("navigator-pair-pending-title")}
          </Text>
          <Text class={`${TYPE.bodySmall} text-foreground`}>
            {t("navigator-pair-pending-prompt", { device: props.pending()?.deviceName ?? "" })}
          </Text>
          <Text class={`${TYPE.workspaceMetadata} text-muted-foreground`}>
            {t("navigator-pair-verify-code")}
          </Text>
          <View class="flex-row items-center justify-end gap-2">
            <Button
              testID="pair-host-decline"
              variant="secondary"
              size="sm"
              disabled={props.busy()}
              label={t("navigator-pair-decline")}
              onPress={() => {
                const req = props.pending();
                if (req) props.onDecide(req.requestId, false);
              }}
            />
            <Button
              testID="pair-host-allow"
              variant="primary"
              size="sm"
              disabled={props.busy()}
              label={t("navigator-pair-allow")}
              onPress={() => {
                const req = props.pending();
                if (req) props.onDecide(req.requestId, true);
              }}
            />
          </View>
        </View>
      </If>

      <If
        when={props.session() !== null}
        else={
          <If when={props.busy()}>
            <View class="flex-row items-center justify-center gap-2 py-4">
              <Spinner size={15} tintColor={token("muted-foreground")} />
              <Text class={`${TYPE.secondary} text-muted-foreground`}>
                {t("navigator-pair-starting")}
              </Text>
            </View>
          </If>
        }
      >
        <View class="flex-col items-center gap-2.5">
          <View testID="pair-host-code" class="flex-row w-full items-center justify-center gap-2.5 rounded-[13px] bg-inset/70 border border-border/55 py-4 px-4">
            <View class="flex-row gap-1.5">
              <CodeDigitTile digit={digitAt(0)} />
              <CodeDigitTile digit={digitAt(1)} />
              <CodeDigitTile digit={digitAt(2)} />
            </View>
            <View class="w-2 h-0.5 rounded-full bg-muted-foreground/50" />
            <View class="flex-row gap-1.5">
              <CodeDigitTile digit={digitAt(3)} />
              <CodeDigitTile digit={digitAt(4)} />
              <CodeDigitTile digit={digitAt(5)} />
            </View>
          </View>
          <View class="flex-row w-full items-center justify-between gap-2">
            <Text class={`${TYPE.caption} text-muted-foreground`}>
              {t("navigator-pair-code-hint")}
            </Text>
            <Text class={`${TYPE.caption} ${expiringSoon() ? "text-status-warning" : "text-muted-foreground"} flex-none`}>
              {t("navigator-pair-expires-in", { seconds: String(props.remainingSecs()) })}
            </Text>
          </View>
          <View class="w-full h-1 rounded-full bg-inset overflow-hidden">
            <View
              class="h-full rounded-full"
              style={{
                width: `${Math.round(progress() * 100)}%`,
                backgroundColor: token(expiringSoon() ? "status-warning" : "primary"),
              }}
            />
          </View>
          <View class="flex-row items-center justify-center gap-2 pt-1">
            <BaseButton
              testID="pair-host-regenerate"
              disabled={props.busy()}
              onPress={props.onRegenerate}
              class={`flex-row items-center gap-1.5 ${isCompactLayout() ? "h-11 px-4" : "h-8 px-3.5"} ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
              style={{ boxShadow: glassShadow() }}
            >
              <Icon name="refresh-cw" size={12} tintColor={token("foreground")} />
              <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                {t("navigator-pair-new-code")}
              </Text>
            </BaseButton>
            <BaseButton
              testID="pair-host-copy-link"
              disabled={props.busy()}
              onPress={props.onCopyLink}
              class={`flex-row items-center gap-1.5 rounded-full bg-primary hover:opacity-90 ${isCompactLayout() ? "h-11 px-4" : "h-8 px-3.5"} ${MOTION_CLASS.button}`}
            >
              <Icon name="copy" size={12} tintColor={token("primary-foreground")} />
              <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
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
  onDiscover: () => void;
  onSubmitCode: (pin: string, code: string) => void;
  onSubmitLink: (uri: string, remoteAddress: string) => void;
  onCancel: () => void;
}) {
  const tab = signal<0 | 1>(0);
  const selectedPin = signal<string | null>(null);
  const code = signal("");
  const link = signal("");
  const remoteAddress = signal("");
  const waiting = () => props.state().waitingHost !== null;
  const activeHost = () => {
    const hosts = props.state().hosts;
    const pin = selectedPin();
    return hosts.find((h) => h.pin === pin) ?? null;
  };

  return (
    <View testID="host-pair-client-dialog" class="flex-col w-full gap-3">
      <If when={Boolean(props.state().error)}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
          <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
          <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{props.state().error ?? ""}</Text>
        </View>
      </If>

      <If when={waiting()}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-primary/40 bg-primary/10 px-3 py-2">
          <Spinner size={14} tintColor={token("primary")} />
          <Text class={`${TYPE.workspaceMetadata} text-foreground flex-1`}>
            {t("navigator-pair-waiting-approval", { host: props.state().waitingHost ?? "" })}
          </Text>
        </View>
      </If>

      <View
        class={`flex-row w-full p-[3px] gap-[2px] ${GLASS_CLASS.track}`}
        style={{ boxShadow: glassShadow() }}
      >
        <BaseButton
          disabled={waiting()}
          onPress={() => { animateDisclosure(); tab.set(0); selectedPin.set(null); }}
          class={`flex-1 items-center justify-center rounded-full ${isCompactLayout() ? "h-9" : "h-7"} ${MOTION_CLASS.button} ${tab() === 0 ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"}`}
          style={{ boxShadow: tab() === 0 ? glassLiftedShadow() : undefined }}
        >
          <Text class={`${TYPE.secondary} ${tab() === 0 ? "font-medium text-foreground" : "text-muted-foreground"}`}>
            {t("navigator-pair-nearby-hosts")}
          </Text>
        </BaseButton>
        <BaseButton
          disabled={waiting()}
          onPress={() => { animateDisclosure(); tab.set(1); }}
          class={`flex-1 items-center justify-center rounded-full ${isCompactLayout() ? "h-9" : "h-7"} ${MOTION_CLASS.button} ${tab() === 1 ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"}`}
          style={{ boxShadow: tab() === 1 ? glassLiftedShadow() : undefined }}
        >
          <Text class={`${TYPE.secondary} ${tab() === 1 ? "font-medium text-foreground" : "text-muted-foreground"}`}>
            {t("navigator-pair-link-heading")}
          </Text>
        </BaseButton>
      </View>

      <If when={tab() === 0}>
        <If
          when={activeHost() !== null}
          else={
            <View class="flex-col gap-2">
              <View class="flex-row items-center justify-between">
                <Text class={`${TYPE.secondary} text-muted-foreground`}>
                  {props.state().discovering
                    ? t("navigator-pair-searching")
                    : t("navigator-pair-nearby-hosts")}
                </Text>
                <BaseButton
                  disabled={props.state().discovering || waiting()}
                  onPress={props.onDiscover}
                  class={`flex-row items-center gap-1 ${isCompactLayout() ? "h-9 px-3.5" : "h-7 px-2.5"} ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
                  style={{ boxShadow: glassShadow() }}
                >
                  <If
                    when={props.state().discovering}
                    else={<Icon name="refresh-cw" size={11} tintColor={token("foreground")} />}
                  >
                    <Spinner name="refresh-cw" size={11} tintColor={token("foreground")} />
                  </If>
                  <Text class={`${TYPE.caption} text-foreground`}>{t("navigator-pair-refresh")}</Text>
                </BaseButton>
              </View>
              <If
                when={props.state().hosts.length > 0}
                else={
                  <View class="rounded-[13px] bg-card border border-border/50 px-3 py-4 items-center">
                    <Text class={`${TYPE.secondary} text-muted-foreground text-center`}>
                      {t("navigator-pair-no-nearby-hosts")}
                    </Text>
                  </View>
                }
              >
                <View class="flex-col rounded-[13px] bg-card border border-border/50 overflow-hidden">
                  <Each of={props.state().hosts} key={(host) => host.pin}>
                    {(host, index) => (
                      <View class="flex-col w-full">
                        <If when={index() > 0}>
                          <View class="h-px w-full bg-border/35" />
                        </If>
                        <BaseButton
                          disabled={waiting()}
                          onPress={() => { selectedPin.set(host().pin); code.set(""); }}
                          class={`flex-row items-center gap-2.5 px-3.5 py-2.5 hover:bg-foreground/5 ${MOTION_CLASS.row}`}
                        >
                          <View
                            class="flex-none rounded-full bg-status-done"
                            style={{ width: 7, height: 7 }}
                          />
                          <View class="flex-col flex-1 min-w-0">
                            <Text class={`${TYPE.workspace} font-medium text-foreground`} style={{ numberOfLines: 1 }}>
                              {host().hostName}
                            </Text>
                            <Text class={`${TYPE.caption} text-muted-foreground`} style={{ numberOfLines: 1 }}>
                              {`${host().endpoints[0] ?? ""}:${host().port}`}
                            </Text>
                          </View>
                          <Icon name="chevron-right" size={12} tintColor={token("muted-foreground")} />
                        </BaseButton>
                      </View>
                    )}
                  </Each>
                </View>
              </If>
            </View>
          }
        >
          <View class="flex-col gap-2.5">
            <View class="flex-row items-center gap-2 rounded-[10px] bg-inset/60 border border-border/35 px-3 py-2">
              <Icon name="server" size={14} tintColor={token("primary")} />
              <Text class={`${TYPE.workspace} font-medium text-foreground flex-1`} style={{ numberOfLines: 1 }}>
                {activeHost()?.hostName ?? ""}
              </Text>
              <BaseButton onPress={() => selectedPin.set(null)} class="px-2 py-0.5 rounded-[6px] hover:bg-foreground/10">
                <Text class={`${TYPE.caption} text-muted-foreground`}>{t("navigator-host-back")}</Text>
              </BaseButton>
            </View>
            <View class="flex-col gap-1">
              <Text class={`${TYPE.secondary} text-muted-foreground`}>{t("navigator-pair-code-label")}</Text>
              <Input
                value={code()}
                disabled={waiting()}
                placeholder={t("navigator-pair-code-placeholder")}
                onChange={({ value }) => code.set(value.replace(/[^0-9]/g, "").slice(0, 6))}
                class={`rounded-[10px] border border-input bg-composer px-3 ${isCompactLayout() ? "h-11" : "h-9"} ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
                style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary") }}
              />
            </View>
            <View class="flex-col gap-1">
              <Text class={`${TYPE.secondary} text-muted-foreground`}>{t("navigator-pair-device-name")}</Text>
              <Input
                value={props.deviceName()}
                disabled={waiting()}
                onChange={({ value }) => props.setDeviceName(value)}
                class={`rounded-[10px] border border-input bg-composer px-3 ${isCompactLayout() ? "h-11" : "h-9"} ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
                style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary") }}
              />
            </View>
            <View class="flex-row justify-end gap-2 pt-1">
              <Button variant="secondary" size="sm" label={t("common-cancel")} onPress={props.onCancel} />
              <Button
                variant="primary"
                size="sm"
                disabled={waiting() || code().length !== 6}
                label={t("navigator-pair-submit")}
                onPress={() => {
                  const host = activeHost();
                  if (host) props.onSubmitCode(host.pin, code());
                }}
              />
            </View>
          </View>
        </If>
      </If>

      <If when={tab() === 1}>
        <View class="flex-col gap-2.5">
          <View class="flex-col gap-1">
            <Text class={`${TYPE.secondary} text-muted-foreground`}>{t("navigator-pair-link-heading")}</Text>
            <Input
              value={link()}
              disabled={waiting()}
              placeholder={t("navigator-pair-link-placeholder")}
              onChange={({ value }) => link.set(value)}
              class={`rounded-[10px] border border-input bg-composer px-3 ${isCompactLayout() ? "h-11" : "h-9"} ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
                style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary") }}
            />
          </View>
          <View class="flex-col gap-1">
            <Text class={`${TYPE.secondary} text-muted-foreground`}>{t("navigator-pair-remote-address")}</Text>
            <Input
              value={remoteAddress()}
              disabled={waiting()}
              placeholder={t("navigator-pair-remote-address-placeholder")}
              onChange={({ value }) => remoteAddress.set(value)}
              class={`rounded-[10px] border border-input bg-composer px-3 ${isCompactLayout() ? "h-11" : "h-9"} ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
                style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary") }}
            />
          </View>
          <View class="flex-col gap-1">
            <Text class={`${TYPE.secondary} text-muted-foreground`}>{t("navigator-pair-device-name")}</Text>
            <Input
              value={props.deviceName()}
              disabled={waiting()}
              onChange={({ value }) => props.setDeviceName(value)}
              class={`rounded-[10px] border border-input bg-composer px-3 ${isCompactLayout() ? "h-11" : "h-9"} ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
                style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary") }}
            />
          </View>
          <View class="flex-row justify-end gap-2 pt-1">
            <Button variant="secondary" size="sm" label={t("common-cancel")} onPress={props.onCancel} />
            <Button
              variant="primary"
              size="sm"
              disabled={waiting() || link().trim().length === 0}
              label={t("navigator-pair-connect-with-link")}
              onPress={() => props.onSubmitLink(link(), remoteAddress())}
            />
          </View>
        </View>
      </If>
    </View>
  );
}

export function EditProfileDialogBody(props: {
  profile: ProfileEntry;
  busy: () => boolean;
  error: () => string | null;
  onSave: (label: string, address: string) => void;
  onCancel: () => void;
}) {
  const name = signal(props.profile.label);
  const address = signal(props.profile.endpointText);
  const incomplete = () => name().trim().length === 0 || address().trim().length === 0;
  return (
    <View testID="host-edit-dialog" class="flex-col w-full gap-3">
      <If when={Boolean(props.error())}>
        <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
          <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
          <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{props.error() ?? ""}</Text>
        </View>
      </If>
      <View class="flex-col gap-1">
        <Text class={`${TYPE.secondary} text-muted-foreground`}>{t("navigator-host-name")}</Text>
        <Input
          testID="host-form-name"
          value={name()}
          disabled={props.busy()}
          onChange={({ value }) => name.set(value)}
          class={`rounded-[10px] border border-input bg-composer px-3 ${isCompactLayout() ? "h-11" : "h-9"} ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
                style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary") }}
        />
      </View>
      <View class="flex-col gap-1">
        <Text class={`${TYPE.secondary} text-muted-foreground`}>{t("navigator-host-address")}</Text>
        <Input
          testID="host-form-address"
          value={address()}
          disabled={props.busy() || props.profile.addressLocked}
          onChange={({ value }) => address.set(value)}
          class={`rounded-[10px] border border-input bg-composer px-3 ${isCompactLayout() ? "h-11" : "h-9"} ${TYPE.bodySmall} text-foreground placeholder:text-muted-foreground`}
                style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary") }}
        />
      </View>
      <Text class={`${TYPE.caption} text-muted-foreground`}>
        {t(props.profile.addressLocked ? "navigator-host-address-locked" : "navigator-host-address-hint")}
      </Text>
      <View class="flex-row justify-end gap-2 pt-1">
        <Button variant="secondary" size="sm" label={t("common-cancel")} onPress={props.onCancel} />
        <Button
          testID="host-form-confirm"
          variant="primary"
          size="sm"
          disabled={props.busy() || incomplete()}
          label={t("common-save")}
          onPress={() => props.onSave(name(), address())}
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
      <View class="flex-row items-center gap-2 rounded-[12px] bg-card border border-border/50 px-3 py-2.5">
        <Icon name="server" size={14} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.workspace} font-medium text-foreground flex-1`} style={{ numberOfLines: 1 }}>
          {props.profile.label}
        </Text>
        <Text class={`${TYPE.caption} text-muted-foreground`} style={{ numberOfLines: 1 }}>
          {props.profile.endpointText}
        </Text>
      </View>
      <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
        <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
        <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>
          {t("navigator-host-remove-hint")}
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
                style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary") }}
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
