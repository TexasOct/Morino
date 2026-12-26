import { mount, View } from "nsh";
import { GitDrawer, setGitBridgeAdapter } from "../../views";
import {
  createMockDrawerCtx,
  createMockGit,
  createMockHost,
  sampleRepository,
  TEST_WS_KEY,
} from "./harness";

const controller = createMockGit({
  available: true,
  scope: { workspaceKey: TEST_WS_KEY, request: 1, incarnation: 1 },
  presence: { kind: "repository" },
  displayedRepository: true,
  repository: sampleRepository(),
  head: {
    branch: "main",
    oid: "0123456789abcdef0123456789abcdef01234567",
    shortOid: "01234567",
    upstream: "origin/main",
    ahead: 2,
    behind: 1,
    clean: false,
  },
  statusCounts: {
    total: 2,
    staged: 1,
    unstaged: 1,
    conflicts: 0,
    hasDualSide: false,
    totalLines: { added: 5, removed: 2 },
  },
  statusGroups: [
    {
      id: "unstaged",
      titleKey: "git-unstaged",
      count: 1,
      rows: [
        {
          key: "src",
          name: "src",
          depth: 0,
          directory: true,
          expanded: true,
          change: "modified",
          statusCode: "M",
          fileIndex: null,
          lines: { added: 3, removed: 1 },
        },
        {
          key: "src/app.ts",
          name: "app.ts",
          depth: 1,
          directory: false,
          expanded: false,
          change: "modified",
          statusCode: "M",
          fileIndex: 0,
          lines: { added: 3, removed: 1 },
        },
      ],
    },
  ],
  log: {
    offset: 0,
    hasOlder: false,
    commits: [
      {
        oid: "0123456789abcdef0123456789abcdef01234567",
        shortOid: "01234567",
        parents: [],
        author: "Ada Lovelace",
        committedAt: 1_700_000_000,
        relativeTime: "2 hours ago",
        subject: "feat: migrate git UI to TSX",
        isHead: true,
      },
    ],
  },
});

setGitBridgeAdapter(controller.adapter);
const dispatched: unknown[] = [];
const host = createMockHost(dispatched);

mount(() => (
  <View class="flex-1 w-[360px] h-[720px] bg-pane">
    <GitDrawer ctx={createMockDrawerCtx(host)} />
  </View>
));

export { controller, dispatched };
