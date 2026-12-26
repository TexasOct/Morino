import { Canvas } from "nsh";
import type { LaneRowDto } from "../state/types";
import { colorToken, GIT_DIM, laneColorToken } from "../shared/tokens";

const TWO_PI = Math.PI * 2;

export function graphRailWidth(maxLane: number): number {
  const count = Math.max(1, Math.min(GIT_DIM.maxLanes, maxLane + 1));
  return GIT_DIM.lanesInset * 2 + (count - 1) * GIT_DIM.laneStep + 8;
}

/**
 * Per-row native 2D Canvas rendering Rust-computed commit graph lanes,
 * vertical passing rails, cubic bezier parent curves, merge rings, and HEAD halos.
 */
export function CommitGraphCanvas(props: {
  lane: LaneRowDto;
  isMerge: boolean;
  isHead: boolean;
  isSelected: boolean;
  width: number;
  height?: number;
}) {
  const h = () => props.height ?? GIT_DIM.graphRowHeight;
  const xFor = (lane: number) =>
    GIT_DIM.lanesInset + Math.min(GIT_DIM.maxLanes - 1, lane) * GIT_DIM.laneStep;

  return (
    <Canvas
      class="flex-none"
      style={{ width: props.width, height: h() }}
      draw={(cx, size) => {
        const midY = size.height / 2;
        const originX = xFor(props.lane.lane);
        const ink = (colorIndex: number) => colorToken(laneColorToken(colorIndex));

        cx.lineWidth = 2;
        cx.lineCap = "round";
        cx.lineJoin = "round";

        // Passing vertical rails.
        for (const rail of props.lane.rails) {
          const rx = xFor(rail.lane);
          cx.beginPath();
          cx.strokeStyle = ink(rail.color);
          cx.moveTo(rx, 0);
          cx.lineTo(rx, size.height);
          cx.stroke();
        }

        // Incoming stub from above.
        if (props.lane.incoming) {
          cx.beginPath();
          cx.strokeStyle = ink(props.lane.color);
          cx.moveTo(originX, 0);
          cx.lineTo(originX, midY);
          cx.stroke();
        }

        // Outgoing connections to parents.
        for (const parent of props.lane.parents) {
          const px = xFor(parent.lane);
          cx.beginPath();
          cx.strokeStyle = ink(parent.color);
          cx.moveTo(originX, midY);
          if (parent.lane === props.lane.lane) {
            cx.lineTo(px, size.height);
          } else {
            cx.bezierCurveTo(
              originX,
              midY + 8,
              px,
              size.height - 8,
              px,
              size.height,
            );
          }
          cx.stroke();
        }

        // Commit dot (hollow for merge, filled otherwise).
        cx.beginPath();
        cx.arc(originX, midY, 3.3, 0, TWO_PI);
        if (props.isMerge) {
          cx.fillStyle = colorToken("pane");
          cx.fill();
          cx.strokeStyle = ink(props.lane.color);
          cx.stroke();
        } else {
          cx.fillStyle = ink(props.lane.color);
          cx.fill();
        }

        // Outer halo for HEAD or currently selected commit.
        if (props.isHead || props.isSelected) {
          cx.beginPath();
          cx.lineWidth = 1.5;
          cx.strokeStyle = props.isHead ? colorToken("primary") : ink(props.lane.color);
          cx.arc(originX, midY, 5.4, 0, TWO_PI);
          cx.stroke();
        }
      }}
    />
  );
}
