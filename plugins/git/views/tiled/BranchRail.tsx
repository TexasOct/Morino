import { Icon, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { tr, trArgs } from "../state/i18n";
import type { BranchDto, GraphFilterDto, TagDto } from "../state/types";
import { GitIconButton } from "../shared/GitPills";
import { branchLaneToken, colorToken } from "../shared/tokens";

export interface BranchRailProps {
  host: HostContext;
  branches: () => BranchDto[];
  tags: () => TagDto[];
  filter: () => GraphFilterDto;
  onSelectBranch: (ref: string | null) => void;
  onSelectTag: (ref: string | null) => void;
}

export function BranchRail(props: BranchRailProps) {
  const searchOpen = signal(false);
  const query = signal("");
  const collapsed = signal<Record<string, boolean>>({});

  const matches = (name: string) => {
    const q = query().trim().toLowerCase();
    if (!q) return true;
    return name.toLowerCase().includes(q);
  };

  const localBranches = () =>
    props.branches().filter((b) => !b.remote && matches(b.name));
  const remoteGroups = () => {
    const groups = new Map<string, BranchDto[]>();
    for (const b of props.branches()) {
      if (!b.remote || !matches(b.name)) continue;
      const key = b.remoteGroup ?? "origin";
      const list = groups.get(key) ?? [];
      list.push(b);
      groups.set(key, list);
    }
    return Array.from(groups.entries()).sort(([a], [b]) => a.localeCompare(b));
  };
  const filteredTags = () => props.tags().filter((t) => matches(t.name));

  const toggleGroup = (key: string) => {
    collapsed.update((prev) => ({ ...prev, [key]: !prev[key] }));
  };
  const allCollapsed = () => Boolean(collapsed().local && collapsed().tags);
  const toggleAll = () => {
    if (allCollapsed()) {
      collapsed.set({});
    } else {
      const next: Record<string, boolean> = { local: true, tags: true };
      for (const [remote] of remoteGroups()) next[`remote:${remote}`] = true;
      collapsed.set(next);
    }
  };

  const isAllSelected = () => !props.filter().branch && !props.filter().tag;

  return (
    <View
      testID="git-branch-rail"
      class="flex-1 flex-col min-w-0 min-h-0 bg-pane border-r border-border/45"
    >
      <View class="h-[44px] flex-none flex-row items-center justify-between gap-1 px-2.5 border-b border-border/45">
        <Text class={`${TYPE.secondary} font-semibold text-foreground`}>
          {tr(props.host, "git-branches")}
        </Text>
        <View class="flex-row items-center gap-0.5">
          <GitIconButton
            testID="git-branches-search-toggle"
            icon="search"
            label={tr(props.host, "git-filter-branches")}
            selected={searchOpen()}
            onPress={() => {
              if (searchOpen()) query.set("");
              searchOpen.set(!searchOpen());
            }}
          />
          <GitIconButton
            testID="git-branches-toggle-all"
            icon={allCollapsed() ? "unfold" : "fold"}
            label={tr(props.host, allCollapsed() ? "git-expand-all" : "git-collapse-all")}
            onPress={toggleAll}
          />
        </View>
      </View>

      <If when={searchOpen()}>
        <View class="px-2 py-1.5 border-b border-border/40">
          <Input
            value={query()}
            placeholder={tr(props.host, "git-filter-branches")}
            onChange={({ value }) => query.set(value)}
            class="h-[26px] rounded-[7px] bg-inset px-2 text-[12px] text-foreground placeholder:text-muted-foreground border border-border/50"
            style={{ placeholderColor: token("muted-foreground"), caretColor: token("primary") }}
          />
        </View>
      </If>

      <Scroll class="flex-1 min-w-0 min-h-0" scrollbar={false} contentClass="p-1.5 gap-0.5">
        <BaseButton
          testID="git-branch-all"
          selected={isAllSelected()}
          onPress={() => props.onSelectBranch(null)}
          class="h-[28px] flex-row items-center gap-2 px-2 rounded-[6px] transition-colors duration-100 ease-out hover:bg-foreground/6 active:bg-foreground/10 selected:bg-selected-row"
        >
          <Icon name="git-all" size={13} tintColor={token(isAllSelected() ? "foreground" : "muted-foreground")} />
          <Text
            class={`${TYPE.secondary} flex-1 truncate ${
              isAllSelected() ? "font-medium text-foreground" : "text-muted-foreground"
            }`}
            style={{ numberOfLines: 1 }}
          >
            {tr(props.host, "git-all-branches")}
          </Text>
        </BaseButton>

        {/* Local branches */}
        <If when={localBranches().length > 0}>
          <BaseButton
            onPress={() => toggleGroup("local")}
            class="h-[24px] flex-row items-center gap-1 px-1.5 mt-1 rounded-[5px] hover:bg-foreground/5"
          >
            <Icon
              name={collapsed().local ? "chevron-right" : "chevron-down"}
              size={11}
              tintColor={token("muted-foreground")}
            />
            <Text class={`${TYPE.caption} font-semibold text-muted-foreground`}>
              {tr(props.host, "git-local-branches")}
            </Text>
          </BaseButton>
          <If when={!collapsed().local}>
            <Each of={localBranches()} key={(b) => b.reference}>
              {(branch) => {
                const selected = () => props.filter().branch === branch().reference;
                const dotTok = () => branchLaneToken(branch().reference);
                return (
                  <BaseButton
                    testID={`git-branch-item-${branch().name}`}
                    selected={selected()}
                    onPress={() => props.onSelectBranch(branch().reference)}
                    class="h-[26px] flex-row items-center gap-1.5 pl-4 pr-2 rounded-[6px] transition-colors duration-100 ease-out hover:bg-foreground/6 active:bg-foreground/10 selected:bg-selected-row"
                  >
                    <View
                      class="w-[6px] h-[6px] rounded-full flex-none"
                      style={{ backgroundColor: colorToken(dotTok()) }}
                    />
                    <Text
                      class={`${TYPE.secondary} flex-1 truncate ${
                        selected() || branch().current
                          ? "font-medium text-foreground"
                          : "text-muted-foreground"
                      }`}
                      style={{ numberOfLines: 1 }}
                    >
                      {branch().name}
                    </Text>
                    <If when={branch().current}>
                      <Icon name="check" size={12} tintColor={token("primary")} />
                    </If>
                  </BaseButton>
                );
              }}
            </Each>
          </If>
        </If>

        {/* Remote groups */}
        <Each of={remoteGroups()} key={([remote]) => remote}>
          {(entry) => {
            const remoteName = () => entry()[0];
            const list = () => entry()[1];
            const key = () => `remote:${remoteName()}`;
            return (
              <View class="flex-col mt-1">
                <BaseButton
                  onPress={() => toggleGroup(key())}
                  class="h-[24px] flex-row items-center gap-1 px-1.5 rounded-[5px] hover:bg-foreground/5"
                >
                  <Icon
                    name={collapsed()[key()] ? "chevron-right" : "chevron-down"}
                    size={11}
                    tintColor={token("muted-foreground")}
                  />
                  <Text class={`${TYPE.caption} font-semibold text-muted-foreground truncate`}>
                    {trArgs(props.host, "git-remote-group", { remote: remoteName() })}
                  </Text>
                </BaseButton>
                <If when={!collapsed()[key()]}>
                  <Each of={list()} key={(b) => b.reference}>
                    {(branch) => {
                      const selected = () => props.filter().branch === branch().reference;
                      return (
                        <BaseButton
                          selected={selected()}
                          onPress={() => props.onSelectBranch(branch().reference)}
                          class="h-[26px] flex-row items-center gap-1.5 pl-4 pr-2 rounded-[6px] transition-colors duration-100 ease-out hover:bg-foreground/6 active:bg-foreground/10 selected:bg-selected-row"
                        >
                          <Icon name="cloud" size={11} tintColor={token("muted-foreground")} />
                          <Text
                            class={`${TYPE.secondary} flex-1 truncate ${
                              selected() ? "font-medium text-foreground" : "text-muted-foreground"
                            }`}
                            style={{ numberOfLines: 1 }}
                          >
                            {branch().name.replace(`${remoteName()}/`, "")}
                          </Text>
                        </BaseButton>
                      );
                    }}
                  </Each>
                </If>
              </View>
            );
          }}
        </Each>

        {/* Tags */}
        <If when={filteredTags().length > 0}>
          <BaseButton
            onPress={() => toggleGroup("tags")}
            class="h-[24px] flex-row items-center gap-1 px-1.5 mt-1 rounded-[5px] hover:bg-foreground/5"
          >
            <Icon
              name={collapsed().tags ? "chevron-right" : "chevron-down"}
              size={11}
              tintColor={token("muted-foreground")}
            />
            <Text class={`${TYPE.caption} font-semibold text-muted-foreground`}>
              {tr(props.host, "git-tags")}
            </Text>
          </BaseButton>
          <If when={!collapsed().tags}>
            <Each of={filteredTags()} key={(t) => t.reference}>
              {(tag) => {
                const selected = () => props.filter().tag === tag().reference;
                const disabled = () => !tag().target;
                return (
                  <BaseButton
                    disabled={disabled()}
                    selected={selected()}
                    onPress={() => props.onSelectTag(tag().reference)}
                    class={`h-[26px] flex-row items-center gap-1.5 pl-4 pr-2 rounded-[6px] transition-colors duration-100 ease-out hover:bg-foreground/6 active:bg-foreground/10 selected:bg-selected-row ${disabled() ? "opacity-45" : ""}`}
                  >
                    <Icon name="tag" size={11} tintColor={token("git-modified")} />
                    <Text
                      class={`${TYPE.secondary} flex-1 truncate ${
                        selected() ? "font-medium text-foreground" : "text-muted-foreground"
                      }`}
                      style={{ numberOfLines: 1 }}
                    >
                      {tag().name}
                    </Text>
                  </BaseButton>
                );
              }}
            </Each>
          </If>
        </If>
      </Scroll>
    </View>
  );
}
