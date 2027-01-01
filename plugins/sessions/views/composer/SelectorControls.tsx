import {
  AgentIcon,
  GLASS_CLASS,
  glassOverlayStyle,
  glassPopupMacos,
  glassShadow,
  Icon,
  isTouchCompact,
  MOTION_CLASS,
  scaleUiFont,
  scaleUiRole,
  Spinner,
  TYPE,
} from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import {
  effect,
  Keyboard,
  keyboardFrame,
  safeArea,
  Scroll,
  signal,
  Text,
  token,
  View,
  windowSize,
} from "nsh";
import { Button as BaseButton, Input, Popover, Sheet, Slider } from "nsh/base";
import { trCommon, trSession } from "../state/i18n";
import { dispatchSessionCommand } from "../state/store";
import type {
  ActionResultDto,
  SelectorsSnapshotDto,
  SettingChoiceDto,
  SettingControlDto,
} from "../state/types";

const SEARCH_THRESHOLD = 6;
const AGENT_OPTION_PREFIX = "session-agent-option-";

function slotSupportsSearch(slot: SelectorSlot): boolean {
  return slot === "model";
}

function agentBrandKey(choice: Pick<SettingChoiceDto, "id" | "label">): string {
  const id = choice.id.startsWith(AGENT_OPTION_PREFIX)
    ? choice.id.slice(AGENT_OPTION_PREFIX.length)
    : choice.id;
  return id || choice.label;
}

function selectedAgentBrandKey(control: SettingControlDto): string {
  const selected = control.choices.find((c) => c.selected);
  return selected ? agentBrandKey(selected) : control.value;
}

type SelectorSlot = "agent" | "model" | "thinking" | "options";

type MobileSheetPage =
  | { kind: "overview" }
  | { kind: "choices"; slot: "agent" | "model" }
  | { kind: "optionGroup"; group: string | null };

interface PendingThinking {
  requestedId: string;
  previousValue: string;
  sessionKeyJson: string;
  priorStatus: string;
}

function selectedLabelFor(control: SettingControlDto, fallback: string): string {
  const selected = control.choices.find((c) => c.selected);
  return selected?.label || control.value || fallback;
}

function matchesChoiceQuery(query: string, choice: SettingChoiceDto): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  return (
    choice.label.toLowerCase().includes(q) ||
    choice.id.toLowerCase().includes(q) ||
    (choice.description?.toLowerCase().includes(q) ?? false) ||
    (choice.group?.toLowerCase().includes(q) ?? false)
  );
}

function groupChoices(
  choices: SettingChoiceDto[],
): Array<{ group: string | null; items: SettingChoiceDto[] }> {
  const out: Array<{ group: string | null; items: SettingChoiceDto[] }> = [];
  for (const choice of choices) {
    const key = choice.group ?? null;
    const found = out.find((g) => g.group === key);
    if (found) found.items.push(choice);
    else out.push({ group: key, items: [choice] });
  }
  return out;
}

function CountPill(props: { count: number }) {
  return (
    <View class="flex-none rounded-full bg-foreground/7 px-[6px] py-[1px]">
      <Text
        class="text-[11px] leading-[15px] text-muted-foreground"
        style={scaleUiFont(11, 15, { fontVariant: ["tabular-nums"] })}
      >
        {String(props.count)}
      </Text>
    </View>
  );
}

function DesktopSettingPicker(props: {
  sessionKeyJson: () => string;
  slot: SelectorSlot;
  label: string;
  control: () => SettingControlDto;
  selectorsEnabled?: () => boolean;
  showAgentIcon?: boolean;
  leadingAgentKey?: () => string | null;
  isPill?: boolean;
  host?: HostContext;
}) {
  const open = signal(false);
  const query = signal("");
  const leadingAgent = () => props.leadingAgentKey?.() ?? null;

  const isDisabled = () =>
    (props.selectorsEnabled ? !props.selectorsEnabled() : false) ||
    !props.control().enabled ||
    props.control().loading;

  const showSearch = () =>
    slotSupportsSearch(props.slot) && props.control().choices.length >= SEARCH_THRESHOLD;

  const filteredChoices = () => {
    const activeQuery = showSearch() ? query() : "";
    return props.control().choices.filter((c) => matchesChoiceQuery(activeQuery, c));
  };

  const groupedChoices = () => groupChoices(filteredChoices());
  const selectedLabel = () => selectedLabelFor(props.control(), props.label);
  const showGroupHeaders = () =>
    props.slot !== "options" || groupedChoices().length > 1;
  const popupWidthClass = () => {
    const choices = props.control().choices;
    const hasDesc = choices.some((c) => Boolean(c.description));
    const hasVisibleGroup =
      showGroupHeaders() && choices.some((c) => Boolean(c.group));
    if (props.slot === "model" && (showSearch() || hasDesc || hasVisibleGroup)) {
      return "w-[264px]";
    }
    if (hasDesc || hasVisibleGroup) {
      return "w-[232px]";
    }
    return "w-[208px]";
  };

  const pickerBody = () => (
    <View class="flex-col w-full">
      <If when={showSearch()}>
        <View class="flex-col">
          <View class="h-[32px] w-full flex-row items-center gap-2 rounded-[9px] bg-glass-fill focus-within:bg-glass-fill-hover px-2.5 transition-colors duration-[110ms] ease-out motion-reduce:transition-none">
            <Icon name="search" size={13} tintColor={token("muted-foreground")} />
            <Input
              testID={`session-picker-search-${props.slot}`}
              value={query()}
              placeholder={trSession("session-model-search", undefined, props.host)}
              onChange={(e) => query.set(e.value)}
              style={{ ...scaleUiFont(12.5, 18), placeholderColor: token("muted-foreground") }}
              class="flex-1 min-w-0 bg-transparent text-[12.5px] leading-[18px] text-foreground placeholder:text-muted-foreground outline-none"
            />
            <If when={query().length > 0}>
              <BaseButton
                accessibilityLabel={trCommon(props.host, "common-close", "Clear")}
                onPress={() => query.set("")}
                class="w-[18px] h-[18px] flex-none items-center justify-center rounded-full bg-foreground/10 hover:bg-foreground/18"
              >
                <Icon name="close" size={10} tintColor={token("muted-foreground")} />
              </BaseButton>
            </If>
          </View>
          <View class="h-px bg-border/45 mx-1 my-[4px]" />
        </View>
      </If>
      <Scroll
        class="max-h-[280px]"
        contentClass="gap-[2px]"
        fadingEdgeLength={{ start: 10, end: 10 }}
      >
        <If when={filteredChoices().length === 0}>
          <Text class={`${TYPE.secondary} text-muted-foreground px-2 py-3 text-center`} style={scaleUiRole("secondary")}>
            {trSession("session-models-no-match", undefined, props.host)}
          </Text>
        </If>
        <Each of={groupedChoices().map((g, idx) => ({ ...g, idx }))} key={(g) => g.group ?? "__default__"}>
          {(group) => (
            <View class="flex-col gap-[2px]">
              <If when={showGroupHeaders() && props.slot === "options" && group().idx > 0}>
                <View class="h-px bg-border/45 mx-1 my-[3px]" />
              </If>
              <If when={showGroupHeaders() && Boolean(group().group)}>
                <Text
                  class={`px-2.5 ${!showSearch() && group().idx === 0 ? "pt-1" : "pt-2"} pb-1 text-[10.5px] leading-[13px] font-medium text-muted-foreground`}
                  style={scaleUiFont(10.5, 13)}
                >
                  {group().group ?? ""}
                </Text>
              </If>
              <Each of={group().items} key={(c) => c.id}>
                {(choice) => (
                  <BaseButton
                    testID={`session-picker-opt-${props.slot}-${choice().id}`}
                    selected={choice().selected}
                    disabled={!choice().enabled}
                    onPress={() => {
                      dispatchSessionCommand(
                        {
                          type: "composerSelectSetting",
                          sessionKeyJson: props.sessionKeyJson(),
                          slot: props.slot,
                          choiceId: choice().id,
                        },
                        props.host,
                      );
                      open.set(false);
                      query.set("");
                    }}
                    class={`w-full flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6px] disabled:opacity-45 focus-visible:outline-2 focus-visible:outline-ring ${MOTION_CLASS.row} ${
                      choice().selected
                        ? "bg-selected-row"
                        : "hover:bg-glass-fill-hover focus:bg-glass-fill-hover active:bg-glass-fill-hover"
                    }`}
                  >
                    <If when={Boolean(props.showAgentIcon)}>
                      <View class="flex-none items-center justify-center">
                        <AgentIcon name={agentBrandKey(choice())} size={15} />
                      </View>
                    </If>
                    <View class="flex-1 min-w-0 flex-col items-start gap-[2px]">
                      <Text
                        class={`${TYPE.pickerOption} w-full truncate ${
                          choice().selected
                            ? "font-medium text-foreground"
                            : "text-popover-foreground/90"
                        }`}
                        style={scaleUiRole("pickerOption", { numberOfLines: 1 })}
                      >
                        {choice().label}
                      </Text>
                      <If when={Boolean(choice().description)}>
                        <Text
                          class={`${TYPE.caption} w-full text-muted-foreground truncate`}
                          style={scaleUiRole("caption", { numberOfLines: 1 })}
                        >
                          {choice().description ?? ""}
                        </Text>
                      </If>
                    </View>
                    <If when={choice().selected}>
                      <View class="flex-none items-center justify-center">
                        <Icon name="check" size={14} tintColor={token("primary")} />
                      </View>
                    </If>
                  </BaseButton>
                )}
              </Each>
            </View>
          )}
        </Each>
      </Scroll>
    </View>
  );

  const triggerClass = () => {
    if (props.isPill) {
      return `h-[28px] flex-row items-center gap-1.5 px-2.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`;
    }
    const padClass = leadingAgent() ? "pl-1.5 pr-2.5" : "px-2.5";
    return `h-[28px] flex-row items-center gap-1 rounded-full ${padClass} ${
      open() ? "bg-foreground/9" : "bg-transparent hover:bg-foreground/6"
    } ${MOTION_CLASS.button}`;
  };

  return (
    <Popover
      open={open()}
      onOpenChange={(e) => {
        open.set(e.open);
        if (!e.open) query.set("");
      }}
      placement="top"
      align="start"
      offset={6}
      popupClass={`${popupWidthClass()} rounded-[14px] p-[6px] ${MOTION_CLASS.menuPopup}`}
      popupStartingClass={MOTION_CLASS.menuStartingUp}
      popupEndingClass={MOTION_CLASS.menuEndingUp}
      popupStyle={glassOverlayStyle("popover")}
      popupMacos={glassPopupMacos()}
      trigger={
        <BaseButton
          testID={`session-picker-${props.slot}`}
          accessibilityLabel={`${props.label}: ${selectedLabel()}`}
          disabled={isDisabled()}
          class={`${triggerClass()} disabled:opacity-45 focus-visible:outline-2 focus-visible:outline-ring`}
          style={props.isPill ? { boxShadow: glassShadow() } : undefined}
        >
          <If when={props.control().loading}>
            <Spinner size={12} />
          </If>
          <If when={!props.control().loading && Boolean(props.showAgentIcon)}>
            <AgentIcon name={selectedAgentBrandKey(props.control())} size={14} />
          </If>
          <If when={!props.control().loading && !props.showAgentIcon && Boolean(leadingAgent())}>
            <View
              testID="session-composer-agent-mark"
              class="flex-none items-center justify-center"
            >
              <AgentIcon name={leadingAgent() ?? ""} size={15} />
            </View>
          </If>
          <If when={!props.control().loading && props.slot === "thinking"}>
            <Icon name="brain" size={14} tintColor={token("icon")} />
          </If>
          <Text
            class={`text-[12.5px] leading-[18px] max-w-[160px] truncate ${
              props.slot === "model" || props.isPill || open()
                ? "text-foreground"
                : "text-muted-foreground"
            }`}
            style={scaleUiFont(12.5, 18, { numberOfLines: 1 })}
          >
            {selectedLabel()}
          </Text>
          <View class={`${MOTION_CLASS.chevron} ${open() ? "rotate-180" : "rotate-0"}`}>
            <Icon name="chevron-down" size={12} tintColor={token("icon")} />
          </View>
        </BaseButton>
      }
    >
      {pickerBody()}
    </Popover>
  );
}

/**
 * Consolidated mobile Agent / Model / Thinking / Options bottom sheet,
 * ported 1-to-1 from the original Rust `mobile_sheet.rs` design:
 * flush-bottom `Sheet` with rounded top corners, grabber, circular back/close
 * header buttons, card rows with count pills, and stepped Thinking `Slider`
 * with tick marks and active badge.
 */
function MobileUnifiedSelector(props: {
  sessionKeyJson: () => string;
  selectors: () => SelectorsSnapshotDto;
  agentMarkKey?: () => string | null;
  host?: HostContext;
}) {
  const open = signal(false);
  const page = signal<MobileSheetPage>({ kind: "overview" });
  const query = signal("");
  const dragIdx = signal<number | null>(null);
  const pendingThinking = signal<PendingThinking | null>(null);
  const effectiveAgentKey = () =>
    (props.selectors().agent
      ? selectedAgentBrandKey(props.selectors().agent!)
      : null) ||
    props.agentMarkKey?.() ||
    null;

  effect(() => {
    const pending = pendingThinking();
    if (!pending) return;
    const currentKey = props.sessionKeyJson();
    const s = props.selectors();
    const ctrl = s.thinking;
    const waiting =
      currentKey === pending.sessionKeyJson &&
      (!s.status || s.status === pending.priorStatus) &&
      Boolean(
        ctrl &&
          !ctrl.error &&
          (ctrl.loading ||
            (ctrl.value === pending.previousValue &&
              ctrl.choices.some((c) => c.id === pending.requestedId && !c.selected))),
      );
    if (!waiting) {
      queueMicrotask(() => {
        const cur = pendingThinking();
        if (
          cur &&
          cur.requestedId === pending.requestedId &&
          cur.sessionKeyJson === pending.sessionKeyJson
        ) {
          pendingThinking.set(null);
        }
      });
    }
  });

  const hasAny = () => {
    const s = props.selectors();
    return Boolean(s.agent || s.model || s.thinking || (s.options && s.options.choices.length > 0));
  };

  const reset = () => {
    page.set({ kind: "overview" });
    query.set("");
    dragIdx.set(null);
    pendingThinking.set(null);
  };

  const closeSheet = () => {
    open.set(false);
    reset();
  };

  const displayLabel = () => {
    const s = props.selectors();
    if (s.model?.loading) {
      return trSession("composer-loading-choices", undefined, props.host);
    }
    if (s.model && s.model.value.trim()) {
      return selectedLabelFor(s.model, s.model.value);
    }
    if (s.agent && s.agent.value.trim()) {
      return selectedLabelFor(s.agent, s.agent.value);
    }
    if (s.thinking && s.thinking.value.trim()) {
      return selectedLabelFor(s.thinking, s.thinking.value);
    }
    return trSession("composer-agent-settings", undefined, props.host);
  };

  const selectChoice = (slot: SelectorSlot, choiceId: string): ActionResultDto =>
    dispatchSessionCommand(
      {
        type: "composerSelectSetting",
        sessionKeyJson: props.sessionKeyJson(),
        slot,
        choiceId,
      },
      props.host,
    );

  const sheetTitle = () => {
    const p = page();
    if (p.kind === "overview") return trSession("composer-agent-settings", undefined, props.host);
    if (p.kind === "choices" && p.slot === "agent") {
      return trSession("workspace-draft-agent", undefined, props.host);
    }
    if (p.kind === "choices" && p.slot === "model") {
      return trSession("workspace-draft-model", undefined, props.host);
    }
    if (p.kind === "optionGroup") {
      return p.group ?? trCommon(props.host, "settings-title", "Settings");
    }
    return trSession("composer-agent-settings", undefined, props.host);
  };

  const thinkingActiveIndex = (ctrl: SettingControlDto) => {
    const d = dragIdx();
    if (d !== null && d >= 0 && d < ctrl.choices.length) return d;
    const pending = pendingThinking();
    if (pending && pending.sessionKeyJson === props.sessionKeyJson()) {
      const pendingIdx = ctrl.choices.findIndex((c) => c.id === pending.requestedId);
      if (pendingIdx >= 0) return pendingIdx;
    }
    const found = ctrl.choices.findIndex((c) => c.selected);
    return found >= 0 ? found : 0;
  };

  const commitThinking = (ctrl: SettingControlDto, rawValue: number) => {
    const idx = Math.max(0, Math.min(ctrl.choices.length - 1, Math.round(rawValue)));
    const choice = ctrl.choices[idx];
    if (choice && choice.enabled && !choice.selected) {
      pendingThinking.set({
        requestedId: choice.id,
        previousValue: ctrl.value,
        sessionKeyJson: props.sessionKeyJson(),
        priorStatus: props.selectors().status ?? "",
      });
      selectChoice("thinking", choice.id);
    }
    dragIdx.set(null);
  };

  const currentChoiceContext = (): {
    slot: "agent" | "model" | "options";
    control: SettingControlDto;
    groupFilter?: string | null;
  } | null => {
    const s = props.selectors();
    const p = page();
    if (p.kind === "choices" && p.slot === "agent" && s.agent) {
      return { slot: "agent", control: s.agent };
    }
    if (p.kind === "choices" && p.slot === "model" && s.model) {
      return { slot: "model", control: s.model };
    }
    if (p.kind === "optionGroup" && s.options) {
      return { slot: "options", control: s.options, groupFilter: p.group };
    }
    return null;
  };

  const renderThinkingCard = (ctrl: () => SettingControlDto) => {
    const choices = () => ctrl().choices;
    const count = () => choices().length;
    const activeIdx = () => thinkingActiveIndex(ctrl());
    const activeLabel = () => {
      const c = choices()[activeIdx()];
      return c?.label || ctrl().value;
    };
    const allDisabled = () =>
      Boolean(props.selectors().model?.loading) ||
      ctrl().loading ||
      choices().every((c) => !c.enabled);

    return (
      <View
        testID="mobile-sheet-thinking-card"
        class="w-full min-w-0 flex-col rounded-[16px] border-[0.5px] border-glass-edge bg-card/90 p-[14px] gap-[10px]"
        style={{ boxShadow: glassShadow() }}
      >
        <View class="flex-row items-center gap-2">
          <Icon name="brain" size={18} tintColor={token("icon-active")} />
          <Text class={`${TYPE.mobileUi} font-medium text-foreground`} style={scaleUiRole("mobileUi")}>
            {trSession("workspace-draft-thinking", undefined, props.host)}
          </Text>
          <View class="flex-1 min-w-0" />
          <View
            testID="mobile-sheet-thinking-badge"
            class="flex-none rounded-full bg-primary/14 px-[10px] py-[2px]"
          >
            <Text class={`${TYPE.secondary} font-semibold text-primary`} style={scaleUiRole("secondary")}>
              {activeLabel()}
            </Text>
          </View>
        </View>

        <If
          when={count() >= 2}
          else={
            <If when={choices().length > 0}>
              <Text class={`${TYPE.secondary} text-muted-foreground`} style={scaleUiRole("secondary")}>
                {choices()[0]?.label ?? ""}
              </Text>
            </If>
          }
        >
          <View class="flex-col gap-1">
            <View class="relative w-full h-[44px]">
              <View
                testID="mobile-sheet-thinking-ticks"
                class="absolute inset-0 px-[12px]"
                style={{ pointerEvents: "none" }}
              >
                <View class="relative w-full h-full">
                  <Each of={choices().map((c, idx) => ({ id: c.id, idx }))} key={(t) => t.id}>
                    {(tick) => {
                      const frac = () =>
                        count() > 1 ? (tick().idx / (count() - 1)) * 100 : 0;
                      const filled = () => tick().idx <= activeIdx();
                      return (
                        <View
                          class={`absolute w-[2px] h-[10px] rounded-full ${
                            filled() ? "bg-primary/65" : "bg-foreground/18"
                          }`}
                          style={{
                            top: "50%",
                            left: `${frac()}%`,
                            transform: [{ translateX: -1 }, { translateY: -5 }],
                          }}
                        />
                      );
                    }}
                  </Each>
                </View>
              </View>

              <Slider
                testID="mobile-sheet-thinking-slider"
                min={0}
                max={Math.max(1, count() - 1)}
                step={1}
                value={activeIdx()}
                disabled={allDisabled()}
                accessibilityLabel={trSession("workspace-draft-thinking", undefined, props.host)}
                trackClass="w-full h-[44px] px-[12px] justify-center"
                indicatorClass="w-full h-[5px] rounded-full bg-foreground/10"
                rangeClass="h-full rounded-full bg-primary"
                thumbClass="w-[22px] h-[22px] rounded-full bg-control-thumb shadow-sm border border-border/55"
                onChange={(e) => {
                  const v = Array.isArray(e.value) ? e.value[0] : e.value;
                  dragIdx.set(Math.round(v));
                }}
                onChangeEnd={(e) => {
                  const v = Array.isArray(e.value) ? e.value[0] : e.value;
                  commitThinking(ctrl(), v);
                }}
              />
            </View>

            <If
              when={count() <= 6}
              else={
                <View
                  testID="mobile-sheet-thinking-stops"
                  class="w-full flex-row items-center justify-between"
                >
                  <Text class={`${TYPE.secondary} text-muted-foreground`} style={scaleUiRole("secondary")}>
                    {choices()[0]?.label ?? ""}
                  </Text>
                  <Text class={`${TYPE.secondary} text-muted-foreground`} style={scaleUiRole("secondary")}>
                    {choices()[count() - 1]?.label ?? ""}
                  </Text>
                </View>
              }
            >
              <View
                testID="mobile-sheet-thinking-stops"
                class="w-full flex-row items-center px-[12px]"
              >
                <Each of={choices().map((c, idx) => ({ ...c, idx }))} key={(c) => c.id}>
                  {(stop) => {
                    const isActive = () => activeIdx() === stop().idx;
                    const isEdge = () =>
                      stop().idx === 0 || stop().idx + 1 === count();
                    const alignClass = () =>
                      stop().idx === 0
                        ? "justify-start"
                        : stop().idx + 1 === count()
                          ? "justify-end"
                          : "justify-center";
                    return (
                      <BaseButton
                        testID="mobile-sheet-thinking-stop"
                        disabled={allDisabled() || !stop().enabled}
                        onPress={() => commitThinking(ctrl(), stop().idx)}
                        style={{ flexGrow: isEdge() ? 0.5 : 1, flexBasis: 0 }}
                        class={`min-w-0 min-h-[28px] px-[2px] flex-row items-center rounded-[6px] ${alignClass()}`}
                      >
                        <Text
                          class={`${TYPE.secondary} truncate ${
                            isActive()
                              ? "font-semibold text-primary"
                              : "text-muted-foreground"
                          }`}
                          style={scaleUiRole("secondary", { numberOfLines: 1 })}
                        >
                          {stop().label}
                        </Text>
                      </BaseButton>
                    );
                  }}
                </Each>
              </View>
            </If>
          </View>
        </If>
      </View>
    );
  };

  const renderOptionsCard = (ctrl: () => SettingControlDto) => {
    const groups = () => groupChoices(ctrl().choices);
    const useDrilldown = () => groups().length > 1 || ctrl().choices.length > 3;

    return (
      <View
        testID="mobile-sheet-options-card"
        class="w-full min-w-0 flex-col rounded-[16px] border-[0.5px] border-glass-edge bg-card/90 overflow-hidden"
        style={{ boxShadow: glassShadow() }}
      >
        <If
          when={useDrilldown()}
          else={
            <View class="flex-col p-[14px] gap-2">
              <Each of={groups()} key={(g) => g.group ?? "__default__"}>
                {(group) => (
                  <View class="flex-col gap-1">
                    <Text class="text-[11px] font-medium text-muted-foreground px-1" style={scaleUiFont(11, 15)}>
                      {group().group ?? trCommon(props.host, "settings-title", "Settings")}
                    </Text>
                    <Each of={group().items} key={(c) => c.id}>
                      {(choice) => (
                        <BaseButton
                          disabled={!choice().enabled}
                          onPress={() => selectChoice("options", choice().id)}
                          class={`w-full min-h-[46px] flex-row items-center gap-2.5 rounded-[12px] px-3 py-2 ${
                            choice().selected
                              ? "bg-primary/12"
                              : "hover:bg-foreground/5 active:bg-foreground/8"
                          }`}
                        >
                          <View class="flex-1 min-w-0 flex-col items-start">
                            <Text class={`${TYPE.mobileUi} text-foreground truncate`} style={scaleUiRole("mobileUi")}>
                              {choice().label}
                            </Text>
                            <If when={Boolean(choice().description)}>
                              <Text class={`${TYPE.mobileMeta} text-muted-foreground truncate`} style={scaleUiRole("mobileMeta")}>
                                {choice().description ?? ""}
                              </Text>
                            </If>
                          </View>
                          <If when={choice().selected}>
                            <Icon name="check" size={16} tintColor={token("primary")} />
                          </If>
                        </BaseButton>
                      )}
                    </Each>
                  </View>
                )}
              </Each>
            </View>
          }
        >
          <Each of={groups().map((g, idx) => ({ ...g, idx }))} key={(g) => g.group ?? "__default__"}>
            {(group) => {
              const heading = () =>
                group().group ?? trCommon(props.host, "settings-title", "Settings");
              const selectedLbl = () =>
                group().items.find((c) => c.selected)?.label ?? "";
              return (
                <>
                  <If when={group().idx > 0}>
                    <View class="w-full h-px bg-border/45" />
                  </If>
                  <BaseButton
                    testID="mobile-sheet-option-group-row"
                    onPress={() => {
                      query.set("");
                      page.set({ kind: "optionGroup", group: group().group });
                    }}
                    class="w-full min-h-[52px] flex-row items-center gap-3 px-[14px] py-[10px] hover:bg-foreground/5 active:bg-foreground/8"
                  >
                    <Text class={`${TYPE.mobileUi} font-medium text-foreground flex-none`} style={scaleUiRole("mobileUi")}>
                      {heading()}
                    </Text>
                    <View class="flex-1 min-w-0 flex-row items-center justify-end gap-1.5">
                      <Text
                        class={`${TYPE.mobileUi} min-w-0 shrink text-right text-muted-foreground truncate`}
                        style={scaleUiRole("mobileUi", { numberOfLines: 1 })}
                      >
                        {selectedLbl()}
                      </Text>
                      <If when={group().items.length > 4}>
                        <CountPill count={group().items.length} />
                      </If>
                      <Icon name="chevron-right" size={13} tintColor={token("icon")} />
                    </View>
                  </BaseButton>
                </>
              );
            }}
          </Each>
        </If>
      </View>
    );
  };

interface MobileChoiceContext {
  slot: "agent" | "model" | "options";
  control: SettingControlDto;
  groupFilter?: string | null;
}

function MobileChoiceList(props: {
  context: () => MobileChoiceContext | null;
  selectorsEnabled: () => boolean;
  query: () => string;
  onQueryChange: (next: string) => void;
  onSelect: (slot: "agent" | "model" | "options", choiceId: string, alreadySelected: boolean) => void;
  host?: HostContext;
}) {
  const slot = () => props.context()?.slot ?? "model";
  const isLoading = () => Boolean(props.context()?.control.loading);
  const controlEnabled = () =>
    props.selectorsEnabled() && Boolean(props.context()?.control.enabled);
  const baseItems = () => {
    const ctx = props.context();
    if (!ctx) return [];
    return ctx.groupFilter !== undefined
      ? ctx.control.choices.filter((c) => (c.group ?? null) === ctx.groupFilter)
      : ctx.control.choices;
  };
  const showSearch = () =>
    slotSupportsSearch(slot()) && baseItems().length >= SEARCH_THRESHOLD;
  const filtered = () => {
    const activeQuery = showSearch() ? props.query() : "";
    return baseItems().filter((c) => matchesChoiceQuery(activeQuery, c));
  };
  const grouped = () => groupChoices(filtered());
  const showGroupHeaders = () => props.context()?.groupFilter === undefined;

  return (
    <View class="flex-1 min-h-0 flex-col">
      <If when={showSearch()}>
        <View class="px-[16px] pt-[12px] pb-[4px] flex-none">
          <View class="h-[42px] w-full flex-row items-center gap-2 rounded-[12px] bg-foreground/6 focus-within:bg-foreground/9 px-3 transition-colors duration-[110ms] ease-out motion-reduce:transition-none">
            <Icon name="search" size={15} tintColor={token("muted-foreground")} />
            <Input
              testID={`session-picker-search-${slot()}`}
              value={props.query()}
              placeholder={trSession("session-model-search", undefined, props.host)}
              onChange={(e) => props.onQueryChange(e.value)}
              style={{ ...scaleUiRole("mobileUi"), placeholderColor: token("muted-foreground") }}
              class={`flex-1 min-w-0 bg-transparent ${TYPE.mobileUi} text-foreground placeholder:text-muted-foreground`}
            />
            <If when={props.query().length > 0}>
              <BaseButton
                accessibilityLabel={trCommon(props.host, "common-close", "Clear")}
                onPress={() => props.onQueryChange("")}
                class="w-[22px] h-[22px] flex-none items-center justify-center rounded-full bg-foreground/10 active:bg-foreground/18"
              >
                <Icon name="close" size={12} tintColor={token("muted-foreground")} />
              </BaseButton>
            </If>
          </View>
        </View>
      </If>

      <Scroll
        class="flex-1 min-h-0"
        contentClass="px-[16px] py-[12px] gap-[12px]"
        fadingEdgeLength={{ start: 8, end: 8 }}
      >
        <If when={isLoading() && baseItems().length === 0}>
          <View class="flex-row items-center justify-center gap-2 py-6">
            <Spinner size={14} />
            <Text class={`${TYPE.mobileMeta} text-muted-foreground`} style={scaleUiRole("mobileMeta")}>
              {trSession("composer-loading-choices", undefined, props.host)}
            </Text>
          </View>
        </If>
        <If when={!(isLoading() && baseItems().length === 0) && grouped().length === 0}>
          <Text class={`${TYPE.mobileMeta} text-muted-foreground px-2 py-4 text-center`} style={scaleUiRole("mobileMeta")}>
            {trSession("session-models-no-match", undefined, props.host)}
          </Text>
        </If>
        <Each of={grouped()} key={(g) => g.group ?? "__default__"}>
          {(group) => (
            <View class="flex-col gap-1">
              <If when={showGroupHeaders() && Boolean(group().group)}>
                <Text class="text-[11px] font-medium text-muted-foreground px-2 pt-1 pb-0.5" style={scaleUiFont(11, 15)}>
                  {group().group ?? ""}
                </Text>
              </If>
              <Each of={group().items} key={(c) => c.id}>
                {(choice) => (
                  <BaseButton
                    testID={`session-picker-opt-${slot()}-${choice().id}`}
                    disabled={!controlEnabled() || isLoading() || !choice().enabled}
                    onPress={() => props.onSelect(slot(), choice().id, choice().selected)}
                    class={`w-full min-h-[48px] flex-row items-center gap-2.5 rounded-[12px] px-3 py-2 disabled:opacity-45 ${MOTION_CLASS.row} ${
                      choice().selected
                        ? "bg-selected-row"
                        : "hover:bg-foreground/5 active:bg-foreground/8"
                    }`}
                  >
                    <If when={slot() === "agent"}>
                      <AgentIcon name={agentBrandKey(choice())} size={18} />
                    </If>
                    <View class="flex-1 min-w-0 flex-col items-start gap-[2px]">
                      <Text
                        class={`${TYPE.mobileUi} ${choice().selected ? "font-medium" : ""} text-foreground truncate`}
                        style={scaleUiRole("mobileUi", { numberOfLines: 1 })}
                      >
                        {choice().label}
                      </Text>
                      <If when={Boolean(choice().description)}>
                        <Text
                          class={`${TYPE.mobileMeta} text-muted-foreground truncate`}
                          style={scaleUiRole("mobileMeta", { numberOfLines: 1 })}
                        >
                          {choice().description ?? ""}
                        </Text>
                      </If>
                    </View>
                    <If when={choice().selected}>
                      <View class="flex-none items-center justify-center">
                        <Icon name="check" size={16} tintColor={token("primary")} />
                      </View>
                    </If>
                  </BaseButton>
                )}
              </Each>
            </View>
          )}
        </Each>
      </Scroll>
    </View>
  );
}

  const sheetHeight = () => {
    const avail = Math.max(260, windowSize().height - keyboardFrame().height);
    return Math.round(Math.max(280, Math.min(620, avail * 0.68)));
  };

  return (
    <If when={hasAny()}>
      <View class="flex-1 min-w-0 flex-row items-center">
        <BaseButton
          testID="mobile-agent-settings-trigger"
          accessibilityLabel={`${trSession("composer-agent-settings", undefined, props.host)}: ${displayLabel()}`}
          onPress={() => {
            Keyboard.dismiss();
            reset();
            open.set(true);
          }}
          class={`h-[34px] max-w-full flex-row items-center gap-[6px] px-2.5 ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
          style={{ boxShadow: glassShadow() }}
        >
          <If when={Boolean(props.selectors().model?.loading)}>
            <Spinner size={13} />
          </If>
          <If when={!props.selectors().model?.loading && Boolean(effectiveAgentKey())}>
            <View
              testID="session-composer-agent-mark"
              class="flex-none items-center justify-center"
            >
              <AgentIcon name={effectiveAgentKey() ?? ""} size={15} />
            </View>
          </If>
          <Text
            class="min-w-0 shrink truncate text-[13.5px] leading-[18px] font-medium text-foreground/85"
            style={scaleUiFont(13.5, 18, { numberOfLines: 1 })}
          >
            {displayLabel()}
          </Text>
          <If when={!props.selectors().model?.loading}>
            <Icon name="chevron-down" size={12} tintColor={token("icon")} />
          </If>
        </BaseButton>

        <Sheet
          open={open()}
          side="bottom"
          closeOnEscape
          closeOnBackdropPress
          closeOnSwipe
          grabber
          grabberClass="w-full pt-2 pb-1 items-center justify-center"
          grabberContent={
            <View class="w-[36px] h-[4px] rounded-full bg-border" />
          }
          backdropClass="bg-black/40"
          popupClass="flex-col w-full rounded-t-[24px] rounded-b-none overflow-hidden"
          popupStyle={glassOverlayStyle("sheet", {
            height: sheetHeight(),
            maxHeight: Math.round(windowSize().height * (keyboardFrame().height > 0 ? 0.92 : 0.85)),
          })}
          accessibilityLabel={trSession("composer-agent-settings", undefined, props.host)}
          onOpenChange={(e) => {
            open.set(e.open);
            if (!e.open) reset();
          }}
        >
          <View
            testID="mobile-agent-settings-sheet"
            class="flex-1 flex-col w-full min-h-0"
            style={{
              paddingBottom:
                keyboardFrame().height > 0 ? 8 : Math.max(16, safeArea().bottom),
            }}
          >
            <View class="flex-row flex-none items-center justify-between px-[16px] py-[8px] gap-2">
              <View class="flex-row items-center flex-1 min-w-0 gap-2">
                <If when={page().kind !== "overview"}>
                  <BaseButton
                    testID="mobile-agent-settings-back"
                    accessibilityLabel={trCommon(props.host, "shell-back", "Back")}
                    onPress={() => {
                      page.set({ kind: "overview" });
                      query.set("");
                    }}
                    class={`w-[36px] h-[36px] flex-none items-center justify-center ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
                    style={{ boxShadow: glassShadow() }}
                  >
                    <Icon name="chevron-left" size={16} tintColor={token("icon")} />
                  </BaseButton>
                </If>
                <If when={page().kind === "overview" && Boolean(effectiveAgentKey())}>
                  <AgentIcon name={effectiveAgentKey() ?? ""} size={18} />
                </If>
                <Text
                  class={`${TYPE.mobileBarTitle} font-semibold text-foreground truncate`}
                  style={scaleUiRole("mobileBarTitle", { numberOfLines: 1 })}
                >
                  {sheetTitle()}
                </Text>
              </View>
              <BaseButton
                testID="mobile-agent-settings-close"
                accessibilityLabel={trSession("session-list-close", undefined, props.host)}
                onPress={closeSheet}
                class={`w-[36px] h-[36px] flex-none items-center justify-center ${GLASS_CLASS.pill} ${MOTION_CLASS.iconButton}`}
                style={{ boxShadow: glassShadow() }}
              >
                <Icon name="close" size={16} tintColor={token("icon")} />
              </BaseButton>
            </View>

            <View class="w-full h-px bg-border/45 flex-none" />

            <If when={page().kind === "overview"}>
              <Scroll class="flex-1 min-h-0" contentClass="px-[16px] pt-[14px] pb-[8px] gap-[12px]">
                <If when={Boolean(props.selectors().agent)}>
                  <BaseButton
                    testID="mobile-sheet-agent-row"
                    accessibilityLabel={trSession("workspace-draft-agent", undefined, props.host)}
                    onPress={() => {
                      query.set("");
                      page.set({ kind: "choices", slot: "agent" });
                    }}
                    class={`w-full min-h-[52px] flex-row items-center gap-3 rounded-[16px] border-[0.5px] border-glass-edge bg-card/90 px-[14px] py-[10px] hover:bg-card active:bg-foreground/6 ${MOTION_CLASS.row}`}
                    style={{ boxShadow: glassShadow() }}
                  >
                    <Icon name="layers" size={18} tintColor={token("icon")} />
                    <Text class={`${TYPE.mobileUi} font-medium text-foreground flex-none`} style={scaleUiRole("mobileUi")}>
                      {trSession("workspace-draft-agent", undefined, props.host)}
                    </Text>
                    <View class="flex-1 min-w-0 flex-row items-center justify-end gap-1.5">
                      <AgentIcon
                        name={selectedAgentBrandKey(props.selectors().agent!)}
                        size={15}
                      />
                      <Text
                        class={`${TYPE.mobileUi} min-w-0 shrink text-right text-muted-foreground truncate`}
                        style={scaleUiRole("mobileUi", { numberOfLines: 1 })}
                      >
                        {selectedLabelFor(
                          props.selectors().agent!,
                          props.selectors().agent!.value,
                        )}
                      </Text>
                      <If when={props.selectors().agent!.choices.length > 4}>
                        <CountPill count={props.selectors().agent!.choices.length} />
                      </If>
                      <Icon name="chevron-right" size={13} tintColor={token("icon")} />
                    </View>
                  </BaseButton>
                </If>

                <If when={Boolean(props.selectors().model)}>
                  <BaseButton
                    testID="mobile-sheet-model-row"
                    accessibilityLabel={trSession("workspace-draft-model", undefined, props.host)}
                    onPress={() => {
                      query.set("");
                      page.set({ kind: "choices", slot: "model" });
                    }}
                    class={`w-full min-h-[52px] flex-row items-center gap-3 rounded-[16px] border-[0.5px] border-glass-edge bg-card/90 px-[14px] py-[10px] hover:bg-card active:bg-foreground/6 ${MOTION_CLASS.row}`}
                    style={{ boxShadow: glassShadow() }}
                  >
                    <Text class={`${TYPE.mobileUi} font-medium text-foreground flex-none`} style={scaleUiRole("mobileUi")}>
                      {trSession("workspace-draft-model", undefined, props.host)}
                    </Text>
                    <View class="flex-1 min-w-0 flex-row items-center justify-end gap-1.5">
                      <If when={props.selectors().model!.loading}>
                        <Spinner size={13} />
                      </If>
                      <Text
                        class={`${TYPE.mobileUi} min-w-0 shrink text-right text-muted-foreground truncate`}
                        style={scaleUiRole("mobileUi", { numberOfLines: 1 })}
                      >
                        {props.selectors().model!.loading
                          ? trSession("composer-loading-choices", undefined, props.host)
                          : selectedLabelFor(
                              props.selectors().model!,
                              props.selectors().model!.value,
                            )}
                      </Text>
                      <If when={props.selectors().model!.choices.length > 4}>
                        <CountPill count={props.selectors().model!.choices.length} />
                      </If>
                      <Icon name="chevron-right" size={13} tintColor={token("icon")} />
                    </View>
                  </BaseButton>
                </If>

                <If when={Boolean(props.selectors().thinking)}>
                  {renderThinkingCard(() => props.selectors().thinking!)}
                </If>

                <If when={Boolean(props.selectors().options && props.selectors().options!.choices.length > 0)}>
                  {renderOptionsCard(() => props.selectors().options!)}
                </If>
              </Scroll>
            </If>

            <If when={page().kind !== "overview"}>
              <MobileChoiceList
                context={currentChoiceContext}
                selectorsEnabled={() => props.selectors().enabled}
                query={query}
                onQueryChange={(next) => query.set(next)}
                onSelect={(slot, choiceId, alreadySelected) => {
                  if (alreadySelected) {
                    page.set({ kind: "overview" });
                    query.set("");
                    return;
                  }
                  const res = selectChoice(slot, choiceId);
                  if (res.ok) {
                    page.set({ kind: "overview" });
                    query.set("");
                  }
                }}
                host={props.host}
              />
            </If>
          </View>
        </Sheet>
      </View>
    </If>
  );
}

/** Agent pill floating above the composer card (desktop). */
export function AgentSelectorPill(props: {
  sessionKeyJson: () => string;
  selectors: () => SelectorsSnapshotDto;
  host?: HostContext;
}) {
  return (
    <If when={Boolean(props.selectors().agent)}>
      <DesktopSettingPicker
        sessionKeyJson={props.sessionKeyJson}
        slot="agent"
        label={trSession("session-agent-select", undefined, props.host)}
        control={() => props.selectors().agent!}
        selectorsEnabled={() => props.selectors().enabled}
        showAgentIcon
        isPill
        host={props.host}
      />
    </If>
  );
}

/** Connect / Retry banner when the runtime needs explicit connection. */
export function ConnectBanner(props: {
  sessionKeyJson: () => string;
  selectors: () => SelectorsSnapshotDto;
  host?: HostContext;
}) {
  return (
    <If when={Boolean(props.selectors().connect)}>
      <View
        testID="session-connect-banner"
        class={`flex-row items-center justify-between gap-2 border-[0.5px] border-glass-edge bg-card/90 px-3 py-2 ${
          isTouchCompact() ? "rounded-[16px]" : "rounded-[12px]"
        }`}
        style={{ boxShadow: glassShadow() }}
      >
        <View class="flex-row items-center gap-2 flex-1 min-w-0">
          <View class="w-[24px] h-[24px] flex-none items-center justify-center rounded-[7px] bg-foreground/7">
            <Icon name="server" size={13} tintColor={token("icon")} />
          </View>
          <Text class={`${TYPE.secondary} text-muted-foreground flex-1 min-w-0`} style={scaleUiRole("secondary")}>
            {props.selectors().connect?.error ||
              trSession(
                props.selectors().connect?.loading
                  ? "session-settings-connecting"
                  : "session-settings-connect",
                undefined,
                props.host,
              )}
          </Text>
        </View>
        <BaseButton
          testID="session-settings-connect-button"
          accessibilityLabel={trSession("session-settings-connect", undefined, props.host)}
          disabled={!props.selectors().connect?.enabled || Boolean(props.selectors().connect?.loading)}
          onPress={() => {
            dispatchSessionCommand(
              { type: "composerConnect", sessionKeyJson: props.sessionKeyJson() },
              props.host,
            );
          }}
          class={`flex-none flex-row items-center justify-center gap-1.5 rounded-full bg-primary px-3 ${MOTION_CLASS.button} ${
            isTouchCompact() ? "h-[32px]" : "h-[26px]"
          }`}
        >
          <If when={Boolean(props.selectors().connect?.loading)}>
            <Spinner size={12} tintColor={token("primary-foreground")} />
          </If>
          <Text class={`${TYPE.secondary} font-medium text-primary-foreground`} style={scaleUiRole("secondary")}>
            {trSession("session-settings-connect", undefined, props.host)}
          </Text>
        </BaseButton>
      </View>
    </If>
  );
}

/**
 * Model / Thinking / Options strip on desktop; single consolidated trigger +
 * bottom sheet on mobile phones/compact touch layouts.
 */
export function SelectorControls(props: {
  sessionKeyJson: () => string;
  selectors: () => SelectorsSnapshotDto;
  agentMarkKey?: () => string | null;
  host?: HostContext;
}) {
  const effectiveAgentKey = () =>
    (props.selectors().agent
      ? selectedAgentBrandKey(props.selectors().agent!)
      : null) ||
    props.agentMarkKey?.() ||
    null;

  return (
    <If
      when={isTouchCompact()}
      else={
        <View class="flex-1 min-w-0 flex-row flex-wrap items-center gap-1">
          <If when={Boolean(effectiveAgentKey()) && !props.selectors().agent && !props.selectors().model}>
            <View
              testID="session-composer-agent-mark"
              class="h-[24px] flex-none items-center justify-center pl-1 pr-0.5"
            >
              <AgentIcon name={effectiveAgentKey() ?? ""} size={15} />
            </View>
          </If>
          <If when={Boolean(props.selectors().model)}>
            <DesktopSettingPicker
              sessionKeyJson={props.sessionKeyJson}
              slot="model"
              label={trSession("session-model-select", { model: "" }, props.host)}
              control={() => props.selectors().model!}
              selectorsEnabled={() => props.selectors().enabled}
              leadingAgentKey={() => (!props.selectors().agent ? effectiveAgentKey() : null)}
              host={props.host}
            />
          </If>
          <If when={Boolean(props.selectors().thinking)}>
            <DesktopSettingPicker
              sessionKeyJson={props.sessionKeyJson}
              slot="thinking"
              label={trSession("session-thinking-select", { level: "" }, props.host)}
              control={() => props.selectors().thinking!}
              selectorsEnabled={() => props.selectors().enabled}
              host={props.host}
            />
          </If>
          <If when={Boolean(props.selectors().options && props.selectors().options!.choices.length > 0)}>
            <DesktopSettingPicker
              sessionKeyJson={props.sessionKeyJson}
              slot="options"
              label={trSession("composer-agent-settings", undefined, props.host)}
              control={() => props.selectors().options!}
              selectorsEnabled={() => props.selectors().enabled}
              host={props.host}
            />
          </If>
        </View>
      }
    >
      <MobileUnifiedSelector
        sessionKeyJson={props.sessionKeyJson}
        selectors={props.selectors}
        agentMarkKey={props.agentMarkKey}
        host={props.host}
      />
    </If>
  );
}
