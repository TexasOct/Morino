import { mount, View } from "nsh";
import { GitHeaderBadge, GitHeaderLeading, setGitBridgeAdapter } from "../../views";
import { getPaneWidthSignal } from "../../views/state/store";
import {
  createMockGit,
  createMockHost,
  createMockPanelCtx,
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
    branch: "feat/git-tsx",
    oid: "0123456789abcdef0123456789abcdef01234567",
    shortOid: "01234567",
    upstream: null,
    ahead: null,
    behind: null,
    clean: false,
  },
  summary: {
    branch: "feat/git-tsx",
    worktree: "/repo/wt-git",
    linkedWorktree: true,
  },
  statusCounts: {
    total: 3,
    staged: 1,
    unstaged: 2,
    conflicts: 0,
    hasDualSide: false,
    totalLines: { added: 10, removed: 4 },
  },
});

setGitBridgeAdapter(controller.adapter);
getPaneWidthSignal(TEST_WS_KEY).set(1000);
const host = createMockHost();
const ctx = createMockPanelCtx(host);

mount(() => (
  <View class="flex-row items-center justify-between w-full h-[40px] px-2 bg-pane">
    <GitHeaderLeading ctx={ctx} />
    <GitHeaderBadge ctx={ctx} />
  </View>
));
