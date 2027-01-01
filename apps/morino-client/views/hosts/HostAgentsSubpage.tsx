import { AgentIcon, Button, Icon, MOTION_CLASS, SegmentedControl, Select, Spinner, Switch, TYPE } from "@morino/kit";
import { computed, effect, linkedSignal, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import type { HostSummary } from "morino-client/native";
import { isCompactLayout, t } from "@/state";
import {
  compactProbeVersion,
  eligibleNamingAgents,
  eligibleNamingPresets,
  formatArgsLine,
  isAgentReferencedByNaming,
  isPresetReferencedByNaming,
  newAgentPresetDraft,
  newSessionAgentDraft,
  newTerminalAgentDraft,
  parseArgsLine,
  type AgentEnvEntry,
  type AgentPreset,
  type AgentProbe,
  type AgentsTab,
  type HostAgentsSnapshot,
  type NamingConfig,
  type NamingSource,
  type SessionAgentConfig,
  type TerminalAgentConfig,
} from "@/hosts/model";

const MONO_STYLE = { fontFamily: "var(--font-terminal, var(--font-mono, monospace))" };

function executableStem(executable: string): string {
  const trimmed = executable.trim();
  if (!trimmed) return "";
  const base = trimmed.split(/[\\/]/).pop() ?? "";
  return base.replace(/\.(exe|cmd|bat|sh)$/i, "");
}

function sessionAgentIconKey(agent: { id: string; defaultBin?: string; executable?: string }): string {
  return agent.defaultBin?.trim() || agent.id.trim() || executableStem(agent.executable ?? "");
}

function terminalAgentIconKey(agent: { id: string; defaultBin?: string; executable?: string }): string {
  return agent.defaultBin?.trim() || executableStem(agent.executable ?? "") || agent.id.trim();
}

function presetAgentIconKey(agentId: string, sessionAgents: SessionAgentConfig[]): string {
  const matched = sessionAgents.find((agent) => agent.id === agentId);
  return matched ? sessionAgentIconKey(matched) : agentId.trim();
}

function LabeledInput(props: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  disabled?: boolean;
  mono?: boolean;
  multiline?: boolean;
  hint?: string;
  warning?: string;
  testID?: string;
}) {
  return (
    <View class="flex-col gap-1">
      <Text class={`${TYPE.secondary} font-medium text-foreground`}>{props.label}</Text>
      <Input
        testID={props.testID}
        value={props.value}
        disabled={props.disabled}
        multiline={props.multiline}
        placeholder={props.placeholder}
        onChange={({ value }) => {
          if (!props.disabled) props.onChange(value);
        }}
        class={`w-full rounded-[10px] border border-input bg-composer px-3 ${TYPE.small} text-foreground placeholder:text-muted-foreground ${
          props.multiline
            ? "min-h-[84px] py-2"
            : isCompactLayout()
              ? "h-11"
              : "h-9"
        } ${props.disabled ? "opacity-60" : ""}`}
        style={{
          ...(props.mono ? MONO_STYLE : {}),
          placeholderColor: token("muted-foreground"),
          caretColor: token("primary"),
          selectionColor: token("text-selection"),
        }}
      />
      <If when={Boolean(props.hint)}>
        <Text class={`${TYPE.caption} text-muted-foreground`}>{props.hint ?? ""}</Text>
      </If>
      <If when={Boolean(props.warning)}>
        <Text class={`${TYPE.caption} text-status-warning`}>{props.warning ?? ""}</Text>
      </If>
    </View>
  );
}

function SwitchRow(props: {
  label: string;
  hint?: string;
  checked: boolean;
  disabled?: boolean;
  testID?: string;
  onChange: (next: boolean) => void;
}) {
  return (
    <View class="flex-row items-center justify-between gap-3">
      <View class="flex-col flex-1 min-w-0 gap-0.5">
        <Text class={`${TYPE.workspace} font-medium text-foreground`}>{props.label}</Text>
        <If when={Boolean(props.hint)}>
          <Text class={`${TYPE.caption} text-muted-foreground`}>{props.hint ?? ""}</Text>
        </If>
      </View>
      <Switch
        testID={props.testID}
        checked={props.checked}
        disabled={props.disabled === true}
        onChange={(event) => props.onChange(event.value)}
      />
    </View>
  );
}

function EnvEditor(props: {
  entries: () => AgentEnvEntry[];
  setEntries: (entries: AgentEnvEntry[]) => void;
  disabled: () => boolean;
}) {
  const update = (index: number, patch: Partial<AgentEnvEntry>) => {
    props.setEntries(
      props.entries().map((entry, i) => (i === index ? { ...entry, ...patch } : entry)),
    );
  };
  const remove = (index: number) => {
    props.setEntries(props.entries().filter((_, i) => i !== index));
  };
  return (
    <View class="flex-col gap-2">
      <View class="flex-row items-center justify-between gap-2">
        <Text class={`${TYPE.secondary} font-medium text-foreground`}>
          {t("navigator-agents-field-env")}
        </Text>
        <BaseButton
          testID="host-agent-env-add"
          disabled={props.disabled()}
          onPress={() => props.setEntries([...props.entries(), { key: "", value: "" }])}
          class={`flex-row items-center gap-1 h-7 px-2.5 rounded-full border border-border/50 bg-inset hover:bg-hover ${MOTION_CLASS.button}`}
        >
          <Icon name="plus" size={11} tintColor={token("icon")} />
          <Text class={`${TYPE.caption} font-medium text-foreground`}>
            {t("navigator-agents-env-add")}
          </Text>
        </BaseButton>
      </View>
      <Each of={props.entries()} key={(_entry, index) => String(index)}>
        {(entry, index) => (
          <View class="flex-row items-center gap-1.5">
            <Input
              value={entry().key}
              disabled={props.disabled()}
              placeholder={t("navigator-agents-env-key")}
              onChange={({ value }) => update(index(), { key: value })}
              class={`flex-1 min-w-0 rounded-[9px] border border-input bg-composer px-2.5 ${TYPE.small} text-foreground font-mono ${isCompactLayout() ? "h-10" : "h-8"}`}
              style={{ ...MONO_STYLE, placeholderColor: token("muted-foreground") }}
            />
            <Input
              value={entry().value}
              disabled={props.disabled()}
              placeholder={t("navigator-agents-env-value")}
              onChange={({ value }) => update(index(), { value })}
              class={`flex-1 min-w-0 rounded-[9px] border border-input bg-composer px-2.5 ${TYPE.small} text-foreground font-mono ${isCompactLayout() ? "h-10" : "h-8"}`}
              style={{ ...MONO_STYLE, placeholderColor: token("muted-foreground") }}
            />
            <BaseButton
              disabled={props.disabled()}
              accessibilityLabel={t("navigator-agents-delete")}
              onPress={() => remove(index())}
              class={`items-center justify-center rounded-full hover:bg-foreground/10 ${isCompactLayout() ? "h-9 w-9" : "h-7 w-7"} ${MOTION_CLASS.iconButton}`}
            >
              <Icon name="close" size={12} tintColor={token("icon")} />
            </BaseButton>
          </View>
        )}
      </Each>
    </View>
  );
}

function DeleteButton(props: { disabled: () => boolean; onConfirm: () => void }) {
  const confirming = signal(false);
  return (
    <BaseButton
      testID="host-agent-delete"
      disabled={props.disabled()}
      onPress={() => {
        if (!confirming()) {
          confirming.set(true);
          return;
        }
        confirming.set(false);
        props.onConfirm();
      }}
      class={`flex-none flex-row items-center gap-1 rounded-full border disabled:opacity-40 ${isCompactLayout() ? "h-9 px-3.5" : "h-7 px-3"} ${MOTION_CLASS.button} ${
        confirming()
          ? "border-destructive bg-destructive"
          : "border-destructive/35 bg-destructive/10 hover:bg-destructive/18"
      }`}
    >
      <Text
        class={`${TYPE.secondary} font-medium ${confirming() ? "text-destructive-foreground" : "text-destructive"}`}
      >
        {confirming() ? t("navigator-agents-confirm-delete") : t("navigator-agents-delete")}
      </Text>
    </BaseButton>
  );
}

function AgentStatusStrip(props: {
  probe: () => AgentProbe;
  disabled: () => boolean;
  onRecheck: () => void;
}) {
  const status = () => props.probe().status;
  const version = () => props.probe().version?.trim() || "";
  const resolvedPath = () => props.probe().resolvedPath?.trim() || "";
  const errorText = () => props.probe().error?.trim() || "";

  return (
    <View class="flex-col w-full">
      <View class="h-px w-full bg-border/35" />
      <View class="flex-row items-center justify-between gap-2.5 px-4 py-2.5 min-h-[42px]">
        <View class="flex-row items-center gap-2 flex-1 min-w-0">
          <If when={status() === "unknown"}>
            <Spinner size={12} tintColor={token("icon")} />
            <Text class={`${TYPE.secondary} text-muted-foreground`}>
              {t("navigator-agents-probe-unknown")}
            </Text>
          </If>
          <If when={status() === "ready"}>
            <View
              class="flex-none rounded-full"
              style={{ width: 6, height: 6, backgroundColor: token("status-done") }}
            />
            <View class="flex-col flex-1 min-w-0 gap-0.5">
              <Text
                class={`${TYPE.secondary} font-medium text-foreground`}
                style={{ numberOfLines: 1 }}
              >
                {version()
                  ? `${t("navigator-agents-probe-ready")} · ${version()}`
                  : t("navigator-agents-probe-ready")}
              </Text>
              <If when={Boolean(resolvedPath())}>
                <Text
                  class={`${TYPE.caption} font-mono text-muted-foreground`}
                  style={{ ...MONO_STYLE, numberOfLines: 1 }}
                >
                  {resolvedPath()}
                </Text>
              </If>
            </View>
          </If>
          <If when={status() === "unavailable"}>
            <View
              class="flex-none rounded-full"
              style={{ width: 6, height: 6, backgroundColor: token("status-error") }}
            />
            <View class="flex-col flex-1 min-w-0 gap-0.5">
              <Text class={`${TYPE.secondary} font-medium text-destructive`}>
                {t("navigator-agents-probe-unavailable")}
              </Text>
              <If when={Boolean(errorText())}>
                <Text
                  class={`${TYPE.caption} text-destructive/85`}
                  style={{ numberOfLines: 2 }}
                >
                  {errorText()}
                </Text>
              </If>
            </View>
          </If>
        </View>
        <BaseButton
          testID="host-agent-probe-button"
          disabled={props.disabled()}
          accessibilityLabel={t("navigator-agents-recheck")}
          onPress={props.onRecheck}
          class={`flex-none items-center justify-center rounded-full hover:bg-foreground/10 active:bg-foreground/15 disabled:opacity-40 ${isCompactLayout() ? "h-9 w-9" : "h-7 w-7"} ${MOTION_CLASS.iconButton}`}
        >
          <Icon name="refresh-cw" size={13} tintColor={token("icon")} />
        </BaseButton>
      </View>
    </View>
  );
}

function agentRowSubtitle(probe: AgentProbe): string {
  if (probe.status === "ready") {
    return compactProbeVersion(probe.version) ?? t("navigator-agents-probe-ready");
  }
  if (probe.status === "unavailable") {
    return t("navigator-agents-probe-unavailable");
  }
  return t("navigator-agents-probe-unknown");
}

function DetailError(props: { error: () => string | null }) {
  return (
    <If when={Boolean(props.error())}>
      <View class="flex-row items-center gap-2 rounded-[10px] border border-destructive/40 bg-destructive/10 px-3 py-2">
        <Icon name="alert-circle" size={14} tintColor={token("destructive")} />
        <Text class={`${TYPE.workspaceMetadata} text-destructive flex-1`}>{props.error() ?? ""}</Text>
      </View>
    </If>
  );
}

function namingSignature(enabled: boolean, source: NamingSource): string {
  if (source.kind === "agent") {
    return JSON.stringify({
      enabled,
      kind: "agent",
      agent: source.agent.trim(),
      model: source.model.trim(),
      thinking: source.thinking.trim(),
    });
  }
  if (source.kind === "preset") {
    return JSON.stringify({
      enabled,
      kind: "preset",
      preset: source.preset.trim(),
    });
  }
  return JSON.stringify({ enabled, kind: "session_agent" });
}

function SessionNamingCard(props: {
  snapshot: () => HostAgentsSnapshot | null;
  naming: () => NamingConfig;
  connected: () => boolean;
  blocked: () => boolean;
  saving: () => boolean;
  onSave: (enabled: boolean, source: NamingSource) => void;
}) {
  const serverSig = computed(() =>
    namingSignature(props.naming().enabled, props.naming().source),
  );
  const draft = linkedSignal<{
    enabled: boolean;
    kind: NamingSource["kind"];
    agent: string;
    model: string;
    thinking: string;
    preset: string;
  }>(() => {
    const parsed = JSON.parse(serverSig()) as {
      enabled: boolean;
      kind: NamingSource["kind"];
      agent?: string;
      model?: string;
      thinking?: string;
      preset?: string;
    };
    return {
      enabled: parsed.enabled,
      kind: parsed.kind,
      agent: parsed.agent ?? "",
      model: parsed.model ?? "",
      thinking: parsed.thinking ?? "",
      preset: parsed.preset ?? "",
    };
  });
  const patchDraft = (
    patch: Partial<{
      enabled: boolean;
      kind: NamingSource["kind"];
      agent: string;
      model: string;
      thinking: string;
      preset: string;
    }>,
  ) => draft.set({ ...draft(), ...patch });
  const draftEnabled = () => draft().enabled;
  const draftKind = () => draft().kind;
  const draftAgent = () => draft().agent;
  const draftModel = () => draft().model;
  const draftThinking = () => draft().thinking;
  const draftPreset = () => draft().preset;

  const eligibleAgents = () => eligibleNamingAgents(props.snapshot());
  const eligiblePresets = () => eligibleNamingPresets(props.snapshot());
  const agentLabel = (id: string) =>
    props.snapshot()?.sessionAgents.find((agent) => agent.id === id)?.label ?? id;

  const sourceOptions = () => [
    { value: "session_agent", title: t("navigator-agents-naming-source-session-agent") },
    { value: "agent", title: t("navigator-agents-naming-source-agent") },
    { value: "preset", title: t("navigator-agents-naming-source-preset") },
  ];
  const agentOptions = () =>
    eligibleAgents().map((agent) => ({
      value: agent.id,
      title: `${agent.label} · ${agentRowSubtitle(agent.probe)}${
        agent.enabled ? "" : ` (${t("navigator-agents-disabled")})`
      }`,
    }));
  const presetOptions = () =>
    eligiblePresets().map((preset) => ({
      value: preset.id,
      title: `${preset.name} · ${agentLabel(preset.agent)}`,
    }));

  const selectedAgent = () =>
    eligibleAgents().find((agent) => agent.id === draftAgent().trim()) ?? null;
  const selectedPreset = () =>
    eligiblePresets().find((preset) => preset.id === draftPreset().trim()) ?? null;

  const draftSource = (): NamingSource => {
    const kind = draftKind();
    if (kind === "agent") {
      return {
        kind: "agent",
        agent: draftAgent().trim(),
        model: draftModel().trim(),
        thinking: draftThinking().trim(),
      };
    }
    if (kind === "preset") {
      return {
        kind: "preset",
        preset: draftPreset().trim(),
      };
    }
    return { kind: "session_agent" };
  };

  const isDirty = () => {
    const saved = props.naming();
    return namingSignature(draftEnabled(), draftSource()) !== namingSignature(saved.enabled, saved.source);
  };

  const canSave = () => {
    if (!draftEnabled()) return true;
    const kind = draftKind();
    if (kind === "session_agent") return true;
    if (kind === "agent") {
      const target = selectedAgent();
      return target !== null && target.enabled;
    }
    return selectedPreset() !== null;
  };

  const handleSourceChange = (next: string) => {
    const kind: NamingSource["kind"] =
      next === "agent" || next === "preset" ? next : "session_agent";
    if (kind === "agent") {
      const agents = eligibleAgents();
      const agent = agents.some((item) => item.id === draftAgent().trim())
        ? draftAgent()
        : ((agents.find((item) => item.enabled) ?? agents[0])?.id ?? "");
      patchDraft({ kind, agent });
    } else if (kind === "preset") {
      const presets = eligiblePresets();
      const preset = presets.some((item) => item.id === draftPreset().trim())
        ? draftPreset()
        : (presets[0]?.id ?? "");
      patchDraft({ kind, preset });
    } else {
      patchDraft({ kind });
    }
  };

  const disabled = () => props.blocked() || !props.connected();

  return (
    <View testID="host-naming-card" class="flex-col w-full gap-1.5 pt-1">
      <View class="flex-row items-center justify-between gap-2 px-1">
        <Text class={`${TYPE.secondary} font-semibold text-muted-foreground`}>
          {t("navigator-agents-naming-title")}
        </Text>
        <If when={props.naming().enabled}>
          <View class="flex-row items-center gap-1.5">
            <View
              class="flex-none rounded-full"
              style={{
                width: 6,
                height: 6,
                backgroundColor: token(props.naming().status.available ? "status-done" : "status-warning"),
              }}
            />
            <Text
              class={`${TYPE.caption} font-medium ${
                props.naming().status.available ? "text-muted-foreground" : "text-status-warning"
              }`}
            >
              {props.naming().status.available
                ? t("navigator-agents-naming-status-ready")
                : t("navigator-agents-naming-status-fallback")}
            </Text>
          </View>
        </If>
      </View>

      <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
        <View class="flex-col w-full px-4 py-3 gap-3">
          <SwitchRow
            label={t("navigator-agents-naming-enabled")}
            hint={t("navigator-agents-naming-enabled-hint")}
            checked={draftEnabled()}
            disabled={disabled()}
            testID="host-naming-enabled"
            onChange={(next) => patchDraft({ enabled: next })}
          />

          <If when={draftEnabled()}>
            <View class="h-px w-full bg-border/35" />
            <View class="flex-col gap-1">
              <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                {t("navigator-agents-naming-source")}
              </Text>
              <Select
                testID="host-naming-source"
                items={sourceOptions()}
                value={draftKind()}
                disabled={disabled()}
                placeholder={t("navigator-agents-naming-source")}
                onChange={handleSourceChange}
              />
            </View>

            <If when={draftKind() === "agent"}>
              <View class="flex-col gap-1">
                <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                  {t("navigator-agents-field-agent")}
                </Text>
                <Select
                  testID="host-naming-agent"
                  items={agentOptions()}
                  value={draftAgent()}
                  disabled={disabled() || eligibleAgents().length === 0}
                  placeholder={t("navigator-agents-field-agent")}
                  onChange={(value) => patchDraft({ agent: value })}
                />
                <If when={selectedAgent() !== null && selectedAgent()?.enabled === false}>
                  <Text class={`${TYPE.caption} text-status-warning`}>
                    {t("navigator-agents-naming-agent-disabled")}
                  </Text>
                </If>
              </View>
              <LabeledInput
                label={t("navigator-agents-field-model")}
                value={draftModel()}
                onChange={(value) => patchDraft({ model: value })}
                disabled={disabled()}
                mono
                placeholder={t("navigator-agents-naming-optional-placeholder")}
                testID="host-naming-model"
              />
              <LabeledInput
                label={t("navigator-agents-field-thinking")}
                value={draftThinking()}
                onChange={(value) => patchDraft({ thinking: value })}
                disabled={disabled()}
                mono
                placeholder={t("navigator-agents-naming-optional-placeholder")}
                testID="host-naming-thinking"
              />
            </If>

            <If when={draftKind() === "preset"}>
              <If
                when={eligiblePresets().length > 0}
                else={
                  <Text class={`${TYPE.caption} text-muted-foreground`}>
                    {t("navigator-agents-naming-presets-empty")}
                  </Text>
                }
              >
                <View class="flex-col gap-1">
                  <Text class={`${TYPE.secondary} font-medium text-foreground`}>
                    {t("navigator-agents-naming-source-preset")}
                  </Text>
                  <Select
                    testID="host-naming-preset"
                    items={presetOptions()}
                    value={draftPreset()}
                    disabled={disabled()}
                    placeholder={t("navigator-agents-naming-source-preset")}
                    onChange={(value) => patchDraft({ preset: value })}
                  />
                  <Text class={`${TYPE.caption} text-muted-foreground`}>
                    {t("navigator-agents-naming-preset-hint")}
                  </Text>
                </View>
              </If>
            </If>
          </If>
        </View>

        <View class="h-px w-full bg-border/35" />
        <View class="flex-col w-full px-4 py-2.5 gap-2">
          <If
            when={
              props.naming().enabled &&
              !props.naming().status.available &&
              Boolean(props.naming().status.reason)
            }
          >
            <View class="flex-row items-center gap-2">
              <View
                class="flex-none rounded-full"
                style={{ width: 6, height: 6, backgroundColor: token("status-warning") }}
              />
              <Text class={`${TYPE.caption} text-status-warning flex-1`}>
                {`${t("navigator-agents-naming-unavailable-prefix")}: ${props.naming().status.reason ?? ""}`}
              </Text>
            </View>
          </If>
          <Text class={`${TYPE.caption} text-muted-foreground`}>
            {t("navigator-agents-naming-fallback-hint")}
          </Text>
          <View class="flex-row items-center justify-end gap-2">
            <Button
              testID="host-naming-save"
              variant="primary"
              size="sm"
              loading={props.saving()}
              disabled={disabled() || !isDirty() || !canSave()}
              label={t("navigator-agents-save")}
              onPress={() => props.onSave(draftEnabled(), draftSource())}
            />
          </View>
        </View>
      </View>
    </View>
  );
}

export function AgentsHubSubpage(props: {
  snapshot: () => HostAgentsSnapshot | null;
  host: () => HostSummary | null;
  tab: () => AgentsTab;
  setTab: (tab: AgentsTab) => void;
  blocked: () => boolean;
  saving: () => boolean;
  error: () => string | null;
  onAddSessionAgent: () => void;
  onOpenSessionAgent: (id: string) => void;
  onAddPreset: () => void;
  onOpenPreset: (id: string) => void;
  onAddTerminalAgent: () => void;
  onOpenTerminalAgent: (id: string) => void;
  onToggleTerminalAgent: (agent: TerminalAgentConfig, enabled: boolean) => void;
  onReorderTerminalAgent: (agent: TerminalAgentConfig, direction: -1 | 1) => void;
  onUpdateNaming: (enabled: boolean, source: NamingSource) => void;
}) {
  const sessionAgents = () => props.snapshot()?.sessionAgents ?? [];
  const presets = () => props.snapshot()?.presets ?? [];
  const terminalAgents = () =>
    (props.snapshot()?.terminalAgents ?? [])
      .slice()
      .sort((a, b) => a.order - b.order || a.id.localeCompare(b.id));
  const agentLabel = (id: string) =>
    sessionAgents().find((agent) => agent.id === id)?.label ?? id;
  const addLabel = () =>
    props.tab() === "session"
      ? t("navigator-agents-add-custom")
      : props.tab() === "presets"
        ? t("navigator-agents-add-preset")
        : t("navigator-agents-add-terminal");
  const addTestId = () =>
    props.tab() === "session"
      ? "host-agents-add-session"
      : props.tab() === "presets"
        ? "host-agents-add-preset"
        : "host-agents-add-terminal";
  const onAdd = () => {
    if (props.tab() === "session") props.onAddSessionAgent();
    else if (props.tab() === "presets") props.onAddPreset();
    else props.onAddTerminalAgent();
  };

  return (
    <View testID="host-agents-subpage" class="flex-col w-full gap-3">
      <View class="flex-row items-center justify-between gap-2">
        <Text class={`${TYPE.workspace} font-semibold text-foreground`}>
          {t("navigator-agents-title")}
        </Text>
        <BaseButton
          testID={addTestId()}
          disabled={props.blocked() || props.host()?.connected !== true}
          accessibilityLabel={addLabel()}
          onPress={onAdd}
          class={`flex-row items-center gap-1.5 rounded-full bg-primary hover:opacity-90 ${isCompactLayout() ? "h-10 px-4" : "h-[30px] px-3.5"} ${MOTION_CLASS.button}`}
        >
          <Icon name="plus" size={12} tintColor={token("primary-foreground")} />
          <Text class={`${TYPE.secondary} font-medium text-primary-foreground`}>
            {addLabel()}
          </Text>
        </BaseButton>
      </View>

      <SegmentedControl
        class="w-full"
        items={[
          {
            value: "session",
            label: t("navigator-agents-tab-session"),
            icon: "message-square",
            testID: "host-agents-tab-session",
          },
          {
            value: "presets",
            label: t("navigator-agents-tab-presets"),
            icon: "tag",
            testID: "host-agents-tab-presets",
          },
          {
            value: "terminal",
            label: t("navigator-agents-tab-terminal"),
            icon: "terminal",
            testID: "host-agents-tab-terminal",
          },
        ]}
        value={props.tab}
        onChange={(next) => props.setTab(next)}
        disabled={props.blocked}
      />

      <DetailError error={props.error} />

      <If when={props.tab() === "session"}>
        <If when={sessionAgents().length > 0} else={<EmptyCard label={t("navigator-agents-empty")} />}>
          <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
            <Each of={sessionAgents()} key={(agent) => agent.id}>
              {(agent, index) => (
                <View class="flex-col w-full">
                  <If when={index() > 0}>
                    <View class="h-px w-full bg-border/35" />
                  </If>
                  <BaseButton
                    testID={`host-session-agent-row-${agent().id}`}
                    disabled={props.blocked()}
                    onPress={() => props.onOpenSessionAgent(agent().id)}
                    class={`flex-row w-full min-h-[46px] items-center gap-2.5 px-4 py-2.5 hover:bg-foreground/5 active:bg-foreground/8 ${MOTION_CLASS.row}`}
                  >
                    <View class={`flex-none ${agent().enabled ? "" : "opacity-45"}`}>
                      <AgentIcon name={sessionAgentIconKey(agent())} size={16} />
                    </View>
                    <View class="flex-col flex-1 min-w-0 gap-0.5">
                      <View class="flex-row items-center gap-1.5 min-w-0">
                        <View
                          class="flex-none rounded-full"
                          style={{
                            width: 6,
                            height: 6,
                            backgroundColor: token(agent().enabled ? "status-done" : "muted-foreground"),
                          }}
                        />
                        <Text
                          class={`${TYPE.workspace} font-medium text-foreground`}
                          style={{ numberOfLines: 1 }}
                        >
                          {agent().label}
                        </Text>
                      </View>
                      <Text
                        class={`${TYPE.caption} font-mono ${agent().probe.status === "unavailable" ? "text-destructive/80" : "text-muted-foreground"}`}
                        style={{ ...MONO_STYLE, numberOfLines: 1 }}
                      >
                        {agentRowSubtitle(agent().probe)}
                      </Text>
                    </View>
                    <Icon name="chevron-right" size={13} tintColor={token("icon")} />
                  </BaseButton>
                </View>
              )}
            </Each>
          </View>
        </If>
        <If when={props.snapshot()?.naming != null}>
          <SessionNamingCard
            snapshot={props.snapshot}
            naming={() => props.snapshot()!.naming!}
            connected={() => props.host()?.connected === true}
            blocked={props.blocked}
            saving={props.saving}
            onSave={props.onUpdateNaming}
          />
        </If>
      </If>

      <If when={props.tab() === "presets"}>
        <If when={presets().length > 0} else={<EmptyCard label={t("navigator-agents-presets-empty")} />}>
          <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
            <Each of={presets()} key={(preset) => preset.id}>
              {(preset, index) => (
                <View class="flex-col w-full">
                  <If when={index() > 0}>
                    <View class="h-px w-full bg-border/35" />
                  </If>
                  <BaseButton
                    testID={`host-agent-preset-row-${preset().id}`}
                    disabled={props.blocked()}
                    onPress={() => props.onOpenPreset(preset().id)}
                    class={`flex-row w-full min-h-[46px] items-center gap-2.5 px-4 py-2.5 hover:bg-foreground/5 active:bg-foreground/8 ${MOTION_CLASS.row}`}
                  >
                    <AgentIcon name={presetAgentIconKey(preset().agent, sessionAgents())} size={16} />
                    <View class="flex-col flex-1 min-w-0 gap-0.5">
                      <View class="flex-row items-center gap-1.5 min-w-0">
                        <View
                          class="flex-none rounded-full"
                          style={{
                            width: 6,
                            height: 6,
                            backgroundColor: token(preset().isDefault ? "primary" : "muted-foreground"),
                          }}
                        />
                        <Text
                          class={`${TYPE.workspace} font-medium text-foreground`}
                          style={{ numberOfLines: 1 }}
                        >
                          {preset().name}
                        </Text>
                        <If when={isPresetReferencedByNaming(props.snapshot(), preset().id)}>
                          <View
                            testID={`host-agent-preset-naming-badge-${preset().id}`}
                            class="flex-none rounded-full border border-border/60 bg-inset px-2 py-0.5"
                          >
                            <Text class={`${TYPE.caption} text-muted-foreground`}>
                              {t("navigator-agents-naming-in-use")}
                            </Text>
                          </View>
                        </If>
                      </View>
                      <Text
                        class={`${TYPE.caption} text-muted-foreground`}
                        style={{ numberOfLines: 1 }}
                      >
                        {`${agentLabel(preset().agent)}${preset().model ? ` · ${preset().model}` : ""}`}
                      </Text>
                    </View>
                    <Icon name="chevron-right" size={13} tintColor={token("icon")} />
                  </BaseButton>
                </View>
              )}
            </Each>
          </View>
        </If>
      </If>

      <If when={props.tab() === "terminal"}>
        <If when={terminalAgents().length > 0} else={<EmptyCard label={t("navigator-agents-empty")} />}>
          <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
            <Each of={terminalAgents()} key={(agent) => agent.id}>
              {(agent, index) => (
                <View class="flex-col w-full">
                  <If when={index() > 0}>
                    <View class="h-px w-full bg-border/35" />
                  </If>
                  <View class="flex-row w-full min-h-[46px] items-center gap-2 px-4 py-2.5">
                    <BaseButton
                      testID={`host-terminal-agent-row-${agent().id}`}
                      disabled={props.blocked()}
                      onPress={() => props.onOpenTerminalAgent(agent().id)}
                      class={`flex-row flex-1 min-w-0 items-center gap-2.5 hover:opacity-90 ${MOTION_CLASS.row}`}
                    >
                      <View class={`flex-none ${agent().enabled ? "" : "opacity-45"}`}>
                        <AgentIcon name={terminalAgentIconKey(agent())} size={16} />
                      </View>
                      <View class="flex-col flex-1 min-w-0 gap-0.5">
                        <View class="flex-row items-center gap-1.5 min-w-0">
                          <View
                            class="flex-none rounded-full"
                            style={{
                              width: 6,
                              height: 6,
                              backgroundColor: token(agent().enabled ? "status-done" : "muted-foreground"),
                            }}
                          />
                          <Text
                            class={`${TYPE.workspace} font-medium text-foreground`}
                            style={{ numberOfLines: 1 }}
                          >
                            {agent().label}
                          </Text>
                        </View>
                        <Text
                          class={`${TYPE.caption} font-mono ${agent().probe.status === "unavailable" ? "text-destructive/80" : "text-muted-foreground"}`}
                          style={{ ...MONO_STYLE, numberOfLines: 1 }}
                        >
                          {agentRowSubtitle(agent().probe)}
                        </Text>
                      </View>
                    </BaseButton>
                    <View class="flex-row flex-none items-center gap-1">
                      <BaseButton
                        testID={`host-terminal-agent-up-${agent().id}`}
                        disabled={props.blocked() || index() <= 0}
                        accessibilityLabel={t("navigator-agents-move-up")}
                        onPress={() => props.onReorderTerminalAgent(agent(), -1)}
                        class={`items-center justify-center rounded-full hover:bg-foreground/10 disabled:opacity-35 ${isCompactLayout() ? "h-9 w-9" : "h-7 w-7"}`}
                      >
                        <Icon name="chevron-up" size={13} tintColor={token("icon")} />
                      </BaseButton>
                      <BaseButton
                        testID={`host-terminal-agent-down-${agent().id}`}
                        disabled={props.blocked() || index() >= terminalAgents().length - 1}
                        accessibilityLabel={t("navigator-agents-move-down")}
                        onPress={() => props.onReorderTerminalAgent(agent(), 1)}
                        class={`items-center justify-center rounded-full hover:bg-foreground/10 disabled:opacity-35 ${isCompactLayout() ? "h-9 w-9" : "h-7 w-7"}`}
                      >
                        <Icon name="chevron-down" size={13} tintColor={token("icon")} />
                      </BaseButton>
                      <Switch
                        testID={`host-terminal-agent-switch-${agent().id}`}
                        checked={agent().enabled}
                        disabled={props.blocked()}
                        onChange={(event) => props.onToggleTerminalAgent(agent(), event.value)}
                      />
                    </View>
                  </View>
                </View>
              )}
            </Each>
          </View>
        </If>
      </If>
    </View>
  );
}

function EmptyCard(props: { label: string }) {
  return (
    <View class="rounded-[13px] bg-card border border-border/50 px-4 py-6 items-center">
      <Text class={`${TYPE.secondary} text-muted-foreground`}>{props.label}</Text>
    </View>
  );
}

export function SessionAgentDetailSubpage(props: {
  snapshot: () => HostAgentsSnapshot | null;
  agentId: () => string | null;
  saving: () => boolean;
  error: () => string | null;
  onSave: (agent: SessionAgentConfig) => void;
  onDelete: (id: string) => void;
  onProbe: (id: string) => void;
}) {
  const seededFor = signal<string | null>(null);
  const draftId = signal("");
  const draftLabel = signal("");
  const draftEnabled = signal(true);
  const draftExecutable = signal("");
  const draftArgs = signal("");
  const draftEnv = signal<AgentEnvEntry[]>([]);

  const existing = () => {
    const id = props.agentId();
    if (!id) return null;
    return props.snapshot()?.sessionAgents.find((agent) => agent.id === id) ?? null;
  };
  const isNew = () => props.agentId() === null;
  const isBuiltin = () => existing()?.kind === "builtin";
  const usedForNaming = () => isAgentReferencedByNaming(props.snapshot(), existing()?.id);

  effect(() => {
    const id = props.agentId();
    const key = id ?? "__new__";
    if (seededFor() === key) return;
    const found = id
      ? (props.snapshot()?.sessionAgents.find((agent) => agent.id === id) ?? null)
      : null;
    if (id && !found) return;
    const base = found ?? newSessionAgentDraft();
    draftId.set(base.id);
    draftLabel.set(base.label);
    draftEnabled.set(base.enabled);
    draftExecutable.set(base.executable);
    draftArgs.set(formatArgsLine(base.args));
    draftEnv.set(base.env.map((entry) => ({ ...entry })));
    seededFor.set(key);
  });

  const save = () => {
    const base = existing() ?? newSessionAgentDraft();
    props.onSave({
      ...base,
      id: isNew() ? draftId().trim() : base.id,
      label: isBuiltin() ? base.label : draftLabel().trim(),
      enabled: draftEnabled(),
      executable: draftExecutable().trim(),
      args: parseArgsLine(draftArgs()),
      env: draftEnv(),
    });
  };

  return (
    <View testID="host-session-agent-detail" class="flex-col w-full gap-3 pb-2">
      <If when={isNew()}>
        <View class="flex-row items-center gap-2 min-w-0">
          <AgentIcon
            name={draftId().trim() || executableStem(draftExecutable())}
            size={18}
          />
          <Text class={`${TYPE.workspace} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
            {t("navigator-agents-custom-acp-title")}
          </Text>
        </View>
      </If>

      <DetailError error={props.error} />
      <DetailLoading show={!isNew() && existing() === null} />

      <If when={isNew() || existing() !== null}>
        <If when={!isNew() && existing() !== null}>
          <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
            <View class="flex-row items-center justify-between gap-3 px-4 py-3">
              <View class="flex-row items-center gap-3 flex-1 min-w-0">
                <AgentIcon name={sessionAgentIconKey(existing()!)} size={22} />
                <View class="flex-col flex-1 min-w-0 gap-0.5">
                  <View class="flex-row items-center gap-1.5 min-w-0">
                    <Text
                      class={`${TYPE.workspace} font-semibold text-foreground`}
                      style={{ numberOfLines: 1 }}
                    >
                      {existing()?.label || draftLabel() || draftId()}
                    </Text>
                  </View>
                  <Text
                    class={`${TYPE.caption} font-mono text-muted-foreground`}
                    style={{ ...MONO_STYLE, numberOfLines: 1 }}
                  >
                    {existing()?.id ?? ""}
                  </Text>
                </View>
              </View>
              <Switch
                testID="host-session-agent-enabled"
                checked={draftEnabled()}
                disabled={props.saving()}
                accessibilityLabel={t("navigator-agents-field-enabled")}
                onChange={(event) => draftEnabled.set(event.value)}
              />
            </View>
            <AgentStatusStrip
              probe={() => existing()?.probe ?? newSessionAgentDraft().probe}
              disabled={props.saving}
              onRecheck={() => {
                const current = existing();
                if (current) props.onProbe(current.id);
              }}
            />
          </View>
        </If>

        <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 px-4 py-3 gap-3">
          <If when={isNew()}>
            <LabeledInput
              label={t("navigator-agents-field-id")}
              value={draftId()}
              onChange={(value) => draftId.set(value)}
              disabled={props.saving()}
              mono
              placeholder="my-agent"
              hint={t("navigator-agents-id-hint")}
              testID="host-session-agent-id"
            />
          </If>
          <If when={!isBuiltin()}>
            <LabeledInput
              label={t("navigator-agents-field-label")}
              value={draftLabel()}
              onChange={(value) => draftLabel.set(value)}
              disabled={props.saving()}
              placeholder="My Agent"
              testID="host-session-agent-label"
            />
          </If>
          <If when={isNew()}>
            <SwitchRow
              label={t("navigator-agents-field-enabled")}
              checked={draftEnabled()}
              disabled={props.saving()}
              testID="host-session-agent-enabled"
              onChange={(next) => draftEnabled.set(next)}
            />
          </If>
          <LabeledInput
            label={t("navigator-agents-field-executable")}
            value={draftExecutable()}
            onChange={(value) => draftExecutable.set(value)}
            disabled={props.saving()}
            mono
            placeholder={
              existing()?.defaultBin || t("navigator-agents-executable-placeholder")
            }
            testID="host-session-agent-executable"
          />
          <LabeledInput
            label={t("navigator-agents-field-args")}
            value={draftArgs()}
            onChange={(value) => draftArgs.set(value)}
            disabled={props.saving()}
            mono
            placeholder={t("navigator-agents-args-inline-placeholder")}
            testID="host-session-agent-args"
          />
          <EnvEditor
            entries={draftEnv}
            setEntries={(entries) => draftEnv.set(entries)}
            disabled={props.saving}
          />
        </View>

        <View class="flex-row items-center justify-between gap-2">
          <If
            when={existing() !== null && existing()?.kind === "custom_acp"}
            else={<View class="flex-1" />}
          >
            <DeleteButton
              disabled={() => props.saving() || usedForNaming()}
              onConfirm={() => {
                const current = existing();
                if (current) props.onDelete(current.id);
              }}
            />
          </If>
          <Button
            testID="host-session-agent-save"
            variant="primary"
            size="sm"
            loading={props.saving()}
            disabled={props.saving()}
            label={t("navigator-agents-save")}
            onPress={save}
          />
        </View>
      </If>
    </View>
  );
}

export function AgentPresetDetailSubpage(props: {
  snapshot: () => HostAgentsSnapshot | null;
  presetId: () => string | null;
  saving: () => boolean;
  error: () => string | null;
  onSave: (preset: AgentPreset) => void;
  onDelete: (id: string) => void;
}) {
  const seededFor = signal<string | null>(null);
  const draftName = signal("");
  const draftAgent = signal("");
  const draftModel = signal("");
  const draftThinking = signal("");
  const draftMode = signal("");
  const draftSystemPrompt = signal("");
  const draftWhenToUse = signal("");
  const draftIsDefault = signal(false);

  const existing = () => {
    const id = props.presetId();
    if (!id) return null;
    return props.snapshot()?.presets.find((preset) => preset.id === id) ?? null;
  };
  const isNew = () => props.presetId() === null;
  const sessionAgents = () => props.snapshot()?.sessionAgents ?? [];
  const agentOptions = () =>
    sessionAgents().map((agent) => ({
      value: agent.id,
      title: agent.label,
    }));
  const selectedAgent = () =>
    sessionAgents().find((agent) => agent.id === draftAgent()) ?? null;
  const promptUnsupported = () => selectedAgent()?.supportsSystemPrompt === false;
  const usedForNaming = () => isPresetReferencedByNaming(props.snapshot(), existing()?.id);

  effect(() => {
    const id = props.presetId();
    const key = id ?? "__new__";
    if (seededFor() === key) return;
    const found = id
      ? (props.snapshot()?.presets.find((preset) => preset.id === id) ?? null)
      : null;
    if (id && !found) return;
    const defaultAgent =
      props.snapshot()?.sessionAgents.find((agent) => agent.enabled)?.id ??
      props.snapshot()?.sessionAgents[0]?.id ??
      "";
    const base = found ?? newAgentPresetDraft(defaultAgent);
    draftName.set(base.name);
    draftAgent.set(base.agent);
    draftModel.set(base.model);
    draftThinking.set(base.thinking);
    draftMode.set(base.mode);
    draftSystemPrompt.set(base.systemPrompt);
    draftWhenToUse.set(base.whenToUse);
    draftIsDefault.set(base.isDefault);
    seededFor.set(key);
  });

  const save = () => {
    const base = existing() ?? newAgentPresetDraft();
    props.onSave({
      ...base,
      id: base.id,
      name: draftName().trim(),
      agent: draftAgent().trim(),
      model: draftModel().trim(),
      thinking: draftThinking().trim(),
      mode: draftMode().trim(),
      systemPrompt: draftSystemPrompt(),
      whenToUse: draftWhenToUse().trim(),
      isDefault: draftIsDefault(),
    });
  };

  return (
    <View testID="host-agent-preset-detail" class="flex-col w-full gap-3 pb-2">
      <View class="flex-row items-center gap-2 min-w-0">
        <AgentIcon
          name={presetAgentIconKey(draftAgent(), props.snapshot()?.sessionAgents ?? [])}
          size={16}
        />
        <Text class={`${TYPE.workspace} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
          {isNew()
            ? t("navigator-agents-add-preset")
            : (existing()?.name || draftName() || t("navigator-agents-tab-presets"))}
        </Text>
      </View>

      <DetailError error={props.error} />
      <DetailLoading show={!isNew() && existing() === null} />

      <If when={isNew() || existing() !== null}>
        <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 px-4 py-3 gap-3">
          <LabeledInput
            label={t("navigator-agents-field-name")}
            value={draftName()}
            onChange={(value) => draftName.set(value)}
            disabled={props.saving()}
            placeholder="Default"
            testID="host-preset-name"
          />
          <View class="flex-col gap-1">
            <Text class={`${TYPE.secondary} font-medium text-foreground`}>
              {t("navigator-agents-field-agent")}
            </Text>
            <Select
              testID="host-preset-agent"
              items={agentOptions()}
              value={draftAgent()}
              disabled={props.saving()}
              placeholder={t("navigator-agents-field-agent")}
              onChange={(value) => draftAgent.set(value)}
            />
          </View>
          <LabeledInput
            label={t("navigator-agents-field-model")}
            value={draftModel()}
            onChange={(value) => draftModel.set(value)}
            disabled={props.saving()}
            mono
            testID="host-preset-model"
          />
          <LabeledInput
            label={t("navigator-agents-field-thinking")}
            value={draftThinking()}
            onChange={(value) => draftThinking.set(value)}
            disabled={props.saving()}
            mono
            placeholder="high"
            testID="host-preset-thinking"
          />
          <LabeledInput
            label={t("navigator-agents-field-mode")}
            value={draftMode()}
            onChange={(value) => draftMode.set(value)}
            disabled={props.saving()}
            mono
            testID="host-preset-mode"
          />
          <LabeledInput
            label={t("navigator-agents-field-system-prompt")}
            value={draftSystemPrompt()}
            onChange={(value) => draftSystemPrompt.set(value)}
            disabled={props.saving()}
            multiline
            warning={
              promptUnsupported()
                ? t("navigator-agents-system-prompt-unsupported")
                : undefined
            }
            testID="host-preset-system-prompt"
          />
          <LabeledInput
            label={t("navigator-agents-field-when-to-use")}
            value={draftWhenToUse()}
            onChange={(value) => draftWhenToUse.set(value)}
            disabled={props.saving()}
            testID="host-preset-when-to-use"
          />
          <SwitchRow
            label={t("navigator-agents-field-default")}
            hint={t("navigator-agents-field-default-hint")}
            checked={draftIsDefault()}
            disabled={props.saving()}
            testID="host-preset-default"
            onChange={(next) => draftIsDefault.set(next)}
          />
        </View>

        <View class="flex-col gap-2">
          <If when={usedForNaming()}>
            <Text
              testID="host-preset-naming-lock-hint"
              class={`${TYPE.caption} text-muted-foreground`}
            >
              {t("navigator-agents-preset-in-use-hint")}
            </Text>
          </If>
          <View class="flex-row items-center justify-between gap-2">
            <If
              when={existing() !== null}
              else={<View class="flex-1" />}
            >
              <DeleteButton
                disabled={() => props.saving() || usedForNaming()}
                onConfirm={() => {
                  const current = existing();
                  if (current) props.onDelete(current.id);
                }}
              />
            </If>
            <Button
              testID="host-preset-save"
              variant="primary"
              size="sm"
              loading={props.saving()}
              disabled={
                props.saving() ||
                draftName().trim().length === 0 ||
                draftAgent().trim().length === 0 ||
                (promptUnsupported() && draftSystemPrompt().trim().length > 0)
              }
              label={t("navigator-agents-save")}
              onPress={save}
            />
          </View>
        </View>
      </If>
    </View>
  );
}

export function TerminalAgentDetailSubpage(props: {
  snapshot: () => HostAgentsSnapshot | null;
  agentId: () => string | null;
  saving: () => boolean;
  error: () => string | null;
  onSave: (agent: TerminalAgentConfig) => void;
  onDelete: (id: string) => void;
  onProbe: (id: string) => void;
}) {
  const seededFor = signal<string | null>(null);
  const draftId = signal("");
  const draftLabel = signal("");
  const draftEnabled = signal(true);
  const draftExecutable = signal("");
  const draftArgs = signal("");
  const draftEnv = signal<AgentEnvEntry[]>([]);

  const existing = () => {
    const id = props.agentId();
    if (!id) return null;
    return props.snapshot()?.terminalAgents.find((agent) => agent.id === id) ?? null;
  };
  const isNew = () => props.agentId() === null;
  const isBuiltin = () => existing()?.kind === "builtin";

  effect(() => {
    const id = props.agentId();
    const key = id ?? "__new__";
    if (seededFor() === key) return;
    const found = id
      ? (props.snapshot()?.terminalAgents.find((agent) => agent.id === id) ?? null)
      : null;
    if (id && !found) return;
    const base = found ?? newTerminalAgentDraft();
    draftId.set(base.id);
    draftLabel.set(base.label);
    draftEnabled.set(base.enabled);
    draftExecutable.set(base.executable);
    draftArgs.set(formatArgsLine(base.args));
    draftEnv.set(base.env.map((entry) => ({ ...entry })));
    seededFor.set(key);
  });

  const save = () => {
    const base = existing() ?? newTerminalAgentDraft();
    props.onSave({
      ...base,
      id: isNew() ? draftId().trim() : base.id,
      label: isBuiltin() ? base.label : draftLabel().trim(),
      enabled: draftEnabled(),
      executable: draftExecutable().trim(),
      args: parseArgsLine(draftArgs()),
      env: draftEnv(),
    });
  };

  return (
    <View testID="host-terminal-agent-detail" class="flex-col w-full gap-3 pb-2">
      <If when={isNew()}>
        <View class="flex-row items-center gap-2 min-w-0">
          <AgentIcon
            name={executableStem(draftExecutable()) || draftId().trim()}
            size={18}
          />
          <Text class={`${TYPE.workspace} font-semibold text-foreground`} style={{ numberOfLines: 1 }}>
            {t("navigator-agents-custom-terminal-title")}
          </Text>
        </View>
      </If>

      <DetailError error={props.error} />
      <DetailLoading show={!isNew() && existing() === null} />

      <If when={isNew() || existing() !== null}>
        <If when={!isNew() && existing() !== null}>
          <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 overflow-hidden">
            <View class="flex-row items-center justify-between gap-3 px-4 py-3">
              <View class="flex-row items-center gap-3 flex-1 min-w-0">
                <AgentIcon name={terminalAgentIconKey(existing()!)} size={22} />
                <View class="flex-col flex-1 min-w-0 gap-0.5">
                  <View class="flex-row items-center gap-1.5 min-w-0">
                    <Text
                      class={`${TYPE.workspace} font-semibold text-foreground`}
                      style={{ numberOfLines: 1 }}
                    >
                      {existing()?.label || draftLabel() || draftId()}
                    </Text>
                  </View>
                  <Text
                    class={`${TYPE.caption} font-mono text-muted-foreground`}
                    style={{ ...MONO_STYLE, numberOfLines: 1 }}
                  >
                    {existing()?.id ?? ""}
                  </Text>
                </View>
              </View>
              <Switch
                testID="host-terminal-agent-enabled"
                checked={draftEnabled()}
                disabled={props.saving()}
                accessibilityLabel={t("navigator-agents-field-enabled")}
                onChange={(event) => draftEnabled.set(event.value)}
              />
            </View>
            <AgentStatusStrip
              probe={() => existing()?.probe ?? newTerminalAgentDraft().probe}
              disabled={props.saving}
              onRecheck={() => {
                const current = existing();
                if (current) props.onProbe(current.id);
              }}
            />
          </View>
        </If>

        <View class="flex-col w-full rounded-[13px] bg-card border border-border/50 px-4 py-3 gap-3">
          <If when={isNew()}>
            <LabeledInput
              label={t("navigator-agents-field-id")}
              value={draftId()}
              onChange={(value) => draftId.set(value)}
              disabled={props.saving()}
              mono
              placeholder="my-cli"
              hint={t("navigator-agents-id-hint")}
              testID="host-terminal-agent-id"
            />
          </If>
          <If when={!isBuiltin()}>
            <LabeledInput
              label={t("navigator-agents-field-label")}
              value={draftLabel()}
              onChange={(value) => draftLabel.set(value)}
              disabled={props.saving()}
              placeholder="My CLI"
              testID="host-terminal-agent-label"
            />
          </If>
          <If when={isNew()}>
            <SwitchRow
              label={t("navigator-agents-field-enabled")}
              checked={draftEnabled()}
              disabled={props.saving()}
              testID="host-terminal-agent-enabled"
              onChange={(next) => draftEnabled.set(next)}
            />
          </If>
          <LabeledInput
            label={t("navigator-agents-field-executable")}
            value={draftExecutable()}
            onChange={(value) => draftExecutable.set(value)}
            disabled={props.saving()}
            mono
            placeholder={
              existing()?.defaultBin || t("navigator-agents-executable-placeholder")
            }
            testID="host-terminal-agent-executable"
          />
          <LabeledInput
            label={t("navigator-agents-field-args")}
            value={draftArgs()}
            onChange={(value) => draftArgs.set(value)}
            disabled={props.saving()}
            mono
            placeholder={t("navigator-agents-args-inline-placeholder")}
            testID="host-terminal-agent-args"
          />
          <EnvEditor
            entries={draftEnv}
            setEntries={(entries) => draftEnv.set(entries)}
            disabled={props.saving}
          />
        </View>

        <View class="flex-row items-center justify-between gap-2">
          <If
            when={existing() !== null && existing()?.kind === "custom"}
            else={<View class="flex-1" />}
          >
            <DeleteButton
              disabled={props.saving}
              onConfirm={() => {
                const current = existing();
                if (current) props.onDelete(current.id);
              }}
            />
          </If>
          <Button
            testID="host-terminal-agent-save"
            variant="primary"
            size="sm"
            loading={props.saving()}
            disabled={props.saving()}
            label={t("navigator-agents-save")}
            onPress={save}
          />
        </View>
      </If>
    </View>
  );
}

function DetailLoading(props: { show: boolean }) {
  return (
    <If when={props.show}>
      <View class="flex-row items-center justify-center gap-2 rounded-[13px] bg-card border border-border/50 px-4 py-5">
        <Spinner size={14} tintColor={token("icon")} />
        <Text class={`${TYPE.secondary} text-muted-foreground`}>
          {t("workspace-loading")}
        </Text>
      </View>
    </If>
  );
}
