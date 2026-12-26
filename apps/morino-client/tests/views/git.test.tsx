import { gitI18n } from "@morino/plugin-git";
import { definePluginI18n, validatePluginI18n } from "@morino/sdk";
import { MorinoGit } from "morino-ui-git/native";
import { open, test } from "nsh/test";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

function expectThrows(fn: () => unknown, message: string): void {
  let threw = false;
  try {
    fn();
  } catch {
    threw = true;
  }
  check(threw, message);
}

test("definePluginI18n enforces at least one language and gitI18n resolves locales", () => {
  check(
    validatePluginI18n({ defaultLocale: "en-US", locales: {} }) !== null,
    "expected empty locales to fail validation",
  );
  expectThrows(
    () =>
      definePluginI18n({
        defaultLocale: "en-US" as never,
        locales: {},
      }),
    "expected definePluginI18n to throw on empty locales",
  );
  expectThrows(
    () =>
      definePluginI18n({
        defaultLocale: "zh-CN" as never,
        locales: { "en-US": { title: "Title" } },
      }),
    "expected definePluginI18n to throw when defaultLocale is missing",
  );
  expectThrows(
    () =>
      definePluginI18n({
        defaultLocale: "en-US",
        locales: { "en-US": { title: "   " } },
      }),
    "expected definePluginI18n to throw when defaultLocale has only empty values",
  );

  const single = definePluginI18n({
    defaultLocale: "ja-JP",
    locales: { "ja-JP": { greeting: "こんにちは {name}" } },
  });
  check(
    single.t("en-US", "greeting", { name: "Morino" }) === "こんにちは Morino",
    "single-language plugin should fall back to its declared default locale",
  );

  check(
    gitI18n.t("en-US", "git-added") === "Added",
    "expected en-US git-added to be 'Added'",
  );
  check(
    gitI18n.t("zh-CN", "git-added") === "新增",
    "expected zh-CN git-added to be '新增'",
  );
  check(
    gitI18n.t("en-US", "git-changes", { count: 3 }) === "Changes (3)",
    "expected en-US git-changes interpolation to match",
  );
  check(
    gitI18n.t("zh-CN", "git-changes", { count: 3 }) === "变更（3）",
    "expected zh-CN git-changes interpolation to match",
  );
  check(
    gitI18n.t("fr-FR", "git-added") === "Added",
    "expected unknown locale to fall back to default en-US",
  );
});

test("MorinoGit sync native methods work outside the reactive runtime", () => {
  check(
    MorinoGit.acquireDemand("test-smoke"),
    "acquireDemand should succeed without a reactive runtime",
  );
  const rawSnap = MorinoGit.snapshotJson(null, null);
  const snap = JSON.parse(rawSnap) as { available?: boolean };
  check(
    typeof snap.available === "boolean",
    "snapshotJson should return a valid JSON snapshot DTO",
  );
  check(
    MorinoGit.releaseDemand("test-smoke"),
    "releaseDemand should release an acquired token",
  );
  check(
    !MorinoGit.releaseDemand("test-smoke"),
    "releaseDemand should return false for an already released token",
  );
  const seeded = JSON.parse(
    MorinoGit.seedWorktreeDefault("/Users/dev/project", "feat"),
  ) as { path: string; branch: string };
  check(
    seeded.path === "/Users/dev/project-feat" && seeded.branch === "feat",
    "seedWorktreeDefault should derive sibling path and branch",
  );
  const parsed = JSON.parse(
    MorinoGit.parsePatchJson("@@ -1,1 +1,1 @@\n-old\n+new\n", false),
  ) as { rows: unknown[]; limited: boolean };
  check(
    parsed.rows.length === 3 && !parsed.limited,
    "parsePatchJson should parse hunk rows",
  );
});

test("git drawer renders repository header, changes tree, and switches to log tab", async () => {
  const app = await open("./fixtures/GitDrawerHarness.tsx", {
    width: 360,
    height: 720,
  });
  await app.waitFor("id:git-drawer-host");
  await app.waitFor("main");
  await app.waitFor("app.ts");
  await app.press("id:git-drawer-tab-log");
  await app.waitFor("id:git-drawer-log-list");
  await app.waitFor("text:feat: migrate git UI to TSX");
});

test("git pane header switches Graph, Worktree, and Topology views with badges", async () => {
  const app = await open("./fixtures/GitHeaderHarness.tsx", {
    width: 1000,
    height: 80,
  });
  await app.waitFor("id:git-header-nav");
  await app.waitFor("id:git-header-branch");
  await app.waitFor("id:git-header-worktree");
  await app.press("id:git-view-worktree");
  await app.waitFor("id:git-header-indicator");
  await app.press("id:git-view-topology");
  await app.waitFor("id:git-header-indicator");
});

test("git tiled pane renders graph log, branch rail, inspector, and opens diff preview", async () => {
  const app = await open("./fixtures/GitTiledHarness.tsx", {
    width: 1180,
    height: 720,
  });
  await app.waitFor("id:workspace-git-tile");
  await app.waitFor("id:git-branch-rail");
  await app.waitFor("id:git-graph-list");
  await app.waitFor("id:git-inspector");
  await app.waitFor("text:feat: initial graph commit");
  await app.press("id:git-inspector-file-README.md");
  await app.waitFor("id:git-diff-preview");
});
