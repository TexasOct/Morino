import { FileIcon, FolderIcon, Icon, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import { Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { changeLabelKey, tr } from "../state/i18n";
import type { ChangeRowDto } from "../state/types";
import { LineStats } from "./GitPills";
import { changeCode, changeToken, colorToken, GIT_DIM } from "./tokens";

export interface ChangeTreeProps {
  host: HostContext;
  rows: () => ChangeRowDto[];
  selectedKey?: () => string | null;
  interactive?: boolean;
  showStatusCode?: boolean;
  mobile?: boolean;
  testIDPrefix?: string;
  onToggleFolder: (key: string) => void;
  onSelectFile?: (row: ChangeRowDto) => void;
}

function TreeGuides(props: { depth: number; mobile: boolean }) {
  const slots = () => Array.from({ length: props.depth }, (_, i) => i);
  const w = () => (props.mobile ? GIT_DIM.mobileTreeDepth : GIT_DIM.treeDepth);
  return (
    <If when={props.depth > 0}>
      <View class="flex-row h-full flex-none">
        <Each of={slots()} key={(i) => String(i)}>
          {() => (
            <View class="relative h-full flex-none" style={{ width: w() }}>
              <View
                class="absolute top-0 bottom-0 bg-border/65"
                style={{ left: w() - 1, width: 1 }}
              />
            </View>
          )}
        </Each>
      </View>
    </If>
  );
}

/**
 * Shared compressed directory/file change tree used in both the drawer Changes
 * tab (read-only files) and the tiled Inspector / Worktree panels (selectable).
 */
export function ChangeTree(props: ChangeTreeProps) {
  const rowHeight = () =>
    props.mobile ? GIT_DIM.mobileRowHeight : GIT_DIM.treeRowHeight;
  const iconSize = () => (props.mobile ? 18 : 14);

  return (
    <View class="flex-col min-w-0 w-full">
      <Each of={props.rows()} key={(row) => row.key}>
        {(row) => {
          const isSelected = () =>
            Boolean(
              !row().directory &&
                props.selectedKey &&
                props.selectedKey() === row().key,
            );
          const colorTok = () => changeToken(row().change);
          const content = (
            <View
              class="flex-row items-center min-w-0 w-full"
              style={{ height: rowHeight() }}
            >
              <TreeGuides depth={row().depth} mobile={Boolean(props.mobile)} />
              <If
                when={row().directory}
                else={
                  <If
                    when={Boolean(props.interactive && props.onSelectFile)}
                    else={
                      <View
                        accessibilityLabel={`${tr(props.host, changeLabelKey(row().change))} · ${row().key}`}
                        role="text"
                        class="flex-1 flex-row items-center gap-1.5 min-w-0 h-full px-2 rounded-[6px]"
                      >
                        <View class="w-[14px] flex-none" />
                        <FileIcon name={row().name} size={iconSize()} />
                        <Text
                          class={`flex-1 min-w-0 truncate ${props.mobile ? TYPE.mobileUi : TYPE.secondary}`}
                          style={{
                            color: colorToken(colorTok()),
                            numberOfLines: 1,
                          }}
                        >
                          {row().name}
                        </Text>
                        <LineStats lines={row().lines} compact={props.mobile} />
                        <If when={Boolean(props.showStatusCode)}>
                          <Text
                            class={`${TYPE.caption} font-semibold flex-none w-[14px] text-right`}
                            style={{
                              color: colorToken(colorTok()),
                              fontVariant: ["tabular-nums"],
                            }}
                          >
                            {row().statusCode ?? changeCode(row().change)}
                          </Text>
                        </If>
                      </View>
                    }
                  >
                    <BaseButton
                      testID={
                        props.testIDPrefix
                          ? `${props.testIDPrefix}-file-${row().key}`
                          : undefined
                      }
                      selected={isSelected()}
                      accessibilityLabel={`${tr(props.host, changeLabelKey(row().change))} · ${row().key}`}
                      onPress={() => props.onSelectFile?.(row())}
                      class="flex-1 flex-row items-center gap-1.5 min-w-0 h-full px-2 rounded-[6px] transition-colors duration-100 ease-out hover:bg-foreground/6 active:bg-foreground/10 selected:bg-selected-row"
                    >
                      <View class="w-[14px] flex-none" />
                      <FileIcon name={row().name} size={iconSize()} />
                      <Text
                        class={`flex-1 min-w-0 truncate ${props.mobile ? TYPE.mobileUi : TYPE.secondary} ${
                          isSelected() ? "font-medium" : ""
                        }`}
                        style={{
                          color: colorToken(colorTok()),
                          numberOfLines: 1,
                        }}
                      >
                        {row().name}
                      </Text>
                      <LineStats lines={row().lines} compact={props.mobile} />
                      <If when={Boolean(props.showStatusCode)}>
                        <Text
                          class={`${TYPE.caption} font-semibold flex-none w-[14px] text-right`}
                          style={{
                            color: colorToken(colorTok()),
                            fontVariant: ["tabular-nums"],
                          }}
                        >
                          {row().statusCode ?? changeCode(row().change)}
                        </Text>
                      </If>
                    </BaseButton>
                  </If>
                }
              >
                <BaseButton
                  testID={
                    props.testIDPrefix
                      ? `${props.testIDPrefix}-dir-${row().key}`
                      : undefined
                  }
                  accessibilityState={{ expanded: row().expanded }}
                  accessibilityLabel={row().name}
                  onPress={() => props.onToggleFolder(row().key)}
                  class="flex-1 flex-row items-center gap-1.5 min-w-0 h-full px-2 rounded-[6px] transition-colors duration-100 ease-out hover:bg-foreground/6 active:bg-foreground/10"
                >
                  <View class="w-[14px] h-[14px] items-center justify-center flex-none">
                    <Icon
                      name={row().expanded ? "chevron-down" : "chevron-right"}
                      size={12}
                      tintColor={token("muted-foreground")}
                    />
                  </View>
                  <FolderIcon
                    name={row().name}
                    expanded={row().expanded}
                    size={iconSize()}
                  />
                  <Text
                    class={`flex-1 min-w-0 truncate text-muted-foreground ${
                      props.mobile ? TYPE.mobileUi : TYPE.secondary
                    }`}
                    style={{ numberOfLines: 1 }}
                  >
                    {row().name}
                  </Text>
                  <If when={!row().expanded}>
                    <LineStats lines={row().lines} compact={props.mobile} />
                  </If>
                </BaseButton>
              </If>
            </View>
          );
          return content;
        }}
      </Each>
    </View>
  );
}
