import { Icon, TYPE, unifiedMonoFontStack } from "@morino/kit";
import { Canvas, Scroll, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { tr } from "../state/i18n";
import type { HostContext } from "@morino/sdk";
import type { TopologyNodeDto } from "../state/types";
import { branchLaneToken, colorToken, GIT_DIM } from "../shared/tokens";

const TWO_PI = Math.PI * 2;
const MAX_DOTS = 10;

interface DotPoint {
  frac: number;
  isMerge: boolean;
}

interface LaneLayout {
  node: TopologyNodeDto;
  ink: string;
  fork: { parentIdx: number; frac: number } | null;
  dots: DotPoint[];
  startFrac: number;
  endFrac: number;
}

function computeLaneLayouts(nodes: TopologyNodeDto[]): LaneLayout[] {
  if (nodes.length === 0) return [];

  // Ordinal rank-based X scale over sorted deduplicated timestamps (matches Rust topology.rs).
  const timeSet = new Set<number>();
  for (const n of nodes) {
    for (const c of n.commits) timeSet.add(c.committedAt);
    if (n.base) timeSet.add(n.base.committedAt);
    timeSet.add(n.tip.committedAt);
  }
  const times = Array.from(timeSet).sort((a, b) => a - b);
  const rankByTime = new Map<number, number>();
  times.forEach((t, idx) => rankByTime.set(t, idx));
  const denom = Math.max(1, times.length - 1);
  const fraction = (t: number) =>
    times.length <= 1 ? 1 : (rankByTime.get(t) ?? 0) / denom;

  const indexByRef = new Map<string, number>();
  nodes.forEach((n, i) => indexByRef.set(n.branch.reference, i));

  const root = nodes[0]!;
  const rootCommitOids = new Set(root.commits.map((c) => c.oid));
  const earliestChildFork = new Map<number, number>();

  const partial = nodes.map((node, i) => {
    const parentIdx = node.parent ? indexByRef.get(node.parent) : undefined;
    let fork: { parentIdx: number; frac: number } | null = null;
    if (parentIdx !== undefined && parentIdx !== i && node.base) {
      fork = { parentIdx, frac: fraction(node.base.committedAt) };
    } else if (i > 0) {
      let bestTime = -Infinity;
      for (const c of node.commits) {
        if (rootCommitOids.has(c.oid) && c.committedAt > bestTime) {
          bestTime = c.committedAt;
        }
      }
      if (bestTime > -Infinity) {
        fork = { parentIdx: 0, frac: fraction(bestTime) };
      }
    }

    if (fork) {
      const prev = earliestChildFork.get(fork.parentIdx);
      if (prev === undefined || fork.frac < prev) {
        earliestChildFork.set(fork.parentIdx, fork.frac);
      }
    }

    // Only plot commits strictly newer than the fork point, always keeping tip.
    const candidates: DotPoint[] = [];
    for (const c of node.commits) {
      const frac = fraction(c.committedAt);
      if (!fork || frac > fork.frac) {
        candidates.push({ frac, isMerge: c.parents.length > 1 });
      }
    }
    candidates.push({
      frac: fraction(node.tip.committedAt),
      isMerge: node.tip.parents.length > 1,
    });
    candidates.sort((a, b) => a.frac - b.frac);

    const deduped: DotPoint[] = [];
    for (const dot of candidates) {
      const prev = deduped[deduped.length - 1];
      if (prev && prev.frac === dot.frac) {
        prev.isMerge = prev.isMerge || dot.isMerge;
      } else {
        deduped.push({ ...dot });
      }
    }

    let dots = deduped;
    if (dots.length > MAX_DOTS) {
      const last = dots.length - 1;
      dots = Array.from({ length: MAX_DOTS }, (_, k) =>
        dots[Math.floor((k * last) / (MAX_DOTS - 1))]!,
      );
    }

    return {
      node,
      ink: colorToken(branchLaneToken(node.branch.reference)),
      fork,
      dots,
    };
  });

  // Extend every parent lane spine back to its earliest child fork so no curve floats.
  return partial.map((item, i) => {
    const firstDot = item.dots[0]?.frac ?? 0;
    const lastDot = item.dots[item.dots.length - 1]?.frac ?? firstDot;
    const childFork = earliestChildFork.get(i);
    return {
      ...item,
      startFrac: childFork !== undefined ? Math.min(firstDot, childFork) : firstDot,
      endFrac: lastDot,
    };
  });
}

/**
 * Wide-mode horizontal branch map drawn on a native `<Canvas>` beside
 * clickable branch labels, using ordinal rank-based commit spacing so every
 * fork curve connects cleanly to its parent branch spine.
 */
export function TopologyMapCanvas(props: {
  host: HostContext;
  nodes: () => TopologyNodeDto[];
  selectedBranch: () => string | null;
  onSelectBranch: (ref: string) => void;
}) {
  const rowH = GIT_DIM.topologyMapRowHeight;
  const totalHeight = () => Math.max(rowH, props.nodes().length * rowH);

  return (
    <Scroll testID="git-branch-map" class="flex-1 min-w-0 min-h-0" scrollbar={false}>
      <View class="flex-row w-full min-w-0" style={{ height: totalHeight() }}>
        {/* Left branch labels */}
        <View
          class="flex-col flex-none border-r border-border/45"
          style={{ width: "28%", minWidth: 168, maxWidth: 320 }}
        >
          <Each of={props.nodes()} key={(n) => n.branch.reference}>
            {(node) => {
              const selected = () => props.selectedBranch() === node().branch.reference;
              const dotColor = () => branchLaneToken(node().branch.reference);
              const ahead = () => node().ahead ?? 0;
              const behind = () => node().behind ?? 0;
              const hasDelta = () => ahead() > 0 || behind() > 0;
              return (
                <BaseButton
                  selected={selected()}
                  onPress={() => props.onSelectBranch(node().branch.reference)}
                  class="flex-row items-center gap-1.5 px-3 min-w-0 transition-colors duration-100 ease-out hover:bg-foreground/5 active:bg-foreground/8 selected:bg-selected-row"
                  style={{ height: rowH }}
                >
                  <View
                    class="w-[7px] h-[7px] rounded-full flex-none"
                    style={{ backgroundColor: colorToken(dotColor()) }}
                  />
                  <Icon
                    name={node().branch.remote ? "cloud" : "git-branch"}
                    size={12}
                    tintColor={token(selected() ? "icon-active" : "icon")}
                  />
                  <Text
                    class={`flex-1 min-w-0 truncate ${TYPE.secondary} ${
                      selected() ? "font-semibold text-foreground" : "text-muted-foreground"
                    }`}
                    style={{ fontFamily: unifiedMonoFontStack(), numberOfLines: 1 }}
                  >
                    {node().branch.name}
                  </Text>
                  <If
                    when={node().branch.current}
                    else={
                      <If when={hasDelta()}>
                        <Text
                          class={`${TYPE.caption} text-muted-foreground flex-none`}
                          style={{ fontVariant: ["tabular-nums"], numberOfLines: 1 }}
                        >
                          {`↑${ahead()} ↓${behind()}`}
                        </Text>
                      </If>
                    }
                  >
                    <View class="h-[16px] px-1.5 rounded-[4px] bg-primary/15 items-center justify-center flex-none">
                      <Text
                        class={`${TYPE.caption} font-semibold text-primary`}
                        style={{ numberOfLines: 1 }}
                      >
                        {tr(props.host, "git-head-tag")}
                      </Text>
                    </View>
                  </If>
                </BaseButton>
              );
            }}
          </Each>
        </View>

        {/* Right horizontal branch timeline canvas */}
        <View
          class="flex-1 min-w-[200px]"
          onPress={(e) => {
            const idx = Math.floor(e.position.y / rowH);
            const target = props.nodes()[idx];
            if (target) props.onSelectBranch(target.branch.reference);
          }}
        >
          <Canvas
            style={{ width: "100%", height: totalHeight() }}
            draw={(cx, size) => {
              const nodes = props.nodes();
              if (nodes.length === 0) return;

              const activeRef = props.selectedBranch();
              const layouts = computeLaneLayouts(nodes);
              const padX = 20;
              const usableW = Math.max(10, size.width - padX * 2);
              const xFor = (frac: number) => padX + frac * usableW;
              const yForRow = (i: number) => i * rowH + rowH / 2;
              const paneColor = colorToken("pane");
              const primaryColor = colorToken("primary");
              const selectedBg = colorToken("selected-row");
              const guideColor = colorToken("border");

              // Pass 1: seamless selected row band and horizontal lane guides.
              layouts.forEach((lane, i) => {
                if (activeRef === lane.node.branch.reference) {
                  cx.globalAlpha = 0.45;
                  cx.fillStyle = selectedBg;
                  cx.fillRect(0, i * rowH, size.width, rowH);
                }
                const y = yForRow(i);
                cx.globalAlpha = 0.28;
                cx.strokeStyle = guideColor;
                cx.lineWidth = 1;
                cx.beginPath();
                cx.moveTo(0, y);
                cx.lineTo(size.width, y);
                cx.stroke();
              });

              // Pass 2: fork curves and continuous horizontal branch spines.
              cx.globalAlpha = 1;
              cx.lineWidth = 2;
              cx.lineCap = "round";
              cx.lineJoin = "round";

              layouts.forEach((lane, i) => {
                const y = yForRow(i);
                const spineStartX = xFor(lane.startFrac);
                const spineEndX = xFor(lane.endFrac);

                if (lane.fork && lane.fork.parentIdx !== i) {
                  const py = yForRow(lane.fork.parentIdx);
                  const forkX = xFor(lane.fork.frac);
                  const firstDotX = xFor(lane.dots[0]?.frac ?? lane.startFrac);
                  const midX = (forkX + firstDotX) * 0.5;
                  cx.strokeStyle = lane.ink;
                  cx.beginPath();
                  cx.moveTo(forkX, py);
                  cx.bezierCurveTo(midX, py, midX, y, firstDotX, y);
                  cx.stroke();

                  // Fork anchor ring on the parent lane.
                  cx.beginPath();
                  cx.arc(forkX, py, 3, 0, TWO_PI);
                  cx.fillStyle = paneColor;
                  cx.fill();
                  cx.strokeStyle = lane.ink;
                  cx.lineWidth = 1.5;
                  cx.stroke();
                  cx.lineWidth = 2;
                }

                if (spineEndX > spineStartX) {
                  cx.strokeStyle = lane.ink;
                  cx.beginPath();
                  cx.moveTo(spineStartX, y);
                  cx.lineTo(spineEndX, y);
                  cx.stroke();
                }
              });

              // Pass 3: commit dots, merge rings, and tip/HEAD halo.
              layouts.forEach((lane, i) => {
                const y = yForRow(i);
                const lastIdx = lane.dots.length - 1;
                const isSelected = activeRef === lane.node.branch.reference;
                const isHead = lane.node.branch.current;

                lane.dots.forEach((dot, dIdx) => {
                  const cxPos = xFor(dot.frac);
                  const isTip = dIdx === lastIdx;
                  const radius = isTip ? 4.5 : 3.8;
                  cx.beginPath();
                  cx.arc(cxPos, y, radius, 0, TWO_PI);
                  if (dot.isMerge) {
                    cx.fillStyle = paneColor;
                    cx.fill();
                    cx.strokeStyle = lane.ink;
                    cx.lineWidth = 2;
                    cx.stroke();
                  } else {
                    cx.fillStyle = lane.ink;
                    cx.fill();
                  }

                  if (isTip && (isSelected || isHead)) {
                    cx.beginPath();
                    cx.lineWidth = 1.6;
                    cx.strokeStyle = isHead ? primaryColor : lane.ink;
                    cx.arc(cxPos, y, 7.5, 0, TWO_PI);
                    cx.stroke();
                    cx.lineWidth = 2;
                  }
                });
              });
            }}
          />
        </View>
      </View>
    </Scroll>
  );
}
