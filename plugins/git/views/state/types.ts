export type GitPaneView = "graph" | "worktree" | "topology";
export type GitChangeSide = "unstaged" | "staged" | "untracked";
export type GitSetupStep =
  | "tool"
  | "init"
  | "identity"
  | "firstCommit"
  | "worktree"
  | "remote";

export interface SnapshotOptions {
  locale?: string;
  inspectorFlat?: boolean;
  worktreeFlat?: boolean;
  inspectorQuery?: string;
  expandCommitPatch?: boolean;
  expandWorktreePatch?: boolean;
}

export interface ActionResultDto {
  ok: boolean;
  error: string | null;
  requestKind: string;
}

export interface OpenTileResultDto {
  ok: boolean;
  filterCleared: boolean;
  resourceKey: string | null;
  errorKey: string | null;
}

export interface LineStatsDto {
  added: number;
  removed: number;
}

export interface ChangeRowDto {
  key: string;
  name: string;
  depth: number;
  directory: boolean;
  expanded: boolean;
  change: string | null;
  statusCode: string | null;
  fileIndex: number | null;
  lines: LineStatsDto | null;
}

export interface StatusGroupDto {
  id: "conflicts" | "unstaged" | "staged" | string;
  titleKey: string;
  count: number;
  rows: ChangeRowDto[];
}

export interface StatusCountsDto {
  total: number;
  staged: number;
  unstaged: number;
  conflicts: number;
  hasDualSide: boolean;
  totalLines: LineStatsDto | null;
}

export interface HeadDto {
  branch: string | null;
  oid: string | null;
  shortOid: string | null;
  upstream: string | null;
  ahead: number | null;
  behind: number | null;
  clean: boolean;
}

export interface SummaryDto {
  branch: string | null;
  worktree: string;
  linkedWorktree: boolean;
}

export interface ScopeDto {
  workspaceKey: string;
  request: number;
  incarnation: number;
}

export type PresenceDto =
  | { kind: "unknown" }
  | { kind: "repository" }
  | { kind: "absent" }
  | { kind: "unusable"; reason: string }
  | { kind: "toolMissing" }
  | { kind: "toolTooOld"; version: string; requirement: string }
  | { kind: "failed" };

export interface IdentityDto {
  name: string;
  email: string;
}

export interface SetupDto {
  defaultBranch: string;
  identity: IdentityDto | null;
  initialized: boolean;
  busy: string | null;
  refusal: string | null;
  dismissedWorktree: boolean;
  dismissedRemote: boolean;
  worktreeRoot: string | null;
  linkedWorktreePath: string | null;
  commitPathsCount: number;
  hasLinkedWorktree: boolean;
  hasRemotes: boolean;
}

export interface CommitDto {
  oid: string;
  shortOid: string;
  parents: string[];
  author: string;
  committedAt: number;
  relativeTime: string;
  subject: string;
  isHead: boolean;
}

export interface LogDto {
  offset: number;
  hasOlder: boolean;
  commits: CommitDto[];
}

export interface ServiceIdDto {
  backend: string;
  epoch: string;
}

export interface RepositoryDto {
  commonDirectory: string;
  gitDirectory: string;
  worktreeRoot: string;
  workspaceRoot: string;
}

export interface RawCommitDto {
  oid: string;
  parents: string[];
  author: string;
  committedAt: number;
  subject: string;
}

export interface CommitTargetDto {
  service: ServiceIdDto;
  workspaceKey: string;
  repository: RepositoryDto;
  commit: RawCommitDto;
  rangeBase: string | null;
}

export interface CommitFileDto {
  path: string;
  pathBytes: number[];
  originalPath: string | null;
  originalPathBytes: number[] | null;
  change: string;
  statusCode: string;
  oldMode: string;
  newMode: string;
  oldOid: string;
  newOid: string;
}

export interface GraphFilterDto {
  branch: string | null;
  search: string | null;
  firstParent: boolean;
  author: IdentityDto | null;
  path: string | null;
  pathBytes: number[] | null;
  pathDirectory: boolean;
  since: number | null;
  until: number | null;
  tag: string | null;
}

export interface GraphCursorDto {
  filter: GraphFilterDto;
  tips: string[];
  offset: number;
}

export interface BranchDto {
  reference: string;
  name: string;
  oid: string;
  current: boolean;
  upstream: string | null;
  remote: boolean;
  remoteGroup: string | null;
}

export interface TagDto {
  reference: string;
  name: string;
  target: string | null;
  annotated: boolean;
}

export interface LaneEdgeDto {
  lane: number;
  color: number;
}

export interface LaneRowDto {
  lane: number;
  color: number;
  incoming: boolean;
  rails: LaneEdgeDto[];
  parents: LaneEdgeDto[];
}

export interface RefPillDto {
  kind: "head" | "tag" | "remote" | "local" | string;
  label: string;
  fullRef: string;
}

export interface GraphRowDto {
  commit: CommitDto;
  lane: LaneRowDto;
  refs: RefPillDto[];
  target: CommitTargetDto;
}

export interface GraphDto {
  available: boolean;
  branches: BranchDto[];
  tags: TagDto[];
  authors: IdentityDto[];
  hasNext: boolean;
  nextCursor: GraphCursorDto | null;
  filter: GraphFilterDto | null;
  error: string | null;
  rows: GraphRowDto[];
}

export interface CommitChangesDto {
  subject: string;
  body: string;
  author: string;
  authorEmail: string;
  relativeTime: string;
  shortOid: string;
  fullOid: string;
  base: string | null;
  parents: CommitTargetDto[];
  refs: RefPillDto[];
  totals: LineStatsDto | null;
  files: CommitFileDto[];
  fileLines: (LineStatsDto | null)[];
  fileRows: ChangeRowDto[];
}

export interface SelectedCommitDto {
  target: CommitTargetDto | null;
  validAuthority: boolean;
  loading: boolean;
  error: string | null;
  changes: CommitChangesDto | null;
}

export interface InlineRangeDto {
  start: number;
  end: number;
}

export interface PatchRowDto {
  old: number | null;
  new: number | null;
  kind: "header" | "context" | "add" | "delete" | "note" | string;
  text: string;
  inline: InlineRangeDto[];
}

export interface PatchDto {
  rows: PatchRowDto[];
  limited: boolean;
}

export type DiffContentDto =
  | { kind: "text"; patch: string; parsed: PatchDto; lines: LineStatsDto }
  | { kind: "binary"; beforeBytes: number; afterBytes: number }
  | { kind: "tooLarge"; actualBytes: number; limit: number }
  | { kind: "unsupportedEncoding" }
  | { kind: "submodule" }
  | { kind: "metadataOnly" }
  | { kind: "conflict" }
  | { kind: "unsupported" };

export interface CommitDiffDto {
  matchesSelection: boolean;
  file: CommitFileDto | null;
  comparisonLabel: string;
  ignoreWhitespace: boolean;
  content: DiffContentDto | null;
}

export interface WorktreeFileDto {
  workspaceKey: string;
  repository: RepositoryDto;
  path: string;
  pathBytes: number[];
  side: GitChangeSide;
  statusVersion: string;
  change: string | null;
  lines: LineStatsDto | null;
}

export interface WorktreeDiffDto {
  matchesSelection: boolean;
  path: string | null;
  pathBytes: number[];
  side: GitChangeSide | null;
  statusVersion: string;
  ignoreWhitespace: boolean;
  content: DiffContentDto | null;
  orderedFiles: WorktreeFileDto[];
}

export interface TopologyWorktreeDto {
  path: string;
  branch: string | null;
  main: boolean;
  bare: boolean;
  detached: boolean;
  exists: boolean;
}

export interface TopologyNodeDto {
  branch: BranchDto;
  depth: number;
  parent: string | null;
  children: string[];
  status:
    | "baselineHead"
    | "baseline"
    | "unrelated"
    | "equal"
    | "merged"
    | "diverged"
    | "active"
    | string;
  ahead: number | null;
  behind: number | null;
  tip: CommitDto;
  tipTarget: CommitTargetDto;
  base: CommitDto | null;
  baseTarget: CommitTargetDto | null;
  compareTarget: CommitTargetDto | null;
  commits: CommitDto[];
  worktrees: TopologyWorktreeDto[];
}

export interface TimelineDto {
  branch: string | null;
  commits: CommitDto[];
  targets: CommitTargetDto[];
  hasNext: boolean;
  nextCursor: GraphCursorDto | null;
  error: string | null;
}

export interface TopologyDto {
  available: boolean;
  limited: boolean;
  baseline: string | null;
  error: string | null;
  nodes: TopologyNodeDto[];
  worktrees: TopologyWorktreeDto[];
  timeline: TimelineDto;
}

export interface HistoryFileSelectionDto {
  target: CommitTargetDto;
  file: CommitFileDto;
}

export interface PaneStateDto {
  view: GitPaneView;
  selected: CommitTargetDto | null;
  topologyBranch: string | null;
  graphFilter: GraphFilterDto;
  topologyRailRatio: number | null;
  historyFile: HistoryFileSelectionDto | null;
  worktreeFile: WorktreeFileDto | null;
  previewOpen: boolean;
  worktreeClosed: boolean;
  previewMaximized: boolean;
  diffSplit: boolean;
  diffWrap: boolean;
  ignoreWhitespace: boolean;
  diffHeight: number | null;
  foldedPaths: string[];
  branchRailCollapsed: boolean;
  inspectorOpen: boolean;
  inspectorCollapsed: boolean;
  branchRailWidth: number | null;
  inspectorWidth: number | null;
  detailsHeight: number | null;
}

export interface GitSnapshotDto {
  available: boolean;
  scope: ScopeDto | null;
  generation: number;
  loading: boolean;
  error: string | null;
  presence: PresenceDto;
  diagnostic: string | null;
  displayedRepository: boolean;
  repository: RepositoryDto | null;
  unborn: boolean;
  overviewPending: boolean;
  setupStep: GitSetupStep | null;
  setup: SetupDto;
  head: HeadDto | null;
  summary: SummaryDto | null;
  statusVersion: string;
  statusCounts: StatusCountsDto;
  statusGroups: StatusGroupDto[];
  log: LogDto;
  graph: GraphDto;
  selectedCommit: SelectedCommitDto;
  commitDiff: CommitDiffDto;
  worktreeDiff: WorktreeDiffDto;
  topology: TopologyDto;
  pane: PaneStateDto;
}

export type GitActionPayload =
  | { type: "observe" }
  | { type: "probe" }
  | { type: "logLatest"; count?: number }
  | { type: "logOlder"; skip: number; count?: number }
  | { type: "logNewer"; skip: number; count?: number }
  | {
      type: "graph";
      filter: GraphFilterDto;
      cursor?: GraphCursorDto | null;
      topology?: boolean;
      limit?: number;
    }
  | {
      type: "timeline";
      filter: GraphFilterDto;
      cursor?: GraphCursorDto | null;
      limit?: number;
    }
  | { type: "changes"; target: CommitTargetDto }
  | {
      type: "diff";
      target: CommitTargetDto;
      file: CommitFileDto;
      ignoreWhitespace?: boolean;
    }
  | {
      type: "worktreeDiff";
      pathBytes: number[];
      side: GitChangeSide;
      statusVersion: string;
      ignoreWhitespace?: boolean;
    }
  | {
      type: "init";
      initialBranch: string;
      identity?: IdentityDto | null;
    }
  | { type: "setIdentity"; name: string; email: string }
  | { type: "firstCommit"; message: string }
  | { type: "addWorktree"; path: string; branch: string }
  | { type: "addRemote"; name: string; url: string }
  | { type: "dismissSetup"; step: GitSetupStep }
  | { type: "reportSetupRefusal"; message: string };

export interface GitPanePatch {
  view?: GitPaneView;
  selected?: CommitTargetDto | null;
  topologyBranch?: string | null;
  graphFilter?: GraphFilterDto;
  topologyRailRatio?: number | null;
  historyFile?: HistoryFileSelectionDto | null;
  worktreeFile?: WorktreeFileDto | null;
  previewOpen?: boolean;
  worktreeClosed?: boolean;
  previewMaximized?: boolean;
  diffSplit?: boolean;
  diffWrap?: boolean;
  ignoreWhitespace?: boolean;
  diffHeight?: number | null;
  toggleFoldPath?: string;
  clearFoldedPaths?: boolean;
  setFoldedPaths?: string[];
  branchRailCollapsed?: boolean;
  inspectorOpen?: boolean;
  inspectorCollapsed?: boolean;
  branchRailWidth?: number | null;
  inspectorWidth?: number | null;
  detailsHeight?: number | null;
  clearStaleHistoryForSelected?: boolean;
}

export interface GitBridgeAdapter {
  subscribe(): number;
  acquireDemand(token: string): boolean;
  releaseDemand(token: string): boolean;
  snapshotJson(workspaceKey: string | null, optionsJson: string | null): string;
  submitActionJson(workspaceKey: string | null, actionJson: string): string;
  updatePaneJson(workspaceKey: string | null, patchJson: string): boolean;
  prepareOpenTile(
    workspaceKey: string,
    targetJson: string | null,
    sourceResource: string | null,
  ): string;
  seedWorktreeDefault(root: string, branch: string): string;
  parsePatchJson(patch: string, expanded: boolean): string;
}

export const EMPTY_GRAPH_FILTER: GraphFilterDto = {
  branch: null,
  search: null,
  firstParent: false,
  author: null,
  path: null,
  pathBytes: null,
  pathDirectory: false,
  since: null,
  until: null,
  tag: null,
};

export function emptyGitSnapshot(): GitSnapshotDto {
  return {
    available: false,
    scope: null,
    generation: 0,
    loading: false,
    error: null,
    presence: { kind: "unknown" },
    diagnostic: null,
    displayedRepository: false,
    repository: null,
    unborn: false,
    overviewPending: false,
    setupStep: null,
    setup: {
      defaultBranch: "main",
      identity: null,
      initialized: false,
      busy: null,
      refusal: null,
      dismissedWorktree: false,
      dismissedRemote: false,
      worktreeRoot: null,
      linkedWorktreePath: null,
      commitPathsCount: 0,
      hasLinkedWorktree: false,
      hasRemotes: false,
    },
    head: null,
    summary: null,
    statusVersion: "0",
    statusCounts: {
      total: 0,
      staged: 0,
      unstaged: 0,
      conflicts: 0,
      hasDualSide: false,
      totalLines: null,
    },
    statusGroups: [],
    log: { offset: 0, hasOlder: false, commits: [] },
    graph: {
      available: false,
      branches: [],
      tags: [],
      authors: [],
      hasNext: false,
      nextCursor: null,
      filter: null,
      error: null,
      rows: [],
    },
    selectedCommit: {
      target: null,
      validAuthority: false,
      loading: false,
      error: null,
      changes: null,
    },
    commitDiff: {
      matchesSelection: false,
      file: null,
      comparisonLabel: "",
      ignoreWhitespace: false,
      content: null,
    },
    worktreeDiff: {
      matchesSelection: false,
      path: null,
      pathBytes: [],
      side: null,
      statusVersion: "0",
      ignoreWhitespace: false,
      content: null,
      orderedFiles: [],
    },
    topology: {
      available: false,
      limited: false,
      baseline: null,
      error: null,
      nodes: [],
      worktrees: [],
      timeline: {
        branch: null,
        commits: [],
        targets: [],
        hasNext: false,
        nextCursor: null,
        error: null,
      },
    },
    pane: {
      view: "graph",
      selected: null,
      topologyBranch: null,
      graphFilter: { ...EMPTY_GRAPH_FILTER },
      topologyRailRatio: null,
      historyFile: null,
      worktreeFile: null,
      previewOpen: false,
      worktreeClosed: false,
      previewMaximized: false,
      diffSplit: false,
      diffWrap: false,
      ignoreWhitespace: false,
      diffHeight: null,
      foldedPaths: [],
      branchRailCollapsed: false,
      inspectorOpen: false,
      inspectorCollapsed: false,
      branchRailWidth: null,
      inspectorWidth: null,
      detailsHeight: null,
    },
  };
}
