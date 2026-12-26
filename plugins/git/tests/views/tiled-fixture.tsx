import { mount, View } from "nsh";
import { GitTiledPane, setGitBridgeAdapter } from "../../views";
import {
  createMockGit,
  createMockHost,
  createMockPanelCtx,
  sampleRepository,
  sampleTarget,
  TEST_WS_KEY,
} from "./harness";

const oidA = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const targetA = sampleTarget(oidA, "feat: initial graph commit");

const controller = createMockGit({
  available: true,
  scope: { workspaceKey: TEST_WS_KEY, request: 1, incarnation: 1 },
  presence: { kind: "repository" },
  displayedRepository: true,
  repository: sampleRepository(),
  head: {
    branch: "main",
    oid: oidA,
    shortOid: "aaaaaaaa",
    upstream: null,
    ahead: null,
    behind: null,
    clean: false,
  },
  statusCounts: {
    total: 1,
    staged: 0,
    unstaged: 1,
    conflicts: 0,
    hasDualSide: false,
    totalLines: { added: 2, removed: 1 },
  },
  statusGroups: [
    {
      id: "unstaged",
      titleKey: "git-unstaged",
      count: 1,
      rows: [
        {
          key: "README.md",
          name: "README.md",
          depth: 0,
          directory: false,
          expanded: false,
          change: "modified",
          statusCode: "M",
          fileIndex: 0,
          lines: { added: 2, removed: 1 },
        },
      ],
    },
  ],
  graph: {
    available: true,
    branches: [
      {
        reference: "refs/heads/main",
        name: "main",
        oid: oidA,
        current: true,
        upstream: null,
        remote: false,
        remoteGroup: null,
      },
    ],
    tags: [],
    authors: [{ name: "Ada Lovelace", email: "ada@example.com" }],
    hasNext: false,
    nextCursor: null,
    filter: null,
    error: null,
    rows: [
      {
        commit: {
          oid: oidA,
          shortOid: "aaaaaaaa",
          parents: [],
          author: "Ada Lovelace",
          committedAt: 1_700_000_000,
          relativeTime: "1 hour ago",
          subject: "feat: initial graph commit",
          isHead: true,
        },
        lane: { lane: 0, color: 0, incoming: false, rails: [], parents: [] },
        refs: [{ kind: "head", label: "HEAD", fullRef: "HEAD" }],
        target: targetA,
      },
    ],
  },
  selectedCommit: {
    target: targetA,
    validAuthority: true,
    loading: false,
    error: null,
    changes: {
      subject: "feat: initial graph commit",
      body: "Full commit body.",
      author: "Ada Lovelace",
      authorEmail: "ada@example.com",
      relativeTime: "1 hour ago",
      shortOid: "aaaaaaaa",
      fullOid: oidA,
      base: null,
      parents: [],
      refs: [{ kind: "head", label: "HEAD", fullRef: "HEAD" }],
      totals: { added: 2, removed: 1 },
      files: [
        {
          path: "README.md",
          pathBytes: Array.from("README.md").map((c) => c.charCodeAt(0)),
          originalPath: null,
          originalPathBytes: null,
          change: "modified",
          statusCode: "M",
          oldMode: "100644",
          newMode: "100644",
          oldOid: "00000000",
          newOid: "11111111",
        },
      ],
      fileLines: [{ added: 2, removed: 1 }],
      fileRows: [
        {
          key: "README.md",
          name: "README.md",
          depth: 0,
          directory: false,
          expanded: false,
          change: "modified",
          statusCode: "M",
          fileIndex: 0,
          lines: { added: 2, removed: 1 },
        },
      ],
    },
  },
  worktreeDiff: {
    matchesSelection: true,
    path: "README.md",
    pathBytes: Array.from("README.md").map((c) => c.charCodeAt(0)),
    side: "unstaged",
    statusVersion: "1",
    ignoreWhitespace: false,
    content: { kind: "binary", beforeBytes: 120, afterBytes: 240 },
    orderedFiles: [
      {
        workspaceKey: TEST_WS_KEY,
        repository: sampleRepository(),
        path: "README.md",
        pathBytes: Array.from("README.md").map((c) => c.charCodeAt(0)),
        side: "unstaged",
        statusVersion: "1",
        change: "modified",
        lines: { added: 2, removed: 1 },
      },
    ],
  },
  topology: {
    available: true,
    limited: false,
    baseline: "refs/heads/main",
    error: null,
    nodes: [
      {
        branch: {
          reference: "refs/heads/main",
          name: "main",
          oid: oidA,
          current: true,
          upstream: null,
          remote: false,
          remoteGroup: null,
        },
        depth: 0,
        parent: null,
        children: [],
        status: "baselineHead",
        ahead: 0,
        behind: 0,
        tip: {
          oid: oidA,
          shortOid: "aaaaaaaa",
          parents: [],
          author: "Ada Lovelace",
          committedAt: 1_700_000_000,
          relativeTime: "1 hour ago",
          subject: "feat: initial graph commit",
          isHead: true,
        },
        tipTarget: targetA,
        base: null,
        baseTarget: null,
        compareTarget: null,
        commits: [],
        worktrees: [],
      },
    ],
    worktrees: [],
    timeline: {
      branch: "refs/heads/main",
      commits: [
        {
          oid: oidA,
          shortOid: "aaaaaaaa",
          parents: [],
          author: "Ada Lovelace",
          committedAt: 1_700_000_000,
          relativeTime: "1 hour ago",
          subject: "feat: initial graph commit",
          isHead: true,
        },
      ],
      targets: [targetA],
      hasNext: false,
      nextCursor: null,
      error: null,
    },
  },
});

setGitBridgeAdapter(controller.adapter);
const host = createMockHost();
const ctx = createMockPanelCtx(host);

mount(() => (
  <View class="flex-1 w-[1180px] h-[720px] bg-pane">
    <GitTiledPane ctx={ctx} />
  </View>
));
