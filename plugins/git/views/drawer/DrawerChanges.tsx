import { Icon, ICON_SIZE, isTouchCompact, Spinner, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { signal, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { tr, trCount } from "../state/i18n";
import { updateGitPane } from "../state/store";
import type { GitSetupStep, GitSnapshotDto } from "../state/types";
import { ChangeTree } from "../shared/ChangeTree";
import { SetupView } from "../shared/SetupView";

export interface DrawerChangesProps {
  host: HostContext;
  workspaceKey: () => string | null;
  snapshot: () => GitSnapshotDto;
  requestedStep: () => GitSetupStep | null;
  onClearRequested: () => void;
}

export function DrawerChanges(props: DrawerChangesProps) {
  const collapsedGroups = signal<Record<string, boolean>>({});
  const toggleGroup = (id: string) => {
    collapsedGroups.update((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const showOfflineEmpty = () => {
    const snap = props.snapshot();
    return (
      snap.presence.kind === "unknown" &&
      !snap.displayedRepository &&
      props.host.daemon.linkPhase() === "disconnected"
    );
  };
  const needsSetup = () => {
    const snap = props.snapshot();
    if (props.requestedStep() !== null) return true;
    if (snap.presence.kind === "unknown") return false;
    if (!snap.displayedRepository) return true;
    return snap.setupStep !== null;
  };
  const showLoading = () => {
    const snap = props.snapshot();
    if (showOfflineEmpty()) return false;
    return (
      (snap.overviewPending && !snap.head && snap.statusGroups.length === 0) ||
      (snap.presence.kind === "unknown" &&
        !snap.displayedRepository &&
        props.host.daemon.linkPhase() !== "disconnected")
    );
  };
  const nonEmptyGroups = () =>
    props.snapshot().statusGroups.filter((group) => group.count > 0);
  const isClean = () =>
    props.snapshot().displayedRepository &&
    props.snapshot().statusCounts.total === 0 &&
    !props.snapshot().overviewPending;

  return (
    <View class="flex-col min-w-0 w-full gap-2 pb-4">
      <If when={showLoading()}>
        <View class="flex-row items-center justify-center py-8">
          <Spinner size={16} tintColor={token("icon")} />
        </View>
      </If>

      <If when={showOfflineEmpty()}>
        <View
          testID="git-drawer-offline-empty"
          class="flex-col items-center gap-2 py-8 px-4"
        >
          <View
            class={`rounded-full bg-foreground/6 items-center justify-center ${
              isTouchCompact() ? "h-[44px] w-[44px]" : "h-[32px] w-[32px]"
            }`}
          >
            <Icon name="git-branch" size={ICON_SIZE.lg()} tintColor={token("muted-foreground")} />
          </View>
          <Text
            class={`${
              isTouchCompact() ? TYPE.bodySmall : TYPE.secondary
            } text-muted-foreground text-center`}
          >
            {tr(props.host, "shell-not-connected")}
          </Text>
        </View>
      </If>

      <If when={!showLoading() && !showOfflineEmpty() && needsSetup()}>
        <SetupView
          host={props.host}
          workspaceKey={props.workspaceKey}
          snapshot={props.snapshot}
          requestedStep={props.requestedStep}
          onClearRequested={props.onClearRequested}
        />
      </If>

      <If when={props.snapshot().displayedRepository && !props.requestedStep()}>
        <If when={isClean()}>
          <View class="flex-col items-center gap-2 py-8">
            <View
              class={`rounded-full bg-status-done/15 items-center justify-center ${
                isTouchCompact() ? "h-[44px] w-[44px]" : "h-[32px] w-[32px]"
              }`}
            >
              <Icon name="check" size={ICON_SIZE.lg()} tintColor={token("status-done")} />
            </View>
            <Text class={`${isTouchCompact() ? TYPE.bodySmall : TYPE.secondary} text-muted-foreground`}>
              {tr(props.host, "git-clean")}
            </Text>
          </View>
        </If>

        <Each of={nonEmptyGroups()} key={(g) => g.id}>
          {(group) => {
            const expanded = () => !collapsedGroups()[group().id];
            return (
              <View class="flex-col min-w-0 w-full">
                <BaseButton
                  testID={`git-drawer-group-${group().id}`}
                  accessibilityState={{ expanded: expanded() }}
                  onPress={() => toggleGroup(group().id)}
                  class={`flex-row items-center gap-1.5 rounded-[6px] hover:bg-foreground/6 ${
                    isTouchCompact() ? "min-h-[40px] px-3.5" : "h-[26px] px-2.5"
                  }`}
                >
                  <Icon
                    name={expanded() ? "chevron-down" : "chevron-right"}
                    size={ICON_SIZE.xs()}
                    tintColor={token("icon")}
                  />
                  <Text
                    class={`${
                      isTouchCompact() ? TYPE.secondary : TYPE.caption
                    } font-semibold text-muted-foreground`}
                  >
                    {trCount(props.host, group().titleKey, group().count)}
                  </Text>
                </BaseButton>
                <If when={expanded()}>
                  <View class="px-1.5">
                    <ChangeTree
                      host={props.host}
                      rows={() => group().rows}
                      interactive={false}
                      mobile={isTouchCompact()}
                      onToggleFolder={(key) =>
                        updateGitPane(props.workspaceKey(), { toggleFoldPath: key })
                      }
                    />
                  </View>
                </If>
              </View>
            );
          }}
        </Each>
      </If>
    </View>
  );
}
