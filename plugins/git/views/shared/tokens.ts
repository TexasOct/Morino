import { token } from "nsh";

/**
 * Git-exclusive layout metrics, breakpoints, and semantic token mappings.
 * All colors resolve through `theme.json` semantic tokens (`git-*`).
 */

export type GitColorToken =
  | "git-added"
  | "git-modified"
  | "git-deleted"
  | "git-renamed"
  | "git-conflict"
  | "git-lane-blue"
  | "git-lane-violet"
  | "git-lane-green"
  | "git-lane-amber"
  | "git-lane-cyan"
  | "git-lane-rose";

export type GitUiColorToken =
  | GitColorToken
  | "foreground"
  | "muted-foreground"
  | "icon"
  | "icon-active"
  | "primary"
  | "pane"
  | "selected-row"
  | "border"
  | "status-done"
  | "status-warning"
  | "status-error";

export function colorToken(name: GitUiColorToken): string {
  const value = token(name);
  if (typeof value === "string" && value.length > 0) return value;
  const fallback = token("foreground");
  return typeof fallback === "string" && fallback.length > 0 ? fallback : "currentColor";
}

export const GIT_LANE_TOKENS: readonly GitColorToken[] = [
  "git-lane-blue",
  "git-lane-violet",
  "git-lane-green",
  "git-lane-amber",
  "git-lane-cyan",
  "git-lane-rose",
];

export const GIT_DIM = {
  treeDepth: 14,
  mobileTreeDepth: 18,
  treeRowHeight: 26,
  mobileRowHeight: 48,
  mobileRowTallHeight: 60,
  historyRowHeight: 50,
  graphRowHeight: 34,
  laneStep: 13,
  lanesInset: 10,
  maxLanes: 16,
  diffRowHeight: 22,
  diffLineNumberWidth: 40,
  diffPreviewDefaultRatio: 0.44,
  diffPreviewMin: 96,
  detailsMin: 236,
  branchRailMin: 182,
  branchRailMax: 340,
  inspectorMin: 282,
  inspectorMax: 510,
  timelineRowHeight: 56,
  topologyMapRowHeight: 42,
  topologyIndent: 18,
  topologyElbow: 21,
  topologyMaxDepth: 3,
  statGap: 6,
  toolbarIcon: 14,
  railDot: 9,
  footerHeight: 30,
  mobileFooterHeight: 36,
} as const;

export const GIT_BREAKPOINTS = {
  headerSelect: 290,
  headerTight: 355,
  headerLabel: 478,
  headerContextHide: 585,
  graphTable: 620,
  headerContextTight: 665,
  narrow: 760,
  graphHashColumn: 820,
  headerWorktreeShow: 865,
  wide: 1020,
} as const;

/** FNV-1a over the full ref so a branch keeps a stable color across reloads. */
export function branchLaneToken(fullRef: string): GitColorToken {
  let hash = 0xcbf29ce484222325n;
  const prime = 0x00000100000001b3n;
  const mask = 0xffffffffffffffffn;
  for (let i = 0; i < fullRef.length; i += 1) {
    hash ^= BigInt(fullRef.charCodeAt(i) & 0xff);
    hash = (hash * prime) & mask;
  }
  const index = Number(hash % BigInt(GIT_LANE_TOKENS.length));
  return GIT_LANE_TOKENS[index] ?? "git-lane-blue";
}

export function laneColorToken(index: number): GitColorToken {
  const safe = Math.abs(index) % GIT_LANE_TOKENS.length;
  return GIT_LANE_TOKENS[safe] ?? "git-lane-blue";
}

export function changeToken(
  change: string | null | undefined,
): GitColorToken | "foreground" {
  switch (change) {
    case "added":
    case "untracked":
      return "git-added";
    case "deleted":
      return "git-deleted";
    case "unmerged":
      return "git-conflict";
    case "renamed":
    case "copied":
      return "git-renamed";
    case "modified":
    case "typeChanged":
      return "git-modified";
    default:
      return "foreground";
  }
}

export function changeCode(change: string | null | undefined): string {
  switch (change) {
    case "added":
      return "A";
    case "deleted":
      return "D";
    case "renamed":
      return "R";
    case "copied":
      return "C";
    case "typeChanged":
      return "T";
    case "unmerged":
      return "U";
    case "untracked":
      return "?";
    default:
      return "M";
  }
}

export function stripRefPrefix(fullRef: string): string {
  if (fullRef.startsWith("refs/heads/")) return fullRef.slice("refs/heads/".length);
  if (fullRef.startsWith("refs/remotes/")) return fullRef.slice("refs/remotes/".length);
  if (fullRef.startsWith("refs/tags/")) return fullRef.slice("refs/tags/".length);
  return fullRef;
}

export function initialsOf(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length === 0) return "?";
  if (parts.length === 1) return parts[0]!.slice(0, 2).toUpperCase();
  return `${parts[0]![0] ?? ""}${parts[parts.length - 1]![0] ?? ""}`.toUpperCase();
}
